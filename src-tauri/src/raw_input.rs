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

use rdev::{Button, EventType, Key};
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
    CreateWindowExW, DispatchMessageW, GetMessageW, GetSystemMetrics, HWND_MESSAGE, MSG,
    PostThreadMessageW, RI_KEY_BREAK, RI_KEY_E0, RI_KEY_E1, RI_MOUSE_BUTTON_4_DOWN,
    RI_MOUSE_BUTTON_5_DOWN, RI_MOUSE_LEFT_BUTTON_DOWN, RI_MOUSE_MIDDLE_BUTTON_DOWN,
    RI_MOUSE_RIGHT_BUTTON_DOWN, SM_SWAPBUTTON, WM_INPUT, WM_NULL,
};
use windows_sys::w;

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
pub fn listen(wants_mouse: impl Fn() -> bool, on_event: impl Fn(EventType)) -> io::Result<()> {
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
            report(&msg, &on_event);
        }
        // The default window procedure frees the input.
        unsafe { DispatchMessageW(&msg) };
    }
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

fn report(msg: &MSG, on_event: &impl Fn(EventType)) {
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
            if let Some(event) = key_event(unsafe { &input.data.keyboard }) {
                on_event(event);
            }
        }
        RIM_TYPEMOUSE => {
            let flags = unsafe { input.data.mouse.Anonymous.Anonymous.usButtonFlags };
            // Moves come up to 8000 times a second.
            if flags != 0 {
                let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
                pressed_buttons(flags, swapped).for_each(|b| on_event(EventType::ButtonPress(b)));
            }
        }
        _ => {}
    }
}

/// Button numbers match the ones rdev reported here, as saved in shortcut.json.
fn pressed_buttons(flags: u16, swapped: bool) -> impl Iterator<Item = Button> {
    // Raw Input names the physical buttons, before the left-handed swap.
    let (left, right) = if swapped {
        (Button::Right, Button::Left)
    } else {
        (Button::Left, Button::Right)
    };
    [
        (RI_MOUSE_LEFT_BUTTON_DOWN, left),
        (RI_MOUSE_RIGHT_BUTTON_DOWN, right),
        (RI_MOUSE_MIDDLE_BUTTON_DOWN, Button::Middle),
        (RI_MOUSE_BUTTON_4_DOWN, Button::Unknown(1)),
        (RI_MOUSE_BUTTON_5_DOWN, Button::Unknown(2)),
    ]
    .into_iter()
    .filter(move |(flag, _)| u32::from(flags) & flag != 0)
    .map(|(_, button)| button)
}

