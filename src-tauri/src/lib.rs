pub mod commands;
pub mod config;
pub mod desktop;
pub mod error;
pub mod network;
pub mod privilege;
pub mod protocol;
pub mod security;
pub mod transfer;

use crate::config::AppConfig;
use crate::network::diagnostics::build_diagnostics;
use crate::network::discovery::{run_discovery_loop, DiscoveryBeacon, PeerInfo};
use crate::protocol::server::{run_server, ServerContext};
use crate::transfer::approvals::{ApprovalEvent, Approvals};
use crate::transfer::history::History;
use crate::security::pairing;
use crate::security::tls::DeviceIdentity;
use crate::transfer::manager::{TransferJob, TransferManager};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tauri::{Emitter, Manager};
use tokio::time::{interval, Duration};

pub struct AppState {
    pub config: Arc<Mutex<AppConfig>>,
    pub peers: Arc<Mutex<HashMap<String, PeerInfo>>>,
    pub transfers: TransferManager,
    pub identity: DeviceIdentity,
    pub approvals: Approvals,
    pub history: History,
    /// What each send job was, so a failed one can be retried.
    pub send_tasks: Arc<Mutex<HashMap<String, commands::SendTask>>>,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    env_logger::init();
    // Critical for rustls 0.23+: explicitly install the `ring` crypto provider before any TLS call.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let cfg = AppConfig::load_or_create().expect("Failed to load WireLink config");
    let identity =
        DeviceIdentity::load_or_generate(&cfg.device_name).expect("Failed to initialize TLS identity");
    crate::security::tls::set_local_identity(identity.clone());
    let cfg_arc = Arc::new(Mutex::new(cfg.clone()));
    let peers_arc = Arc::new(Mutex::new(HashMap::new()));
    let history = History::load(cfg.history_enabled);
    let transfers = TransferManager::with_history(history.clone());
    let approvals = Approvals::new();

    let state = AppState {
        config: cfg_arc.clone(),
        peers: peers_arc.clone(),
        transfers: transfers.clone(),
        identity: identity.clone(),
        approvals: approvals.clone(),
        history: history.clone(),
        send_tasks: Arc::new(Mutex::new(HashMap::new())),
    };

