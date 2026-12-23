//! Global key and button presses on Windows through Raw Input. Windows posts
//! us copies of the events; a low-level hook would instead hold every mouse
//! move and key press in the system until this process answered.
//!
//! A process has one Raw Input registration per device class, so tao's own is
//! turned off in lib.rs (`DeviceEventFilter::Always`).

use std::io;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};

use tao::keyboard::KeyCode;
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HID_USAGE_GENERIC_KEYBOARD, HID_USAGE_GENERIC_MOUSE, HID_USAGE_PAGE_GENERIC,
};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MAPVK_VK_TO_VSC_EX, MapVirtualKeyW, VK_DELETE, VK_DOWN, VK_INSERT, VK_PACKET, VK_PRIOR,
};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RAWKEYBOARD, RID_INPUT,
    RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, GetForegroundWindow, GetMessageW, GetSystemMetrics,
    GetWindowThreadProcessId, HWND_MESSAGE, MSG, PostThreadMessageW, RI_KEY_BREAK, RI_KEY_E0,
    RI_KEY_E1, RI_MOUSE_BUTTON_4_DOWN, RI_MOUSE_BUTTON_5_DOWN, RI_MOUSE_LEFT_BUTTON_DOWN,
    RI_MOUSE_MIDDLE_BUTTON_DOWN, RI_MOUSE_RIGHT_BUTTON_DOWN, SM_SWAPBUTTON, WM_INPUT, WM_NULL,
};
use windows_sys::w;

use crate::listener::Input;

/// The thread inside `listen`, 0 before it can receive messages.
static LISTENER_THREAD: AtomicU32 = AtomicU32::new(0);

/// Makes `listen` ask `wants_mouse` again.
pub fn wake() {
    let thread = LISTENER_THREAD.load(Ordering::Acquire);
    // Before the thread is up there is nothing to wake: it asks on start.
    if thread != 0 && unsafe { PostThreadMessageW(thread, WM_NULL, 0, 0) } == 0 {
        log::warn!("raw input: wake: {}", io::Error::last_os_error());
    }
}

/// Reports key presses and releases and mouse button presses until it fails.
/// The mouse is subscribed only while `wants_mouse`, so that otherwise its
/// moves never reach this process.
pub fn listen(wants_mouse: impl Fn() -> bool, on_input: impl Fn(Input)) -> io::Result<()> {
    // SAFETY: a message-only window of a system class, used on this thread only.
    let window = unsafe {
        CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            null(),
        )
    };
    if window.is_null() {
        return Err(io::Error::last_os_error());
    }
    subscribe(HID_USAGE_GENERIC_KEYBOARD, Some(window))?;
    // The window gave this thread its message queue; wakes work from here on.
    LISTENER_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::Release);

    let mut mouse = false;
    let mut msg = MSG::default();
    loop {
        if wants_mouse() != mouse {
            mouse = !mouse;
            if let Err(err) = subscribe(HID_USAGE_GENERIC_MOUSE, mouse.then_some(window)) {
                log::error!("raw input: mouse on={mouse}: {err}");
            }
        }
        // SAFETY: `msg` outlives both calls.
        match unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } {
            0 => return Ok(()),
            -1 => return Err(io::Error::last_os_error()),
            _ => {}
        }
        if msg.message == WM_INPUT {
            report(&msg, &on_input);
        }
        // The default window procedure frees the input.
        unsafe { DispatchMessageW(&msg) };
    }
}

/// Whether the user is in one of our windows. Focus events don't tell: the
/// webview reports focus even when the app starts behind another window.
pub fn in_foreground() -> bool {
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
    process == std::process::id()
}