fn key_event(kb: &RAWKEYBOARD) -> Option<EventType> {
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
    let key = key_from_scan_code(code)?;
    Some(if flags & RI_KEY_BREAK == 0 {
        EventType::KeyPress(key)
    } else {
        EventType::KeyRelease(key)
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

/// Physical keys, like the `KeyboardEvent.code` the bindings are recorded from.
fn key_from_scan_code(code: u16) -> Option<Key> {
    Some(match code {
        0x01 => Key::Escape,
        0x02 => Key::Num1,
        0x03 => Key::Num2,
        0x04 => Key::Num3,
        0x05 => Key::Num4,
        0x06 => Key::Num5,
        0x07 => Key::Num6,
        0x08 => Key::Num7,
        0x09 => Key::Num8,
        0x0A => Key::Num9,
        0x0B => Key::Num0,
        0x0C => Key::Minus,
        0x0D => Key::Equal,
        0x0E => Key::Backspace,
        0x0F => Key::Tab,
        0x10 => Key::KeyQ,
        0x11 => Key::KeyW,
        0x12 => Key::KeyE,
        0x13 => Key::KeyR,
        0x14 => Key::KeyT,
        0x15 => Key::KeyY,
        0x16 => Key::KeyU,
        0x17 => Key::KeyI,
        0x18 => Key::KeyO,
        0x19 => Key::KeyP,
        0x1A => Key::LeftBracket,
        0x1B => Key::RightBracket,
        0x1C => Key::Return,
        0x1D => Key::ControlLeft,
        0x1E => Key::KeyA,
        0x1F => Key::KeyS,
        0x20 => Key::KeyD,
        0x21 => Key::KeyF,
        0x22 => Key::KeyG,
        0x23 => Key::KeyH,
        0x24 => Key::KeyJ,
        0x25 => Key::KeyK,
        0x26 => Key::KeyL,
        0x27 => Key::SemiColon,
        0x28 => Key::Quote,
        0x29 => Key::BackQuote,
        0x2A => Key::ShiftLeft,
        0x2B => Key::BackSlash,
        0x2C => Key::KeyZ,
        0x2D => Key::KeyX,
        0x2E => Key::KeyC,
        0x2F => Key::KeyV,
        0x30 => Key::KeyB,
        0x31 => Key::KeyN,
        0x32 => Key::KeyM,
        0x33 => Key::Comma,
        0x34 => Key::Dot,
        0x35 => Key::Slash,
        0x36 => Key::ShiftRight,
        0x37 => Key::KpMultiply,
        0x38 => Key::Alt,
        0x39 => Key::Space,
        0x3A => Key::CapsLock,
        0x3B => Key::F1,
        0x3C => Key::F2,
        0x3D => Key::F3,
        0x3E => Key::F4,
        0x3F => Key::F5,
        0x40 => Key::F6,
        0x41 => Key::F7,
        0x42 => Key::F8,
        0x43 => Key::F9,
        0x44 => Key::F10,
        0x45 => Key::NumLock,
        0x46 => Key::ScrollLock,
        0x47 => Key::Kp7,
        0x48 => Key::Kp8,
        0x49 => Key::Kp9,
        0x4A => Key::KpMinus,
        0x4B => Key::Kp4,
        0x4C => Key::Kp5,
        0x4D => Key::Kp6,
        0x4E => Key::KpPlus,
        0x4F => Key::Kp1,
        0x50 => Key::Kp2,
        0x51 => Key::Kp3,
        0x52 => Key::Kp0,
        0x53 => Key::KpDelete,
        0x57 => Key::F11,
        0x58 => Key::F12,
        // 0x54 is PrintScreen with Alt held, E0 46 is Pause with Ctrl held.
        0x54 | 0xE037 => Key::PrintScreen,
        0xE046 | 0xE11D => Key::Pause,
        0xE01C => Key::KpReturn,
        0xE01D => Key::ControlRight,
        0xE035 => Key::KpDivide,
        0xE038 => Key::AltGr,
        0xE047 => Key::Home,
        0xE048 => Key::UpArrow,
        0xE049 => Key::PageUp,
        0xE04B => Key::LeftArrow,
        0xE04D => Key::RightArrow,
        0xE04F => Key::End,
        0xE050 => Key::DownArrow,
        0xE051 => Key::PageDown,
        0xE052 => Key::Insert,
        0xE053 => Key::Delete,
        0xE05B => Key::MetaLeft,
        0xE05C => Key::MetaRight,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(make: u16, flags: u32, vkey: u16) -> Option<EventType> {
        key_event(&RAWKEYBOARD {
            MakeCode: make,
            Flags: flags as u16,
            VKey: vkey,
            ..Default::default()
        })
    }

    #[test]
    fn every_bindable_key_has_a_scan_code() {
        let keys: Vec<Key> = (0..=u16::MAX).filter_map(key_from_scan_code).collect();
        for label in crate::listener::tests::keymap_labels() {
            if let Some(key) = crate::listener::label_to_key(&label) {
                assert!(keys.contains(&key), "no scan code gives {label:?}");
            }
        }
    }

    #[test]
    fn keys() {
        assert_eq!(key(0x32, 0, 0x4D), Some(EventType::KeyPress(Key::KeyM)));
        assert_eq!(
            key(0x1D, RI_KEY_E0 | RI_KEY_BREAK, 0x11),
            Some(EventType::KeyRelease(Key::ControlRight))
        );
        // The fake Shift Windows puts around some E0 keys.
        assert_eq!(key(0x2A, RI_KEY_E0, 0xFF), None);
        // Pause comes as two events, the second one looking like NumLock.
        assert_eq!(
            key(0x1D, RI_KEY_E1, 0x13),
            Some(EventType::KeyPress(Key::Pause))
        );
        assert_eq!(key(0x45, 0, 0xFF), None);
        assert_eq!(key(0x45, 0, 0x90), Some(EventType::KeyPress(Key::NumLock)));
        // "2" typed by a program is not the M key.
        assert_eq!(key(0x32, 0, VK_PACKET), None);
        // A virtual key alone resolves through the keyboard layout.
        for (vkey, want) in [
            (0x24, Key::Home),
            (0x2E, Key::Delete),
            (0x67, Key::Kp7),
            (0x6F, Key::KpDivide),
            (0x13, Key::Pause),
            (0x2C, Key::PrintScreen),
            (0xA3, Key::ControlRight),
        ] {
            assert_eq!(key(0, 0, vkey), Some(EventType::KeyPress(want)), "{want:?}");
        }
    }

    #[test]
    fn buttons() {
        let pressed =
            |flags: u32, swapped| pressed_buttons(flags as u16, swapped).collect::<Vec<_>>();
        assert_eq!(pressed(RI_MOUSE_BUTTON_4_DOWN, false), [Button::Unknown(1)]);
        assert_eq!(pressed(RI_MOUSE_BUTTON_5_DOWN, false), [Button::Unknown(2)]);
        assert_eq!(pressed(RI_MOUSE_RIGHT_BUTTON_DOWN, false), [Button::Right]);
        assert_eq!(pressed(RI_MOUSE_RIGHT_BUTTON_DOWN, true), [Button::Left]);
    }
}