    tauri::Builder::default()
        // Must come first: a second launch just brings the running one to the front.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            crate::desktop::show_main_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(commands::PendingUpdate::default())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--minimized"]),
        ))
        .manage(state)
        .on_window_event(|window, event| {
            // Closing the window keeps WireLink running in the tray so files can still arrive.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let to_tray = window
                    .app_handle()
                    .state::<AppState>()
                    .config
                    .lock()
                    .map(|c| c.close_to_tray)
                    .unwrap_or(false);
                if to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .setup(move |app| {
            crate::desktop::setup_tray(app.handle())?;
            // Started by "start with Windows": stay in the tray instead of opening a window.
            let hidden = std::env::args().any(|a| a == "--minimized");
            if !hidden {
                crate::desktop::show_main_window(app.handle());
            }

            let handle_disc = app.handle().clone();
            let handle_srv = app.handle().clone();
            let handle_diag = app.handle().clone();
            let handle_probe = app.handle().clone();

            let beacon = DiscoveryBeacon {
                device_id: cfg.device_id.clone(),
                device_name: cfg.device_name.clone(),
                os: std::env::consts::OS.to_string(),
                port: cfg.listen_port,
                fingerprint_sha256: identity.fingerprint_sha256.clone(),
            };

            let cfg_trust = cfg_arc.clone();
            let is_trusted_fn = Arc::new(move |id: &str, fp: &str| {
                cfg_trust
                    .lock()
                    .map(|c| pairing::is_trusted(&c, id, fp))
                    .unwrap_or(false)
            });

            let peers_bg = peers_arc.clone();
            tauri::async_runtime::spawn(async move {
                run_discovery_loop(beacon, peers_bg, is_trusted_fn, move |list| {
                    let _ = handle_disc.emit("peers-updated", list);
                })
                .await;
            });

            let peers_probe = peers_arc.clone();
            tauri::async_runtime::spawn(async move {
                crate::network::reachability::run_probe_loop(peers_probe, move |list| {
                    let _ = handle_probe.emit("peers-updated", list);
                })
                .await;
            });

            let cfg_srv = cfg_arc.clone();
            let id_srv = identity.clone();
            let tm_srv = transfers.clone();
            let peers_srv = peers_arc.clone();
            let approvals_srv = approvals.clone();
            tauri::async_runtime::spawn(async move {
                let handle_tx = handle_srv.clone();
                let handle_text = handle_srv.clone();
                let on_tx = Arc::new(move |jobs: Vec<TransferJob>| {
                    let _ = handle_tx.emit("transfers-updated", jobs);
                });
                let cfg_notify = cfg_srv.clone();
                let notify_enabled: Arc<dyn Fn() -> bool + Send + Sync> = {
                    let c = cfg_notify.clone();
                    Arc::new(move || c.lock().map(|c| c.notifications).unwrap_or(true))
                };
                let handle_recv = handle_srv.clone();
                let handle_text_note = handle_srv.clone();
                let handle_resume = handle_srv.clone();
                let notify_text = notify_enabled.clone();
                let notify_prompt = notify_enabled.clone();
                let receive_notifier = crate::desktop::ReceiveNotifier::default();
                let on_approval = Arc::new(move |ev: ApprovalEvent| match ev {
                    ApprovalEvent::Open(req) => {
                        // Someone is waiting for an answer: bring the window up.
                        let what = if req.kind == "text" { "text".to_string() } else { req.label.clone() };
                        crate::desktop::notify(
                            &handle_srv,
                            notify_prompt(),
                            "Incoming transfer",
                            &format!("{} wants to send you {what}", req.peer_name),
                        );
                        crate::desktop::show_main_window(&handle_srv);
                        let _ = handle_srv.emit("incoming-request", req);
                    }
                    ApprovalEvent::Closed(id) => {
                        let _ = handle_srv.emit("incoming-closed", id);
                    }
                });
                let ctx = ServerContext {
                    transfers: tm_srv,
                    on_transfers: on_tx,
                    peers: peers_srv,
                    approvals: approvals_srv,
                    on_approval,
                    on_text: Arc::new(move |t| {
                        crate::desktop::notify(
                            &handle_text_note,
                            notify_text(),
                            "Text received",
                            &format!("From {}", t.peer_name),
                        );
                        let _ = handle_text.emit("text-received", t);
                    }),
                    on_received: Arc::new(move |peer: &str, file: &str| {
                        receive_notifier.file_received(&handle_recv, notify_enabled.clone(), peer, file);
                    }),
                    on_resume: Arc::new(move |job_id: String| {
                        let app = handle_resume.clone();
                        tauri::async_runtime::spawn(async move {
                            let state = app.state::<AppState>();
                            if let Err(e) = commands::restart_job(&app, &state, job_id).await {
                                log::warn!("Remote resume failed: {e}");
                            }
                        });
                    }),
                };
                if let Err(e) = run_server(cfg_srv, id_srv, ctx).await {
                    log::error!("WireLink server stopped: {e}");
                }
            });

            let cfg_diag = cfg_arc.clone();
            tauri::async_runtime::spawn(async move {
                let mut tick = interval(Duration::from_secs(3));
                loop {
                    tick.tick().await;
                    if let Ok(c) = cfg_diag.lock() {
                        let report = build_diagnostics(&c);
                        let _ = handle_diag.emit("diagnostics-updated", report);
                    }
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_diagnostics,
            commands::get_peers,
            commands::get_config,
            commands::save_config,
            commands::apply_privilege_optimizations,
            commands::request_pairing_info,
            commands::trust_peer,
            commands::remove_trusted_peer,
            commands::browse_remote_dir,
            commands::create_remote_dir,
            commands::send_files,
            commands::send_folder,
            commands::send_paths,
            commands::retry_transfer,
            commands::pause_transfer,
            commands::pull_remote_file,
            commands::pull_remote_folder,
            commands::get_transfers,
            commands::cancel_transfer,
            commands::fix_adapter_ip,
            commands::respond_incoming,
            commands::send_text,
            commands::check_for_update,
            commands::install_update,
            commands::get_history,
            commands::clear_history,
        ])
        .run(tauri::generate_context!())
        .expect("error while running WireLink");
}
