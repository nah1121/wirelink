use crate::config::{AppConfig, DEFAULT_DISCOVERY_PORT};
use crate::error::{Result, WireLinkError};
use crate::network::diagnostics::{build_diagnostics, DiagnosticReport};
use crate::network::discovery::PeerInfo;
use crate::privilege::apply_cable_optimizations;
use crate::protocol::client::{browse_remote, mkdir_remote, new_send_job, pull_file, push_file, send_control, send_text_remote};
use crate::protocol::frames::{BatchInfo, ControlAction, ControlTarget, RemoteEntry};
use crate::transfer::history::HistoryEntry;
use crate::security::pairing;
use crate::transfer::manager::{TransferDirection, TransferJob, TransferManager, TransferStatus};
use crate::AppState;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize)]
pub struct PairingPrompt {
    pub peer_id: String,
    pub peer_name: String,
    pub ip: String,
    pub fingerprint_sha256: String,
    pub fingerprint_short: String,
    pub pin: String,
}

#[tauri::command]
pub fn get_diagnostics(state: State<'_, AppState>) -> Result<DiagnosticReport> {
    let cfg = state.config.lock().map_err(|_| WireLinkError::Protocol("Lock error".into()))?;
    Ok(build_diagnostics(&cfg))
}

#[tauri::command]
pub fn get_peers(state: State<'_, AppState>) -> Result<Vec<PeerInfo>> {
    let map = state.peers.lock().map_err(|_| WireLinkError::Protocol("Lock error".into()))?;
    Ok(map.values().cloned().collect())
}

#[tauri::command]
pub fn get_config(state: State<'_, AppState>) -> Result<AppConfig> {
    let cfg = state.config.lock().map_err(|_| WireLinkError::Protocol("Lock error".into()))?;
    Ok(cfg.clone())
}

#[tauri::command]
pub fn save_config(app: AppHandle, state: State<'_, AppState>, config: AppConfig) -> Result<AppConfig> {
    std::fs::create_dir_all(&config.shared_dir)?;
    std::fs::create_dir_all(&config.download_dir)?;
    // Change the system setting first so a failure leaves the saved settings untouched.
    crate::desktop::apply_autostart(&app, config.start_with_windows).map_err(|e| {
        WireLinkError::Protocol(format!("Could not change \"start with Windows\": {e}"))
    })?;
    config.save()?;
    state.history.set_enabled(config.history_enabled);
    let mut guard = state.config.lock().map_err(|_| WireLinkError::Protocol("Lock error".into()))?;
    *guard = config.clone();
    Ok(config)
}

#[tauri::command]
pub fn apply_privilege_optimizations(
    state: State<'_, AppState>,
    interface_name: String,
) -> Result<Vec<String>> {
    let (mtu, port, elevated_mode) = {
        let cfg = state.config.lock().map_err(|_| WireLinkError::Protocol("Lock error".into()))?;
        (cfg.target_usb4_mtu, cfg.listen_port, cfg.elevated_mode)
    };
    Ok(apply_cable_optimizations(
        &interface_name,
        mtu,
        port,
        DEFAULT_DISCOVERY_PORT,
        elevated_mode,
    ))
}

/// Compute the deterministic 6-digit SAS PIN shared by both PCs before trusting.
#[tauri::command]
pub fn request_pairing_info(state: State<'_, AppState>, peer_id: String) -> Result<PairingPrompt> {
    let peer = find_peer(&state, &peer_id)?;
    let my_fp = &state.identity.fingerprint_sha256;
    let pin = pairing::derive_pairing_pin(my_fp, &peer.fingerprint_sha256);
    let short = peer.fingerprint_sha256.chars().take(16).collect::<String>();
    Ok(PairingPrompt {
        peer_id: peer.device_id,
        peer_name: peer.device_name,
        ip: peer.ip,
        fingerprint_sha256: peer.fingerprint_sha256,
        fingerprint_short: short,
        pin,
    })
}

