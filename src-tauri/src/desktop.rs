//! Desktop integration: tray icon, notifications, taskbar progress and start at sign-in.

use crate::config::lock;
use crate::transfer::engine::Engine;
use crate::transfer::store::{BatchState, BatchView, TransferDirection};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::window::{ProgressBarState, ProgressBarStatus};
use tauri::{AppHandle, Manager, UserAttentionType};
use tauri_plugin_autostart::ManagerExt as AutostartExt;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_notification::NotificationExt;

/// Whether there is a tray icon to come back from. Some Linux desktops have none.
#[derive(Default)]
pub struct HasTray(pub AtomicBool);

/// On Linux the tray icon is created even when the desktop has no place to show it, as on GNOME
/// without an extension. Hiding the window there would leave no way back.
pub fn tray_is_shown() -> bool {
    #[cfg(target_os = "linux")]
    {
        let answer = std::process::Command::new("gdbus")
            .args(["call", "--session", "--timeout", "2", "--dest", "org.freedesktop.DBus"])
            .args(["--object-path", "/org/freedesktop/DBus", "--method", "org.freedesktop.DBus.NameHasOwner"])
            .arg("org.kde.StatusNotifierWatcher")
            .output();
        answer.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("true"))
    }
    #[cfg(not(target_os = "linux"))]
    true
}

/// Bring the window back from the tray or minimized state.
pub fn show_main_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Get attention for a question without taking the keyboard away from what the user is typing.
pub fn ask_for_attention(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        if !w.is_visible().unwrap_or(true) {
            let _ = w.minimize();
            let _ = w.show();
        }
        if !w.is_focused().unwrap_or(false) {
            let _ = w.request_user_attention(Some(UserAttentionType::Critical));
        }
    }
}

fn window_in_front(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .map(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false))
        .unwrap_or(false)
}

/// Show a desktop notification unless the user is already looking at the window.
pub fn notify(app: &AppHandle, title: &str, body: &str) {
    let on = app.try_state::<Arc<Engine>>().is_some_and(|e| lock(&e.cfg).notifications);
    if on && !window_in_front(app) {
        let _ = app.notification().builder().title(title).body(body).show();
    }
}

/// End the app, asking first when that would interrupt a transfer.
pub fn quit(app: &AppHandle) {
    if !app.state::<Arc<Engine>>().store.busy() {
        app.exit(0);
        return;
    }
    let handle = app.clone();
    app.dialog()
        .message("A transfer is still running. If you quit now it stops. Transfers that this computer started go on by themselves the next time you open WireLink.")
        .title("Quit WireLink?")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom("Quit".into(), "Keep running".into()))
        .show(move |yes| {
            if yes {
                handle.exit(0);
            }
        });
}

/// The close button was pressed. Returns true if the window should stay open.
pub fn on_close(app: &AppHandle) -> bool {
    let e = app.state::<Arc<Engine>>();
    let tray = app.state::<HasTray>().0.load(Ordering::Relaxed) && tray_is_shown();
    let (to_tray, first) = {
        let c = lock(&e.cfg);
        (c.close_to_tray, !c.tray_note_shown)
    };
    if !(to_tray && (tray || cfg!(target_os = "macos"))) {
        quit(app);
        return true;
    }
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.hide();
    }
    if first {
        let mut c = lock(&e.cfg);
        c.tray_note_shown = true;
        let _ = c.save();
        drop(c);
        let place = if cfg!(target_os = "macos") { "menu bar" } else { "tray" };
        let body = format!("It stays in the {place} so files can still arrive. Quit it from there, or change this in Settings.");
        let _ = app.notification().builder().title("WireLink is still running").body(body).show();
    }
    true
}

pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open WireLink", true, None::<&str>)?;
    let files = MenuItem::with_id(app, "files", "Send files...", true, None::<&str>)?;
    let folder = MenuItem::with_id(app, "folder", "Send a folder...", true, None::<&str>)?;
    let exit = MenuItem::with_id(app, "quit", "Quit WireLink", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &files, &folder, &exit])?;
    let mut builder = TrayIconBuilder::with_id("main")
        .tooltip("WireLink")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main_window(app),
            "files" => app.dialog().file().set_title("Choose files to send").pick_files(|p| {
                let paths = p.into_iter().flatten().filter_map(|f| f.into_path().ok());
                crate::outbox::note(&paths.collect::<Vec<_>>());
            }),
            "folder" => app.dialog().file().set_title("Choose a folder to send").pick_folder(|p| {
                crate::outbox::note(&p.and_then(|f| f.into_path().ok()).into_iter().collect::<Vec<_>>());
            }),
            "quit" => quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

/// Turn starting at sign-in on or off to match the setting. Returns an error message to show.
pub fn apply_autostart(app: &AppHandle, want: bool) -> Result<(), String> {
    let manager = app.autolaunch();
    if manager.is_enabled().map_err(|e| e.to_string())? == want {
        return Ok(());
    }
    if want { manager.enable() } else { manager.disable() }.map_err(|e| e.to_string())
}

/// Turns changes of the transfer list into notifications and taskbar progress.
#[derive(Default)]
pub struct Watcher {
    states: HashMap<String, BatchState>,
    shown: Option<u64>,
}

impl Watcher {
    pub fn update(&mut self, app: &AppHandle, list: &[BatchView]) {
        for b in list {
            let before = self.states.insert(b.id.clone(), b.state);
            if before == Some(b.state) || before.is_some_and(BatchState::is_finished) && b.state.is_finished() {
                continue;
            }
            // What was already paused at the start is no news.
            if before.is_none() && b.state == BatchState::Paused {
                continue;
            }
            if let Some((title, body)) = message(b) {
                notify(app, title, &body);
            }
        }
        self.states.retain(|id, _| list.iter().any(|b| &b.id == id));

        let running = list.iter().filter(|b| b.state == BatchState::Active);
        let (done, total) = running.fold((0u64, 0u64), |a, b| (a.0 + b.done_bytes, a.1 + b.total_bytes));
        let percent = (total > 0).then(|| (done as f64 / total as f64 * 100.0) as u64);
        if percent != self.shown {
            self.shown = percent;
            if let Some(w) = app.get_webview_window("main") {
                let status = if percent.is_some() { ProgressBarStatus::Normal } else { ProgressBarStatus::None };
                let _ = w.set_progress_bar(ProgressBarState { status: Some(status), progress: percent });
            }
        }
    }
}

fn message(b: &BatchView) -> Option<(&'static str, String)> {
    let what = if b.file_count > 1 { format!("{} ({} files)", b.label, b.file_count) } else { b.label.clone() };
    let send = b.direction == TransferDirection::Send;
    Some(match b.state {
        BatchState::Completed if send => ("Sent", format!("{what} to {}", b.peer_name)),
        BatchState::Completed => ("Received", format!("{what} from {}", b.peer_name)),
        BatchState::Partial => ("Some files were not copied", format!("{what}. Open WireLink to see which ones.")),
        BatchState::Declined => ("Not accepted", format!("{} did not accept {what}.", b.peer_name)),
        BatchState::Failed => ("Transfer failed", format!("{what}. {}", b.note.clone().unwrap_or_default())),
        // Paused by itself, e.g. because a disk is full. A person's pause has no note.
        BatchState::Paused => ("Transfer paused", format!("{what}. {}", b.note.clone()?)),
        _ => return None,
    })
}
