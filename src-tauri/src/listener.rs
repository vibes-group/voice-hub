//! The global hotkey. Only Windows listens for it (raw_input.rs), the one
//! platform we release for; elsewhere the hotkey works in the focused window.
#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tao::keyboard::KeyCode;
use tauri::{AppHandle, Emitter};

use crate::shortcut::{self, InputBinding};

const COOLDOWN: Duration = Duration::from_millis(80);

const MODIFIERS: [&str; 4] = ["Ctrl", "Shift", "Alt", "Meta"];

/// Binding labels by `KeyboardEvent.code`. The frontend records bindings with
/// the same map.
static LABELS: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    #[derive(serde::Deserialize)]
    struct Entry {
        label: String,
        web_codes: Vec<String>,
    }
    #[derive(serde::Deserialize)]
    struct Keymap {
        labels: Vec<Entry>,
    }
    let keymap: Keymap =
        serde_json::from_str(include_str!("../keymap.json")).expect("keymap.json is valid");
    let codes = |e: Entry| e.web_codes.into_iter().map(move |c| (c, e.label.clone()));
    keymap.labels.into_iter().flat_map(codes).collect()
});

pub enum Input {
    KeyDown(KeyCode),
    KeyUp(KeyCode),
    /// By binding label; the left button is never reported.
    ButtonDown(&'static str),
}

pub struct ListenerState {
    pub current: Option<InputBinding>,
    pub capturing: bool,
    pub pressed: HashSet<KeyCode>,
    pub last_fire: Option<Instant>,
    // While the main window is focused the webview fires keyboard shortcuts
    // itself, so the listener skips them to avoid a double toggle.
    pub window_focused: bool,
}

impl ListenerState {
    pub fn new(current: Option<InputBinding>) -> Self {
        Self {
            current,
            capturing: false,
            pressed: HashSet::new(),
            last_fire: None,
            window_focused: false,
        }
    }

    fn wants_mouse(&self) -> bool {
        self.capturing || matches!(self.current, Some(InputBinding::Mouse { .. }))
    }
}

pub type SharedState = Arc<Mutex<ListenerState>>;

/// Changes the binding or the capture mode; the listener follows with its
/// mouse subscription.
pub fn update(state: &SharedState, change: impl FnOnce(&mut ListenerState)) {
    change(&mut lock(state));
    #[cfg(windows)]
    crate::raw_input::wake();
}

fn lock(state: &SharedState) -> MutexGuard<'_, ListenerState> {
    state.lock().unwrap_or_else(|p| {
        log::error!("listener: state mutex poisoned, recovering stale state");
        p.into_inner()
    })
}

#[cfg(windows)]
pub fn start(app: AppHandle, state: SharedState) {
    std::thread::spawn(move || {
        let result = crate::raw_input::listen(
            || lock(&state).wants_mouse(),
            |input| handle_input(&mut lock(&state), &app, input),
        );
        if let Err(err) = result {
            log::error!("input listener failed: {err:?}");
        }
    });
}

fn handle_input(state: &mut ListenerState, app: &AppHandle, input: Input) {
    match input {
        Input::KeyDown(key) => {
            // A key already in `pressed` is OS auto-repeat, not a new press.
            if !state.pressed.insert(key) {
                return;
            }
            // Keyboard capture happens in the webview; here we only match fires.
            if state.capturing || state.window_focused {
                return;
            }
            if fires(state.current.as_ref(), key, &state.pressed) {
                fire_toggle(state, app);
            }
        }
        Input::KeyUp(key) => {
            state.pressed.remove(&key);
        }
        Input::ButtonDown(button) => {
            if state.capturing {
                capture_mouse(state, app, button);
            } else if matches!(&state.current, Some(InputBinding::Mouse { button: b }) if b == button)
            {
                fire_toggle(state, app);
            }
        }
    }
}

fn fire_toggle(state: &mut ListenerState, app: &AppHandle) {
    let now = Instant::now();
    if state
        .last_fire
        .is_some_and(|prev| now.duration_since(prev) < COOLDOWN)
    {
        return;
    }
    state.last_fire = Some(now);
    if let Err(err) = app.emit("toggle-mute", ()) {
        log::warn!("listener: emit toggle-mute failed: {err}");
    }
}

fn capture_mouse(state: &mut ListenerState, app: &AppHandle, button: &str) {
    let binding = InputBinding::Mouse {
        button: button.to_string(),
    };
    if let Err(err) = shortcut::save(app, Some(&binding)) {
        log::error!("save shortcut: {err}");
    }
    state.current = Some(binding.clone());
    state.pressed.clear();
    state.capturing = false;
    state.last_fire = Some(Instant::now()); // suppress retrigger from same press
    if let Err(err) = app.emit("input-captured", binding) {
        log::warn!("listener: emit input-captured failed: {err}");
    }
}

/// Whether pressing `key` completes the binding: exactly its modifiers and all
/// of its other keys are held.
fn fires(binding: Option<&InputBinding>, key: KeyCode, pressed: &HashSet<KeyCode>) -> bool {
    let Some(InputBinding::Keyboard { keys }) = binding else {
        return false;
    };
    let is_modifier = |label: &str| MODIFIERS.contains(&label);
    // Modifier-only bindings fire on a modifier press, others on another key.
    let modifiers_only = !keys.is_empty() && keys.iter().all(|k| is_modifier(k));
    if key_label(key).is_some_and(is_modifier) != modifiers_only {
        return false;
    }
    let held: HashSet<&str> = pressed.iter().filter_map(|k| key_label(*k)).collect();
    keys.iter().all(|k| held.contains(k.as_str()))
        && held
            .iter()
            .all(|h| !is_modifier(h) || keys.iter().any(|k| k == h))
}

pub fn key_label(key: KeyCode) -> Option<&'static str> {
    // tao's name for the key that `KeyboardEvent.code` calls Meta.
    let code = key.to_string().replace("Super", "Meta");
    LABELS.get(&code).map(String::as_str)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn labels() -> HashSet<&'static str> {
        LABELS.values().map(String::as_str).collect()
    }

    fn fires_on(keys: &[&str], pressed: &[KeyCode]) -> bool {
        let binding = InputBinding::Keyboard {
            keys: keys.iter().map(|k| k.to_string()).collect(),
        };
        let held = pressed.iter().copied().collect();
        fires(Some(&binding), *pressed.last().unwrap(), &held)
    }

    #[test]
    fn keyboard_bindings() {
        use KeyCode::*;
        let default = ["Ctrl", "Shift", "M"];
        assert!(fires_on(&default, &[ControlLeft, ShiftLeft, KeyM]));
        assert!(fires_on(&default, &[ControlRight, ShiftRight, KeyM]));
        assert!(
            !fires_on(&default, &[ControlLeft, KeyM]),
            "a modifier is missing"
        );
        assert!(
            !fires_on(&default, &[ControlLeft, ShiftLeft, AltLeft, KeyM]),
            "one too many"
        );
        assert!(
            !fires_on(&default, &[KeyM, ControlLeft, ShiftLeft]),
            "fires on M only"
        );
        assert!(fires_on(&["Meta", "Num7"], &[SuperLeft, Numpad7]));
        assert!(fires_on(&["Ctrl", "Alt"], &[ControlLeft, AltRight]));
        assert!(!fires_on(&["Ctrl", "Alt"], &[ControlLeft, AltRight, KeyM]));
    }
}