#[tauri::command]
pub fn trust_peer(
    app: AppHandle,
    state: State<'_, AppState>,
    device_id: String,
    fingerprint_sha256: String,
) -> Result<()> {
    {
        let mut cfg = state.config.lock().map_err(|_| WireLinkError::Protocol("Lock error".into()))?;
        pairing::trust_peer(&mut cfg, device_id.clone(), fingerprint_sha256)?;
    }
    let updated = {
        let mut map = state.peers.lock().map_err(|_| WireLinkError::Protocol("Lock error".into()))?;
        if let Some(p) = map.get_mut(&device_id) {
            p.trusted = true;
        }
        map.values().cloned().collect::<Vec<_>>()
    };
    let _ = app.emit("peers-updated", updated);
    Ok(())
}

#[tauri::command]
pub fn remove_trusted_peer(state: State<'_, AppState>, device_id: String) -> Result<()> {
    let mut cfg = state.config.lock().map_err(|_| WireLinkError::Protocol("Lock error".into()))?;
    pairing::remove_peer(&mut cfg, &device_id)
}

#[tauri::command]
pub async fn browse_remote_dir(
    state: State<'_, AppState>,
    peer_id: String,
    relative_path: String,
) -> Result<Vec<RemoteEntry>> {
    let peer = find_peer(&state, &peer_id)?;
    browse_remote(&peer, &relative_path).await
}

#[tauri::command]
pub async fn create_remote_dir(
    state: State<'_, AppState>,
    peer_id: String,
    relative_path: String,
) -> Result<()> {
    let peer = find_peer(&state, &peer_id)?;
    mkdir_remote(&peer, &relative_path).await
}

fn emitter(app: &AppHandle) -> Arc<dyn Fn(Vec<TransferJob>) + Send + Sync> {
    let app = app.clone();
    Arc::new(move |jobs: Vec<TransferJob>| {
        let _ = app.emit("transfers-updated", jobs);
    })
}

/// What to send and where it goes on the other PC.
#[derive(Clone)]
pub struct SendTask {
    pub peer_id: String,
    pub local_path: PathBuf,
    pub remote_subdir: String,
}

/// Expand files and folders into individual (file, destination folder) pairs.
/// Folders keep their structure under the folder's own name.
fn expand_paths(paths: &[PathBuf], remote_subdir: &str) -> Result<Vec<(PathBuf, String)>> {
    let join = |base: &str, extra: &str| -> String {
        match (base.trim_matches('/'), extra.trim_matches('/')) {
            ("", e) => e.to_string(),
            (b, "") => b.to_string(),
            (b, e) => format!("{b}/{e}"),
        }
    };
    let mut out = Vec::new();
    for path in paths {
        if path.is_dir() {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "folder".into());
            let base = join(remote_subdir, &name);
            for entry in WalkDir::new(path).into_iter().filter_map(|e| e.ok()) {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let Ok(rel) = p.strip_prefix(path) else { continue };
                let parent = rel
                    .parent()
                    .map(|x| x.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                out.push((p.to_path_buf(), join(&base, &parent)));
            }
        } else if path.is_file() {
            out.push((path.clone(), remote_subdir.trim_matches('/').to_string()));
        } else {
            return Err(WireLinkError::Protocol(format!("Not found: {}", path.display())));
        }
    }
    if out.is_empty() {
        return Err(WireLinkError::Protocol("Nothing to send (the folder has no files)".into()));
    }
    Ok(out)
}

fn batch_label(paths: &[PathBuf]) -> String {
    match paths {
        [one] => one
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "item".into()),
        many => format!("{} items", many.len()),
    }
}

