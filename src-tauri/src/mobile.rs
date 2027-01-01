//! What `desktop.rs` is for computers, for Android: notifications and the screen of the app.

use crate::config::lock;
use crate::phone;
use crate::transfer::engine::Engine;
use crate::transfer::store::{message, BatchState, BatchView, TransferDirection};
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tauri::{AppHandle, Manager};

#[derive(Default)]
pub struct HasTray(pub AtomicBool);

pub fn tray_is_shown() -> bool {
    false
}

pub fn setup_tray(_app: &AppHandle) -> tauri::Result<()> {
    Ok(())
}

pub fn on_close(_app: &AppHandle) -> bool {
    false
}

/// Android does not let apps bring themselves to the front; a notification asks for that.
pub fn show_main_window(_app: &AppHandle) {}

pub fn ask_for_attention(_app: &AppHandle) {}

pub fn apply_autostart(_app: &AppHandle, _want: bool) -> Result<(), String> {
    Ok(())
}

/// The app was opened again after its screen had been swiped away.
pub fn new_screen(app: &AppHandle, activity_id: i32) {
    let Some(config) = app.config().app.windows.first().cloned() else { return };
    if let Some(old) = app.get_webview_window("main") {
        let _ = old.destroy();
    }
    // The old window keeps the name until the event loop, which is waiting for us, has removed it.
    let app = app.clone();
    std::thread::spawn(move || {
        for _ in 0..50 {
            let made = tauri::WebviewWindowBuilder::from_config(&app, &config).and_then(|b| b.activity_id(activity_id).build());
            match made {
                Err(tauri::Error::WindowLabelAlreadyExists(_) | tauri::Error::WebviewLabelAlreadyExists(_)) => {
                    std::thread::sleep(std::time::Duration::from_millis(100))
                }
                Err(e) => return log::error!("The screen could not be opened again: {e}"),
                Ok(_) => return,
            }
        }
        log::error!("The screen could not be opened again: the old one did not close");
    });
}

/// Kotlin leaves it out while the user is looking at the app.
pub fn notify(app: &AppHandle, title: &str, body: &str) {
    send(app, title, body, true);
}

fn send(app: &AppHandle, title: &str, body: &str, urgent: bool) {
    if app.try_state::<Arc<Engine>>().is_some_and(|e| lock(&e.cfg).notifications) {
        phone::alert(title, body, urgent);
    }
}

#[derive(Default)]
pub struct Watcher {
    states: HashMap<String, BatchState>,
    shown: Option<(String, Option<u64>)>,
}

impl Watcher {
    pub fn update(&mut self, app: &AppHandle, list: &[BatchView]) {
        for b in list {
            let before = self.states.insert(b.id.clone(), b.state);
            if before == Some(b.state) || before.is_some_and(BatchState::is_finished) && b.state.is_finished() {
                continue;
            }
            if before.is_none() && b.state == BatchState::Paused {
                continue;
            }
            if b.direction == TransferDirection::Receive && matches!(b.state, BatchState::Completed | BatchState::Partial) {
                if let Some(p) = &b.saved_path {
                    phone::scan(p);
                }
            }
            if let Some((title, body)) = message(b) {
                send(app, title, &body, false);
            }
        }
        self.states.retain(|id, _| list.iter().any(|b| &b.id == id));

        let running: Vec<_> = list.iter().filter(|b| b.state == BatchState::Active).collect();
        let (done, total) = running.iter().fold((0u64, 0u64), |a, b| (a.0 + b.done_bytes, a.1 + b.total_bytes));
        let percent = (total > 0).then(|| (done as f64 / total as f64 * 100.0) as u64);
        let text = match running[..] {
            [] => String::new(),
            [b] if b.direction == TransferDirection::Send => format!("Sending {} to {}", b.label, b.peer_name),
            [b] => format!("Receiving {} from {}", b.label, b.peer_name),
            _ => format!("{} transfers", running.len()),
        };
        let now = Some((text, percent));
        if now != self.shown {
            let (text, percent) = now.as_ref().unwrap();
            phone::progress(text, *percent);
            self.shown = now;
        }
    }
}
