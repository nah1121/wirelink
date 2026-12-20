use crate::config::{AppConfig, DEFAULT_DISCOVERY_PORT};
use crate::error::{Result, WireLinkError};
use crate::network::diagnostics::{build_diagnostics, DiagnosticReport};
use crate::network::discovery::PeerInfo;
use crate::privilege::apply_cable_optimizations;
use crate::protocol::client::{browse_remote, mkdir_remote, pull_file, push_file};
use crate::protocol::frames::{BatchInfo, RemoteEntry};
use crate::transfer::history::HistoryEntry;
use crate::security::pairing;
use crate::transfer::manager::{TransferJob, TransferManager};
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
pub fn save_config(state: State<'_, AppState>, config: AppConfig) -> Result<AppConfig> {
    std::fs::create_dir_all(&config.shared_dir)?;
    std::fs::create_dir_all(&config.download_dir)?;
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

/// One question for the whole send: the receiver asks its user once, not once per file.
fn make_batch(label: String, files: &[PathBuf]) -> BatchInfo {
    let total_bytes = files
        .iter()
        .filter_map(|f| std::fs::metadata(f).ok())
        .map(|m| m.len())
        .sum();
    BatchInfo {
        id: uuid::Uuid::new_v4().to_string(),
        label,
        file_count: files.len() as u32,
        total_bytes,
    }
}

#[tauri::command]
pub async fn send_files(
    app: AppHandle,
    state: State<'_, AppState>,
    peer_id: String,
    file_paths: Vec<String>,
    remote_subdir: String,
) -> Result<Vec<TransferJob>> {
    let peer = find_peer(&state, &peer_id)?;
    let files: Vec<PathBuf> = file_paths.into_iter().map(PathBuf::from).collect();
    let label = match files.as_slice() {
        [one] => one
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".into()),
        many => format!("{} files", many.len()),
    };
    let batch = make_batch(label, &files);
    let mut started_jobs = Vec::new();
    for local_path in files {
        let job = push_file(
            peer.clone(),
            &local_path,
            &remote_subdir,
            state.transfers.clone(),
            emitter(&app),
            Some(batch.clone()),
        )
        .await?;
        started_jobs.push(job);
    }
    Ok(started_jobs)
}

/// Send a local folder recursively, keeping its structure. Sending is one question on the other PC.
#[tauri::command]
pub async fn send_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    peer_id: String,
    folder_path: String,
    remote_subdir: String,
) -> Result<Vec<TransferJob>> {
    let peer = find_peer(&state, &peer_id)?;
    let root = PathBuf::from(&folder_path);
    if !root.is_dir() {
        return Err(WireLinkError::Protocol("Selected path is not a folder".into()));
    }
    let root_name = root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("folder")
        .to_string();
    let base_remote = if remote_subdir.trim().is_empty() {
        root_name.clone()
    } else {
        format!("{}/{}", remote_subdir.trim_end_matches('/'), root_name)
    };

    // (file, destination folder on the other PC); the receiver creates folders as files arrive.
    let mut files: Vec<(PathBuf, String)> = Vec::new();
    for entry in WalkDir::new(&root).into_iter().filter_map(|e| e.ok()) {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Ok(rel) = path.strip_prefix(&root) else { continue };
        let parent_rel = rel
            .parent()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let target_dir = if parent_rel.is_empty() {
            base_remote.clone()
        } else {
            format!("{base_remote}/{parent_rel}")
        };
        files.push((path.to_path_buf(), target_dir));
    }
    let paths: Vec<PathBuf> = files.iter().map(|(p, _)| p.clone()).collect();
    let batch = make_batch(root_name, &paths);

    let mut jobs = Vec::new();
    for (path, target_dir) in files {
        let job = push_file(
            peer.clone(),
            &path,
            &target_dir,
            state.transfers.clone(),
            emitter(&app),
            Some(batch.clone()),
        )
        .await?;
        jobs.push(job);
    }
    Ok(jobs)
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
    pull_file(peer, &relative_path, &download_dir, policy, state.transfers.clone(), emitter(&app)).await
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
pub fn cancel_transfer(state: State<'_, AppState>, transfer_id: String) -> Result<()> {
    state.transfers.cancel(&transfer_id);
    Ok(())
}

fn find_peer(state: &State<'_, AppState>, peer_id: &str) -> Result<PeerInfo> {
    let map = state.peers.lock().map_err(|_| WireLinkError::Protocol("Lock error".into()))?;
    map.get(peer_id)
        .cloned()
        .ok_or_else(|| WireLinkError::PeerNotFound(peer_id.to_string()))
}
