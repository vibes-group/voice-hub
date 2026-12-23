use std::time::Instant;

use tauri::{AppHandle, State};

use crate::listener::{self, SharedState};
use crate::shortcut::{self, InputBinding};

#[tauri::command]
pub fn get_shortcut(state: State<'_, SharedState>) -> Option<InputBinding> {
    state.lock().ok().and_then(|s| s.current.clone())
}

#[tauri::command]
pub fn set_shortcut(
    app: AppHandle,
    state: State<'_, SharedState>,
    binding: InputBinding,
) -> Result<(), String> {
    shortcut::save(&app, Some(&binding))?;
    listener::update(&state, |s| {
        s.current = Some(binding);
        s.last_fire = Some(Instant::now());
    });
    Ok(())
}

#[tauri::command]
pub fn clear_shortcut(app: AppHandle, state: State<'_, SharedState>) -> Result<(), String> {
    shortcut::save(&app, None)?;
    listener::update(&state, |s| {
        s.current = None;
        s.capturing = false;
        s.pressed.clear();
        s.last_fire = Some(Instant::now());
    });
    Ok(())
}

#[tauri::command]
pub fn start_capture(state: State<'_, SharedState>) {
    set_capturing(&state, true);
}

#[tauri::command]
pub fn cancel_capture(state: State<'_, SharedState>) {
    set_capturing(&state, false);
}

fn set_capturing(state: &SharedState, capturing: bool) {
    listener::update(state, |s| {
        s.capturing = capturing;
        s.pressed.clear();
    });
}