/// Delivers a device class to `window` even in the background; None stops it.
fn subscribe(usage: u16, window: Option<HWND>) -> io::Result<()> {
    let device = RAWINPUTDEVICE {
        usUsagePage: HID_USAGE_PAGE_GENERIC,
        usUsage: usage,
        dwFlags: if window.is_some() {
            RIDEV_INPUTSINK
        } else {
            RIDEV_REMOVE
        },
        hwndTarget: window.unwrap_or(null_mut()),
    };
    // SAFETY: one device, with its real size.
    if unsafe { RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn report(msg: &MSG, on_input: &impl Fn(Input)) {
    let mut input = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;
    // SAFETY: WM_INPUT carries the handle in lParam, `size` is the buffer's.
    let read = unsafe {
        GetRawInputData(
            msg.lParam as _,
            RID_INPUT,
            (&raw mut input).cast(),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if read == 0 || read == u32::MAX {
        return;
    }
    // SAFETY: dwType tells which member of the union Windows filled in.
    match input.header.dwType {
        RIM_TYPEKEYBOARD => {
            if let Some(input) = key_input(unsafe { &input.data.keyboard }) {
                on_input(input);
            }
        }
        RIM_TYPEMOUSE => {
            let flags = unsafe { input.data.mouse.Anonymous.Anonymous.usButtonFlags };
            // Moves come up to 8000 times a second.
            if flags != 0 {
                let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
                pressed_buttons(flags, swapped).for_each(|b| on_input(Input::ButtonDown(b)));
            }
        }
        _ => {}
    }
}

/// Labels of the buttons pressed, as saved in shortcut.json.
fn pressed_buttons(flags: u16, swapped: bool) -> impl Iterator<Item = &'static str> {
    // Raw Input names the physical buttons, before the left-handed swap. The
    // main button can't be bound: it would block normal clicks.
    let secondary = if swapped {
        RI_MOUSE_LEFT_BUTTON_DOWN
    } else {
        RI_MOUSE_RIGHT_BUTTON_DOWN
    };
    [
        (secondary, "Right"),
        (RI_MOUSE_MIDDLE_BUTTON_DOWN, "Middle"),
        (RI_MOUSE_BUTTON_4_DOWN, "Side1"),
        (RI_MOUSE_BUTTON_5_DOWN, "Side2"),
    ]
    .into_iter()
    .filter(move |(flag, _)| u32::from(flags) & flag != 0)
    .map(|(_, label)| label)
}

fn key_input(kb: &RAWKEYBOARD) -> Option<Input> {
    // Text typed by a program: the scan code is a character.
    if kb.VKey == VK_PACKET {
        return None;
    }
    let flags = u32::from(kb.Flags);
    let code = match kb.MakeCode {
        // Macro tools may send a virtual key alone.
        0 => scan_code_of(kb.VKey),
        make if flags & RI_KEY_E0 != 0 => 0xE000 | make,
        make if flags & RI_KEY_E1 != 0 => 0xE100 | make,
        // Pause is E1 1D followed by this; NumLock has the same scan code.
        0x45 if kb.VKey == 0xFF => return None,
        make => make,
    };
    // tao numbers these two as window messages do.
    let key = match KeyCode::from_scancode(match code {
        0x45 => 0xE045,
        0xE11D => 0x45,
        code => code.into(),
    }) {
        KeyCode::Unidentified(_) => return None,
        key => key,
    };
    Some(if flags & RI_KEY_BREAK == 0 {
        Input::KeyDown(key)
    } else {
        Input::KeyUp(key)
    })
}

fn scan_code_of(vkey: u16) -> u16 {
    let code = unsafe { MapVirtualKeyW(vkey.into(), MAPVK_VK_TO_VSC_EX) as u16 };
    match vkey {
        // Windows leaves out the E0 that tells these from the numpad.
        VK_PRIOR..=VK_DOWN | VK_INSERT | VK_DELETE => 0xE000 | code,
        _ => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listener::{key_label, tests::labels};

    /// The label of the key, with "up" for a release.
    fn key(make: u16, flags: u32, vkey: u16) -> Option<(&'static str, bool)> {
        let input = key_input(&RAWKEYBOARD {
            MakeCode: make,
            Flags: flags as u16,
            VKey: vkey,
            ..Default::default()
        })?;
        match input {
            Input::KeyDown(k) => key_label(k).map(|l| (l, true)),
            Input::KeyUp(k) => key_label(k).map(|l| (l, false)),
            Input::ButtonDown(_) => unreachable!(),
        }
    }

    #[test]
    fn every_bindable_key_has_a_scan_code() {
        let reachable: Vec<_> = (1..0x80)
            .flat_map(|make| [0, RI_KEY_E0, RI_KEY_E1].map(|flags| key(make, flags, 0)))
            .flatten()
            .collect();
        for label in labels() {
            assert!(
                reachable.contains(&(label, true)),
                "no scan code gives {label:?}"
            );
        }
    }

    #[test]
    fn keys() {
        assert_eq!(key(0x32, 0, 0x4D), Some(("M", true)));
        assert_eq!(
            key(0x1D, RI_KEY_E0 | RI_KEY_BREAK, 0x11),
            Some(("Ctrl", false))
        );
        assert_eq!(key(0x5B, RI_KEY_E0, 0x5B), Some(("Meta", true)));
        // The fake Shift Windows puts around some E0 keys.
        assert_eq!(key(0x2A, RI_KEY_E0, 0xFF), None);
        // Pause comes as two events, the second one looking like NumLock.
        assert_eq!(key(0x1D, RI_KEY_E1, 0x13), Some(("Pause", true)));
        assert_eq!(key(0x45, 0, 0xFF), None);
        assert_eq!(key(0x45, 0, 0x90), Some(("NumLock", true)));
        // "2" typed by a program is not the M key.
        assert_eq!(key(0x32, 0, VK_PACKET), None);
        // A virtual key alone resolves through the keyboard layout.
        for (vkey, want) in [
            (0x24, "Home"),
            (0x2E, "Delete"),
            (0x67, "Num7"),
            (0x6F, "Num/"),
            (0x13, "Pause"),
            (0x90, "NumLock"),
            (0x2C, "PrintScreen"),
            (0xA3, "Ctrl"),
        ] {
            assert_eq!(key(0, 0, vkey), Some((want, true)));
        }
    }

    #[test]
    fn buttons() {
        let pressed =
            |flags: u32, swapped| -> Vec<_> { pressed_buttons(flags as u16, swapped).collect() };
        assert_eq!(pressed(RI_MOUSE_BUTTON_4_DOWN, false), ["Side1"]);
        assert_eq!(pressed(RI_MOUSE_BUTTON_5_DOWN, false), ["Side2"]);
        assert_eq!(pressed(RI_MOUSE_RIGHT_BUTTON_DOWN, false), ["Right"]);
        assert_eq!(pressed(RI_MOUSE_RIGHT_BUTTON_DOWN, true), [""; 0]);
        assert_eq!(pressed(RI_MOUSE_LEFT_BUTTON_DOWN, true), ["Right"]);
    }
}
