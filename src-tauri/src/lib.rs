pub mod awake;
pub mod commands;
pub mod config;
#[cfg(desktop)]
pub mod desktop;
#[cfg(mobile)]
#[path = "mobile.rs"]
pub mod desktop;
pub mod error;
pub mod network;
pub mod outbox;
#[cfg(target_os = "android")]
pub mod phone;
pub mod privilege;
pub mod protocol;
pub mod security;
pub mod transfer;

use crate::config::{lock, AppConfig};
use crate::network::diagnostics::build_diagnostics;
use crate::network::discovery::{run_discovery_loop, DiscoveryBeacon};
use crate::network::interface::is_connection_on_cable;
use crate::security::tls::DeviceIdentity;
use crate::transfer::approvals::ApprovalEvent;
use crate::transfer::engine::{AppEvent, Engine};
use crate::transfer::history::History;
use crate::transfer::store::Store;
use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};

/// Things that went wrong while starting, for the interface to show.
pub struct StartNotes(pub Mutex<Vec<String>>);

/// Files chosen outside the window, until the interface asks which computer they go to.
#[derive(Default)]
pub struct Chosen(pub Mutex<Vec<String>>);

/// A pairing that is going on, for a screen that was opened in the middle of it.
#[derive(Default)]
pub struct PairingNow(pub Mutex<Option<protocol::pairing::PairingView>>);

/// The last log lines, for "Save support report".
#[derive(Clone, Default)]
pub struct RecentLog(pub Arc<Mutex<VecDeque<String>>>);

