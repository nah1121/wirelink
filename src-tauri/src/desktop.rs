//! Desktop integration: tray icon, hidden start, notifications and start-with-Windows.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};
use tauri_plugin_autostart::ManagerExt as AutostartExt;
use tauri_plugin_notification::NotificationExt;

/// Bring the window back from the tray or minimized state.
pub fn show_main_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn window_in_front(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .map(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false))
        .unwrap_or(false)
}

/// Show a desktop notification unless the user is already looking at the window.
pub fn notify(app: &AppHandle, enabled: bool, title: &str, body: &str) {
    if !enabled || window_in_front(app) {
        return;
    }
    let _ = app.notification().builder().title(title).body(body).show();
}

pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open WireLink", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit WireLink", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    let mut builder = TrayIconBuilder::with_id("main")
        .tooltip("WireLink")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main_window(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

/// Turn "start with Windows" on or off to match the setting. Returns an error message to show.
pub fn apply_autostart(app: &AppHandle, want: bool) -> Result<(), String> {
    let manager = app.autolaunch();
    let current = manager.is_enabled().map_err(|e| e.to_string())?;
    if current == want {
        return Ok(());
    }
    if want {
        manager.enable().map_err(|e| e.to_string())
    } else {
        manager.disable().map_err(|e| e.to_string())
    }
}

/// Folds a burst of received files (a whole folder) into one notification.
#[derive(Clone, Default)]
pub struct ReceiveNotifier {
    pending: Arc<Mutex<Option<(String, u32, String)>>>,
}

impl ReceiveNotifier {
    pub fn file_received(&self, app: &AppHandle, enabled: Arc<dyn Fn() -> bool + Send + Sync>, peer: &str, file: &str) {
        let first = {
            let Ok(mut p) = self.pending.lock() else { return };
            match p.as_mut() {
                Some((_, n, last)) => {
                    *n += 1;
                    *last = file.to_string();
                    false
                }
                None => {
                    *p = Some((peer.to_string(), 1, file.to_string()));
                    true
                }
            }
        };
        if first {
            let (pending, app) = (self.pending.clone(), app.clone());
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let taken = pending.lock().ok().and_then(|mut p| p.take());
                if let Some((peer, n, last)) = taken {
                    let body = if n == 1 { format!("{last} from {peer}") } else { format!("{n} files from {peer}") };
                    notify(&app, enabled(), "WireLink: received", &body);
                }
            });
        }
    }
}