/// Queue every file as a job (shown at once as "Queued"), then send them one after another
/// in the background. The receiver is asked once for the whole batch.
fn enqueue_send(
    app: &AppHandle,
    state: &State<'_, AppState>,
    peer: PeerInfo,
    peer_id: String,
    items: Vec<(PathBuf, String)>,
    label: String,
) -> Result<Vec<TransferJob>> {
    let mut jobs = Vec::new();
    let mut total_bytes = 0u64;
    for (path, subdir) in &items {
        let job = new_send_job(&peer.device_name, path, subdir)?;
        if state.transfers.has_unfinished(&peer.device_name, &job.relative_path, TransferDirection::Send, None) {
            return Err(WireLinkError::Protocol(format!(
                "{} is already in the transfer list. Resume or cancel it first.",
                job.file_name
            )));
        }
        total_bytes += job.total_bytes;
        state.transfers.upsert(job.clone());
        if let Ok(mut t) = state.send_tasks.lock() {
            t.insert(
                job.id.clone(),
                SendTask { peer_id: peer_id.clone(), local_path: path.clone(), remote_subdir: subdir.clone() },
            );
        }
        jobs.push(job);
    }
    let on_tx = emitter(app);
    on_tx(state.transfers.list());

    let batch = BatchInfo {
        id: uuid::Uuid::new_v4().to_string(),
        label,
        file_count: jobs.len() as u32,
        total_bytes,
    };
    let queue: Vec<(String, PathBuf)> =
        jobs.iter().zip(items.iter()).map(|(j, (p, _))| (j.id.clone(), p.clone())).collect();
    let transfers = state.transfers.clone();
    tauri::async_runtime::spawn(async move {
        run_send_queue(peer, queue, batch, transfers, on_tx).await;
    });
    Ok(jobs)
}

async fn run_send_queue(
    peer: PeerInfo,
    queue: Vec<(String, PathBuf)>,
    batch: BatchInfo,
    transfers: TransferManager,
    on_tx: Arc<dyn Fn(Vec<TransferJob>) + Send + Sync>,
) {
    let mut declined = false;
    for (job_id, path) in queue {
        if transfers.is_stopped(&job_id) {
            continue; // cancelled or paused while still queued
        }
        // Claims the job; skipped if a retry already took it over.
        let Some(_run) = transfers.try_begin(&job_id) else { continue };
        if declined {
            transfers.mark_declined(&job_id, format!("{} declined the transfer", peer.device_name));
            on_tx(transfers.list());
            continue;
        }
        let result = push_file(
            peer.clone(),
            &path,
            &job_id,
            transfers.clone(),
            on_tx.clone(),
            Some(batch.clone()),
        )
        .await;
        if matches!(result, Err(WireLinkError::Declined(_))) {
            declined = true; // do not keep knocking for every remaining file
        }
    }
}

/// Send any mix of files and folders (also used for drag and drop).
#[tauri::command]
pub async fn send_paths(
    app: AppHandle,
    state: State<'_, AppState>,
    peer_id: String,
    paths: Vec<String>,
    remote_subdir: String,
) -> Result<Vec<TransferJob>> {
    let peer = find_peer(&state, &peer_id)?;
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    let items = expand_paths(&paths, &remote_subdir)?;
    enqueue_send(&app, &state, peer, peer_id, items, batch_label(&paths))
}

#[tauri::command]
pub async fn send_files(
    app: AppHandle,
    state: State<'_, AppState>,
    peer_id: String,
    file_paths: Vec<String>,
    remote_subdir: String,
) -> Result<Vec<TransferJob>> {
    send_paths(app, state, peer_id, file_paths, remote_subdir).await
}

#[tauri::command]
pub async fn send_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    peer_id: String,
    folder_path: String,
    remote_subdir: String,
) -> Result<Vec<TransferJob>> {
    send_paths(app, state, peer_id, vec![folder_path], remote_subdir).await
}

fn peer_by_name(state: &AppState, name: &str) -> Result<PeerInfo> {
    let map = state.peers.lock().map_err(|_| WireLinkError::Protocol("Lock error".into()))?;
    map.values()
        .find(|p| p.device_name == name)
        .cloned()
        .ok_or_else(|| WireLinkError::PeerNotFound(name.to_string()))
}