impl Write for RecentLog {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        #[cfg(target_os = "android")]
        phone::log_line(buf);
        #[cfg(not(target_os = "android"))]
        let _ = std::io::stderr().write_all(buf);
        let mut g = lock(&self.0);
        g.push_back(String::from_utf8_lossy(buf).trim_end().to_string());
        while g.len() > 500 {
            g.pop_front();
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn fatal(message: &str) -> ! {
    log::error!("{message}");
    #[cfg(desktop)]
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("WireLink cannot start")
        .set_description(message)
        .show();
    std::process::exit(1);
}

fn on_event(app: &tauri::AppHandle, ev: AppEvent) {
    match ev {
        AppEvent::Approval(ApprovalEvent::Open(req)) => {
            let what = if req.kind == "text" { "a text" } else { req.label.as_str() };
            desktop::notify(app, "WireLink needs your answer", &format!("{} wants to send you {what}", req.peer_name));
            desktop::ask_for_attention(app);
            let _ = app.emit("incoming-request", req);
        }
        AppEvent::Approval(ApprovalEvent::Closed(id)) => {
            let _ = app.emit("incoming-closed", id);
        }
        AppEvent::Pairing(v) => {
            if v.incoming && v.stage == "compare" {
                desktop::notify(app, "Pairing request", &format!("{} wants to connect to this {}", v.peer_name, if cfg!(mobile) { "device" } else { "computer" }));
                desktop::ask_for_attention(app);
            }
            *lock(&app.state::<PairingNow>().0) = (v.stage != "done" && v.stage != "failed").then(|| v.clone());
            let _ = app.emit("pairing", v);
        }
        AppEvent::Text(t) => {
            desktop::notify(app, "Text received", &format!("From {}", t.peer_name));
            let _ = app.emit("text-received", t);
        }
        AppEvent::Devices => {
            let e = app.state::<Arc<Engine>>();
            let _ = app.emit("devices", commands::devices(&e));
            let _ = app.emit("peers", commands::peers(&e));
        }
    }
}

fn start_background(app: &tauri::AppHandle, e: &Arc<Engine>) {
    let (h, eng) = (app.clone(), e.clone());
    let beacon = Arc::new({
        let e = e.clone();
        move || {
            let c = lock(&e.cfg);
            DiscoveryBeacon {
                device_id: c.device_id.clone(),
                device_name: c.device_name.clone(),
                os: std::env::consts::OS.to_string(),
                port: c.listen_port,
                fingerprint_sha256: e.identity.fingerprint_sha256.clone(),
                proto: protocol::PROTO_VERSION,
                ask: false,
                hidden: c.hidden(),
            }
        }
    });
    let pin = Arc::new({
        let e = e.clone();
        move |id: &str| lock(&e.cfg).trusted_peers.get(id).cloned()
    });
    tauri::async_runtime::spawn(async move {
        run_discovery_loop(beacon, eng.peers.clone(), pin, eng.hints.clone(), move |list| {
            let _ = h.emit("peers", list);
        })
        .await;
    });

    let (h, eng) = (app.clone(), e.clone());
    tauri::async_runtime::spawn(async move {
        network::reachability::run_probe_loop(eng.peers.clone(), move |list| {
            let _ = h.emit("peers", list);
        })
        .await;
    });

    tauri::async_runtime::spawn(protocol::server::run_server(e.clone()));

    let eng = e.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            eng.refresh_devices().await;
        }
    });

    // Scanning adapters blocks, so it has its own thread; the interface hears about changes only.
    let (h, eng) = (app.clone(), e.clone());
    std::thread::spawn(move || {
        let mut last = String::new();
        loop {
            let error = lock(&eng.listener_error).clone();
            let report = build_diagnostics(error);
            let text = serde_json::to_string(&report).unwrap_or_default();
            if text != last {
                last = text;
                let _ = h.emit("diagnostics", report);
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    });

    let (h, eng) = (app.clone(), e.clone());
    std::thread::spawn(move || {
        #[cfg(target_os = "android")]
        let mut turns = 0u32;
        let (mut last, mut awake, mut watcher) = (Instant::now(), awake::KeepAwake::default(), desktop::Watcher::default());
        loop {
            std::thread::sleep(Duration::from_millis(200));
            eng.store.tick(last.elapsed());
            last = Instant::now();
            if eng.store.take_dirty() {
                let list = eng.store.views();
                watcher.update(&h, &list);
                let _ = h.emit("transfers", list);
                awake.set(eng.store.moving());
            }
            eng.store.persist(false);
            #[cfg(target_os = "android")]
            {
                turns = turns.wrapping_add(1);
                if turns % 5 == 0 && phone::stop_asked() {
                    eng.store.persist(true);
                    eng.history.flush();
                    phone::end();
                }
            }
            let chosen = outbox::collect();
            if !chosen.is_empty() {
                lock(&h.state::<Chosen>().0).extend(chosen);
                desktop::show_main_window(&h);
                let _ = h.emit("outbox", ());
            }
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let recent = RecentLog::default();
    let filter = env_logger::Env::default().default_filter_or("warn,wirelink_lib=info");
    let _ = env_logger::Builder::from_env(filter).target(env_logger::Target::Pipe(Box::new(recent.clone()))).try_init();
    #[cfg(desktop)]
    outbox::note_args();
    // rustls needs one crypto provider installed before the first connection.
    let _ = security::tls::provider().install_default();

    #[allow(unused_mut)]
    let mut builder = tauri::Builder::default();
    #[cfg(desktop)]
    if !cfg!(debug_assertions) || std::env::var_os("WIRELINK_DEV_DIR").is_none() {
        // Must come first: a second launch just brings the running one to the front.
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| desktop::show_main_window(app)));
    }
    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--minimized"]),
        ))
        .manage(commands::PendingUpdate::default());
    builder
        .plugin(tauri_plugin_dialog::init())
        .manage(desktop::HasTray::default())
        .manage(Chosen::default())
        .manage(PairingNow::default())
        .manage(recent)
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if desktop::on_close(window.app_handle()) {
                    api.prevent_close();
                }
            }
        })
        .setup(|app| {
            // After the single-instance check, so two copies never write the same files.
            let dir = AppConfig::config_dir();
            #[cfg_attr(not(unix), allow(unused_mut))]
            let (cfg, mut notes) = AppConfig::load(&dir);
            network::interface::set_wireless(cfg.mode == config::LinkMode::Wireless);
            let identity = match DeviceIdentity::load_or_generate(&dir) {
                Ok(i) => i,
                Err(e) => fatal(&format!(
                    "The files that identify this computer cannot be used ({}).\n\nTo start over, delete device.cert.der and device.key.der in:\n{}\n\nYou will need to pair your computers again.",
                    e.friendly(),
                    dir.display()
                )),
            };
            #[cfg(unix)]
            // SAFETY: has no arguments and cannot fail.
            if unsafe { libc::geteuid() } == 0 && !cfg!(target_os = "android") {
                notes.push("WireLink is running as root. It does not need that, and received files will belong to root. Start it as your normal user.".into());
            }
            let history = History::load_from(dir.join("history.json"), cfg.history_enabled);
            let store = Store::new(Some(history.clone()), Some(dir.join("transfers")));
            let go_on = store.restore();
            let handle = app.handle().clone();
            let engine = Engine::new(cfg, identity, history, store, is_connection_on_cable, Box::new(move |ev| on_event(&handle, ev)));
            app.manage(engine.clone());
            app.manage(StartNotes(Mutex::new(notes)));

            match desktop::setup_tray(app.handle()) {
                Ok(()) => app.state::<desktop::HasTray>().0.store(true, Ordering::Relaxed),
                Err(e) => log::warn!("No tray icon: {e}"),
            }
            // Started at sign-in: stay in the tray instead of opening a window.
            if !std::env::args().any(|a| a == "--minimized") || !app.state::<desktop::HasTray>().0.load(Ordering::Relaxed) || !desktop::tray_is_shown() {
                desktop::show_main_window(app.handle());
            }
            start_background(app.handle(), &engine);
            #[cfg(target_os = "android")]
            phone::serve();
            tauri::async_runtime::spawn(async move { engine.continue_after_start(go_on).await });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::snapshot,
            commands::get_diagnostics,
            commands::update_settings,
            commands::update_device,
            commands::remove_device,
            commands::start_pairing,
            commands::find_address,
            commands::respond_pairing,
            commands::browse,
            commands::make_folder,
            commands::send_paths,
            commands::take_chosen,
            commands::download,
            commands::pause_transfer,
            commands::cancel_transfer,
            commands::resume_transfer,
            commands::remove_transfer,
            commands::clear_finished,
            commands::transfer_files,
            commands::respond_incoming,
            commands::send_text,
            commands::dismiss_text,
            commands::open_saved,
            commands::open_folder,
            commands::leftover_files,
            commands::clean_leftovers,
            commands::personal_folders,
            commands::measure,
            commands::fix_adapter,
            commands::phone_status,
            commands::phone_settings,
            commands::phone_pick,
            commands::phone_look,
            commands::phone_folders,
            commands::get_history,
            commands::clear_history,
            commands::save_report,
            commands::check_for_update,
            commands::install_update,
        ])
        .build(tauri::generate_context!())
        .unwrap_or_else(|e| fatal(&format!("The WireLink window could not be created: {e}")))
        .run(|app, event| match event {
            tauri::RunEvent::Exit => {
                if let Some(e) = app.try_state::<Arc<Engine>>() {
                    e.store.persist(true);
                    e.history.flush();
                }
            }
            // Swiped away: files still arrive, and opening WireLink again brings a new screen.
            #[cfg(target_os = "android")]
            tauri::RunEvent::ExitRequested { code: None, api, .. } => api.prevent_exit(),
            #[cfg(target_os = "android")]
            tauri::RunEvent::ActivityRequested { activity_id, .. } => desktop::new_screen(app, activity_id),
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => desktop::show_main_window(app),
            // Dropped on the Dock icon, or "Open With" in Finder.
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Opened { urls } => {
                outbox::note(&urls.iter().filter_map(|u| u.to_file_path().ok()).collect::<Vec<_>>())
            }
            _ => {}
        });
}