/// Which job id the other PC knows this transfer by, and which end it is.
fn remote_handle(job: &TransferJob) -> Option<(String, ControlTarget)> {
    match (&job.remote_id, job.direction) {
        (Some(rid), _) => Some((rid.clone(), ControlTarget::Sender)),
        (None, TransferDirection::Send) => Some((job.id.clone(), ControlTarget::Receiver)),
        _ => None,
    }
}

/// Best effort: tell the other PC, but never let an unreachable peer block the local action.
async fn tell_peer(state: &AppState, job: &TransferJob, action: ControlAction) -> Result<()> {
    let Some((rid, target)) = remote_handle(job) else { return Ok(()) };
    let peer = peer_by_name(state, &job.peer_name)?;
    match tokio::time::timeout(
        std::time::Duration::from_millis(1500),
        send_control(&peer, &rid, target, action),
    )
    .await
    {
        Ok(r) => r,
        Err(_) => Err(WireLinkError::Protocol("The other PC did not answer".into())),
    }
}

/// Continue a paused, failed, declined or cancelled transfer on the same card.
pub async fn restart_job(app: &AppHandle, state: &AppState, transfer_id: String) -> Result<()> {
    let job = state
        .transfers
        .get(&transfer_id)
        .ok_or_else(|| WireLinkError::Protocol("That transfer is no longer in the list".into()))?;
    if !job.can_resume {
        return Err(WireLinkError::Protocol("This transfer cannot be restarted from here".into()));
    }
    let on_tx = emitter(app);

    // A file the other PC is sending us: ask the sender to start it again; it reuses this card.
    if let Some(rid) = &job.remote_id {
        let peer = peer_by_name(state, &job.peer_name)?;
        send_control(&peer, rid, ControlTarget::Sender, ControlAction::Resume).await?;
        state.transfers.reset_for_retry(&transfer_id);
        on_tx(state.transfers.list());
        return Ok(());
    }

    let peer = peer_by_name(state, &job.peer_name)?;
    if state
        .transfers
        .has_unfinished(&job.peer_name, &job.relative_path, job.direction, Some(&job.id))
    {
        return Err(WireLinkError::Protocol("This file is already being transferred".into()));
    }
    // The old task may still be closing its connection; give it a moment.
    let mut reset = false;
    for _ in 0..15 {
        if state.transfers.reset_for_retry(&transfer_id) {
            reset = true;
            break;
        }
        let done = state
            .transfers
            .get(&transfer_id)
            .map(|j| j.status == TransferStatus::Completed)
            .unwrap_or(true);
        if done {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    if !reset {
        return Err(WireLinkError::Protocol("This transfer cannot be restarted right now".into()));
    }
    on_tx(state.transfers.list());
    let transfers = state.transfers.clone();

    match job.direction {
        TransferDirection::Send => {
            let task = state
                .send_tasks
                .lock()
                .map_err(|_| WireLinkError::Protocol("Lock error".into()))?
                .get(&transfer_id)
                .cloned()
                .ok_or_else(|| WireLinkError::Protocol("Only sends can be retried".into()))?;
            let batch = BatchInfo {
                id: uuid::Uuid::new_v4().to_string(),
                label: job.file_name.clone(),
                file_count: 1,
                total_bytes: job.total_bytes,
            };
            let queue = vec![(transfer_id.clone(), task.local_path.clone())];
            tauri::async_runtime::spawn(async move {
                run_send_queue(peer, queue, batch, transfers, on_tx).await;
            });
        }
        TransferDirection::Receive => {
            let (download_dir, policy) = {
                let cfg = state.config.lock().map_err(|_| WireLinkError::Protocol("Lock error".into()))?;
                (PathBuf::from(&cfg.download_dir), cfg.duplicate_policy)
            };
            let relative_path = job.relative_path.clone();
            tauri::async_runtime::spawn(async move {
                let Some(_run) = transfers.try_begin(&transfer_id) else { return };
                let _ = pull_file(
                    peer,
                    &relative_path,
                    &download_dir,
                    policy,
                    transfers.clone(),
                    on_tx,
                    Some(transfer_id.clone()),
                )
                .await;
            });
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn retry_transfer(
    app: AppHandle,
    state: State<'_, AppState>,
    transfer_id: String,
) -> Result<()> {
    restart_job(&app, &state, transfer_id).await
}

/// Stop a transfer but keep the partial file, on both PCs. Retry/Resume continues the same card.
#[tauri::command]
pub async fn pause_transfer(app: AppHandle, state: State<'_, AppState>, transfer_id: String) -> Result<()> {
    let job = state
        .transfers
        .get(&transfer_id)
        .filter(|j| j.can_resume)
        .ok_or_else(|| WireLinkError::Protocol("This transfer cannot be paused".into()))?;
    // Tell the other PC first so it records a pause rather than a dropped connection.
    let _ = tell_peer(&state, &job, ControlAction::Pause).await;
    state.transfers.pause(&transfer_id);
    emitter(&app)(state.transfers.list());
    Ok(())
}

#[tauri::command]
pub async fn pull_remote_file(
    app: AppHandle,
    state: State<'_, AppState>,
    peer_id: String,
    relative_path: String,
) -> Result<TransferJob> {
    let peer = find_peer(&state, &peer_id)?;
    let (download_dir, policy) = {
        let cfg = state.config.lock().map_err(|_| WireLinkError::Protocol("Lock error".into()))?;
        (PathBuf::from(&cfg.download_dir), cfg.duplicate_policy)
    };
    pull_file(peer, &relative_path, &download_dir, policy, state.transfers.clone(), emitter(&app), None).await
}

/// Recursively pull a remote folder (including empty directories) from the peer's shared folder.
#[tauri::command]
pub async fn pull_remote_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    peer_id: String,
    relative_path: String,
) -> Result<Vec<TransferJob>> {
    let peer = find_peer(&state, &peer_id)?;
    let (download_dir, policy) = {
        let cfg = state.config.lock().map_err(|_| WireLinkError::Protocol("Lock error".into()))?;
        (PathBuf::from(&cfg.download_dir), cfg.duplicate_policy)
    };

    let mut stack = vec![relative_path];
    let mut jobs = Vec::new();
    while let Some(dir) = stack.pop() {
        let local_target = crate::security::path_guard::resolve_safe_path(&download_dir, &dir)?;
        std::fs::create_dir_all(&local_target)?;
        let entries = browse_remote(&peer, &dir).await?;
        for entry in entries {
            if entry.is_dir {
                stack.push(entry.relative_path);
            } else {
                let job = pull_file(
                    peer.clone(),
                    &entry.relative_path,
                    &download_dir,
                    policy,
                    state.transfers.clone(),
                    emitter(&app),
                    None,
                )
                .await?;
                jobs.push(job);
            }
        }
    }
    Ok(jobs)
}

#[tauri::command]
pub fn get_transfers(state: State<'_, AppState>) -> Result<Vec<TransferJob>> {
    Ok(state.transfers.list())
}

/// Switch a mismatched cable adapter back to automatic IP (Windows asks for approval).
#[tauri::command]
pub async fn fix_adapter_ip(interface_name: String) -> Result<String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::network::adapter_fix::set_adapter_automatic(&interface_name)
    })
    .await
    .map_err(|e| WireLinkError::Protocol(e.to_string()))?
}

#[tauri::command]
pub async fn send_text(state: State<'_, AppState>, peer_id: String, text: String) -> Result<()> {
    let peer = find_peer(&state, &peer_id)?;
    send_text_remote(&peer, &text).await
}

/// The user's answer to an incoming-transfer prompt.
#[tauri::command]
pub fn respond_incoming(state: State<'_, AppState>, request_id: String, accept: bool) -> Result<()> {
    state.approvals.respond(&request_id, accept);
    Ok(())
}

#[tauri::command]
pub fn get_history(state: State<'_, AppState>) -> Result<Vec<HistoryEntry>> {
    Ok(state.history.list())
}

#[tauri::command]
pub fn clear_history(state: State<'_, AppState>) -> Result<()> {
    state.history.clear();
    Ok(())
}

#[tauri::command]
pub async fn cancel_transfer(app: AppHandle, state: State<'_, AppState>, transfer_id: String) -> Result<()> {
    if let Some(job) = state.transfers.get(&transfer_id).filter(|j| j.can_resume) {
        let _ = tell_peer(&state, &job, ControlAction::Cancel).await;
    }
    state.transfers.cancel(&transfer_id);
    emitter(&app)(state.transfers.list());
    Ok(())
}

fn find_peer(state: &State<'_, AppState>, peer_id: &str) -> Result<PeerInfo> {
    let map = state.peers.lock().map_err(|_| WireLinkError::Protocol("Lock error".into()))?;
    map.get(peer_id)
        .cloned()
        .ok_or_else(|| WireLinkError::PeerNotFound(peer_id.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_keep_their_structure_and_files_go_to_the_target_folder() {
        let root = std::env::temp_dir().join(format!("wirelink_expand_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("photos/2024/trip")).unwrap();
        std::fs::create_dir_all(root.join("photos/empty")).unwrap();
        std::fs::write(root.join("photos/a.jpg"), b"1").unwrap();
        std::fs::write(root.join("photos/2024/trip/b.jpg"), b"2").unwrap();
        std::fs::write(root.join("note.txt"), b"3").unwrap();

        let items = expand_paths(&[root.join("photos"), root.join("note.txt")], "inbox").unwrap();
        let mut got: Vec<(String, String)> = items
            .iter()
            .map(|(p, d)| (p.file_name().unwrap().to_string_lossy().to_string(), d.clone()))
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("a.jpg".to_string(), "inbox/photos".to_string()),
                ("b.jpg".to_string(), "inbox/photos/2024/trip".to_string()),
                ("note.txt".to_string(), "inbox".to_string()),
            ]
        );
        // No destination subfolder: folder lands under its own name at the top.
        let top = expand_paths(&[root.join("photos")], "").unwrap();
        assert!(top.iter().any(|(_, d)| d == "photos"));
        assert!(expand_paths(&[root.join("missing")], "").is_err());
        assert!(expand_paths(&[root.join("photos/empty")], "").is_err(), "an empty folder has nothing to send");
        let _ = std::fs::remove_dir_all(root);
    }
}

/// An update found by `check_for_update`, kept until the user chooses to install it.
#[derive(Default)]
pub struct PendingUpdate(pub std::sync::Mutex<Option<tauri_plugin_updater::Update>>);

#[derive(Debug, Clone, Serialize)]
pub struct UpdateInfo {
    pub version: String,
    pub current: String,
    pub notes: Option<String>,
}

/// Look for a newer release. `Ok(None)` means this is the latest version.
#[tauri::command]
pub async fn check_for_update(app: AppHandle, pending: State<'_, PendingUpdate>) -> Result<Option<UpdateInfo>> {
    use tauri_plugin_updater::UpdaterExt;
    let updater = app
        .updater_builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| WireLinkError::Protocol(format!("Updates are not set up: {e}")))?;
    match updater.check().await {
        Ok(Some(u)) => {
            let info = UpdateInfo { version: u.version.clone(), current: u.current_version.clone(), notes: u.body.clone() };
            if let Ok(mut slot) = pending.0.lock() {
                *slot = Some(u);
            }
            Ok(Some(info))
        }
        Ok(None) => Ok(None),
        Err(e) => Err(WireLinkError::Protocol(format!("Could not check for updates: {e}"))),
    }
}

/// Download and install the update found earlier, then restart.
#[tauri::command]
pub async fn install_update(app: AppHandle, pending: State<'_, PendingUpdate>) -> Result<()> {
    let update = pending.0.lock().ok().and_then(|mut s| s.take());
    let Some(update) = update else {
        return Err(WireLinkError::Protocol("Check for updates first".into()));
    };
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|e| WireLinkError::Protocol(format!("Update failed: {e}")))?;
    app.restart()
}
