use crate::error::{Result, WireLinkError};
use crate::network::discovery::PeerInfo;
use crate::network::interface::peer_socket_addr;
use crate::config::DuplicatePolicy;
use crate::protocol::frames::{
    read_json_frame, write_json_frame, BatchInfo, ControlAction, ControlTarget, RemoteEntry, RequestFrame,
    ResponseFrame,
};
use crate::security::path_guard::{resolve_safe_path, sanitize_component};
use crate::security::tls::DeviceIdentity;
use crate::transfer::hasher::{check_free_space, part_path_for, resolve_duplicate};
use crate::transfer::manager::{TransferDirection, TransferJob, TransferManager, TransferStatus};
use crate::transfer::pipeline::{hash_prefix_async, recv_file, send_file};
use rustls::pki_types::ServerName;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use uuid::Uuid;

async fn connect_pinned(peer: &PeerInfo) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
    if !peer.trusted {
        return Err(WireLinkError::UntrustedPeer(peer.device_name.clone()));
    }
    let client_cfg = DeviceIdentity::build_pinned_client_config(&peer.fingerprint_sha256)?;
    let connector = TlsConnector::from(client_cfg);
    let addr = peer_socket_addr(&peer.ip, peer.port)?;
    let tcp = tokio::time::timeout(std::time::Duration::from_secs(8), TcpStream::connect(addr))
        .await
        .map_err(|_| {
            WireLinkError::Protocol(format!(
                "Could not reach {} on {addr} within 8 s. Check the cable and that WireLink is running there.",
                peer.device_name
            ))
        })??;
    let _ = tcp.set_nodelay(true);
    crate::protocol::tune_socket(&tcp);
    let server_name = ServerName::try_from("wirelink.local".to_string())
        .map_err(|e| WireLinkError::Tls(e.to_string()))?;
    let tls = connector
        .connect(server_name, tcp)
        .await
        .map_err(|e| WireLinkError::Tls(e.to_string()))?;
    Ok(tls)
}

pub async fn browse_remote(peer: &PeerInfo, relative_path: &str) -> Result<Vec<RemoteEntry>> {
    let mut stream = connect_pinned(peer).await?;
    write_json_frame(
        &mut stream,
        &RequestFrame::BrowseDir {
            relative_path: relative_path.to_string(),
        },
    )
    .await?;
    match read_json_frame::<_, ResponseFrame>(&mut stream).await? {
        ResponseFrame::DirListing { entries } => Ok(entries),
        ResponseFrame::Error { message } => Err(WireLinkError::Protocol(message)),
        other => Err(WireLinkError::Protocol(format!("Unexpected response: {other:?}"))),
    }
}

/// Send a text message / clipboard contents. The other PC's user is asked to accept it.
pub async fn send_text_remote(peer: &PeerInfo, text: &str) -> Result<()> {
    if text.is_empty() {
        return Err(WireLinkError::Protocol("There is no text to send".into()));
    }
    if text.len() > crate::protocol::frames::MAX_TEXT_BYTES {
        return Err(WireLinkError::Protocol("That text is too large (limit 1 MB)".into()));
    }
    let mut stream = connect_pinned(peer).await?;
    write_json_frame(&mut stream, &RequestFrame::SendText { text: text.to_string() }).await?;
    match read_json_frame::<_, ResponseFrame>(&mut stream).await? {
        ResponseFrame::Ok { .. } => Ok(()),
        ResponseFrame::Declined => Err(WireLinkError::Declined(format!("{} declined the message", peer.device_name))),
        ResponseFrame::Error { message } => Err(WireLinkError::Protocol(message)),
        other => Err(WireLinkError::Protocol(format!("Unexpected response: {other:?}"))),
    }
}

/// Tell the other PC to pause, cancel or resume a transfer. `transfer_id` is the sender's job id.
pub async fn send_control(
    peer: &PeerInfo,
    transfer_id: &str,
    target: ControlTarget,
    action: ControlAction,
) -> Result<()> {
    let mut stream = connect_pinned(peer).await?;
    write_json_frame(
        &mut stream,
        &RequestFrame::Control { transfer_id: transfer_id.to_string(), target, action },
    )
    .await?;
    match read_json_frame::<_, ResponseFrame>(&mut stream).await? {
        ResponseFrame::Ok { .. } => Ok(()),
        ResponseFrame::Error { message } => Err(WireLinkError::Protocol(message)),
        other => Err(WireLinkError::Protocol(format!("Unexpected response: {other:?}"))),
    }
}

pub async fn mkdir_remote(peer: &PeerInfo, relative_path: &str) -> Result<()> {
    let mut stream = connect_pinned(peer).await?;
    write_json_frame(
        &mut stream,
        &RequestFrame::Mkdir {
            relative_path: relative_path.to_string(),
        },
    )
    .await?;
    match read_json_frame::<_, ResponseFrame>(&mut stream).await? {
        ResponseFrame::Ok { .. } => Ok(()),
        ResponseFrame::Error { message } => Err(WireLinkError::Protocol(message)),
        other => Err(WireLinkError::Protocol(format!("Unexpected response: {other:?}"))),
    }
}

/// Create a Queued send job so it shows up in the list before any network work starts.
pub fn new_send_job(peer_name: &str, local_path: &Path, remote_subdir: &str) -> Result<TransferJob> {
    let file_name = local_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| WireLinkError::Protocol("Invalid local file name".into()))?;
    let safe_name = sanitize_component(file_name);
    let relative_path = if remote_subdir.trim().is_empty() {
        safe_name.clone()
    } else {
        format!("{}/{}", remote_subdir.trim_end_matches('/'), safe_name)
    };
    Ok(TransferJob {
        id: Uuid::new_v4().to_string(),
        direction: TransferDirection::Send,
        peer_name: peer_name.to_string(),
        file_name: safe_name,
        relative_path,
        total_bytes: fs::metadata(local_path)?.len(),
        transferred_bytes: 0,
        speed_bytes_per_sec: 0,
        blake3_hex: None,
        status: TransferStatus::Queued,
        error: None,
        resumed_from_byte: 0,
        saved_path: None,
        can_resume: true,
        remote_id: None,
    })
}

/// Send one file for an existing (queued) job. Any failure is recorded on the job.
pub async fn push_file(
    peer: PeerInfo,
    local_path: &Path,
    job_id: &str,
    transfers: TransferManager,
    on_transfers: Arc<dyn Fn(Vec<TransferJob>) + Send + Sync>,
    batch: Option<BatchInfo>,
) -> Result<TransferJob> {
    let result = push_file_inner(&peer, local_path, job_id, &transfers, &on_transfers, batch).await;
    if let Err(e) = &result {
        let already_final = transfers
            .get(job_id)
            .map(|j| j.status.is_finished() || j.status == TransferStatus::Paused)
            .unwrap_or(true);
        if !already_final {
            transfers.mark_failed(job_id, e.to_string());
        }
        on_transfers(transfers.list());
    }
    result
}

async fn push_file_inner(
    peer: &PeerInfo,
    local_path: &Path,
    job_id: &str,
    transfers: &TransferManager,
    on_transfers: &Arc<dyn Fn(Vec<TransferJob>) + Send + Sync>,
    batch: Option<BatchInfo>,
) -> Result<TransferJob> {
    let initial = transfers
        .get(job_id)
        .ok_or_else(|| WireLinkError::Protocol("Transfer job vanished".into()))?;
    let relative_path = initial.relative_path.clone();
    let total_bytes = initial.total_bytes;
    let job_id = job_id.to_string();
    transfers.set_status(&job_id, TransferStatus::Transferring);
    on_transfers(transfers.list());

    let mut stream = connect_pinned(peer).await?;
    write_json_frame(
        &mut stream,
        &RequestFrame::PushFileInit {
            relative_path,
            total_bytes,
            batch,
            transfer_id: Some(job_id.clone()),
        },
    )
    .await?;

    // The other PC may be waiting for its user to accept; keep the Cancel button working meanwhile.
    transfers.set_status(&job_id, TransferStatus::AwaitingApproval);
    on_transfers(transfers.list());
    let reply = {
        let fut = read_json_frame::<_, ResponseFrame>(&mut stream);
        tokio::pin!(fut);
        loop {
            tokio::select! {
                r = &mut fut => break r,
                _ = tokio::time::sleep(std::time::Duration::from_millis(400)) => {
                    if transfers.is_stopped(&job_id) {
                        on_transfers(transfers.list());
                        return Err(WireLinkError::Cancelled);
                    }
                }
            }
        }
    };
    let resume_offset = match reply? {
        ResponseFrame::PushReady { resume_offset } => resume_offset,
        ResponseFrame::Declined => {
            let msg = format!("{} declined the transfer", peer.device_name);
            transfers.mark_declined(&job_id, msg.clone());
            on_transfers(transfers.list());
            return Err(WireLinkError::Declined(msg));
        }
        ResponseFrame::Skipped => {
            transfers.mark_skipped(&job_id, format!("Already on {}; skipped", peer.device_name));
            on_transfers(transfers.list());
            return Ok(transfers
                .list()
                .into_iter()
                .find(|j| j.id == job_id)
                .unwrap_or(initial));
        }
        ResponseFrame::Error { message } => {
            transfers.mark_failed(&job_id, message.clone());
            on_transfers(transfers.list());
            return Err(WireLinkError::Protocol(message));
        }
        other => return Err(WireLinkError::Protocol(format!("Unexpected response: {other:?}"))),
    };
    transfers.set_status(&job_id, TransferStatus::Transferring);

    // Only a resumed upload needs a hash up front (of the part the peer already has).
    let hasher = if resume_offset > 0 {
        transfers.update_progress(&job_id, resume_offset, 0, TransferStatus::Hashing);
        on_transfers(transfers.list());
        hash_prefix_async(local_path.to_path_buf(), resume_offset).await?
    } else {
        blake3::Hasher::new()
    };

    let started = Instant::now();
    let blake3_hex = send_file(
        &mut stream,
        local_path,
        resume_offset,
        total_bytes,
        hasher,
        |sent| {
            let elapsed = started.elapsed().as_secs_f64().max(0.05);
            let speed = ((sent - resume_offset) as f64 / elapsed) as u64;
            transfers.update_progress(&job_id, sent, speed, TransferStatus::Transferring);
            on_transfers(transfers.list());
        },
        || transfers.is_stopped(&job_id),
    )
    .await?;

    transfers.update_progress(&job_id, total_bytes, 0, TransferStatus::Verifying);
    on_transfers(transfers.list());
    write_json_frame(&mut stream, &RequestFrame::PushDone { blake3_hex: blake3_hex.clone() }).await?;

    match read_json_frame::<_, ResponseFrame>(&mut stream).await? {
        ResponseFrame::Ok { .. } => {
            transfers.mark_done(&job_id, blake3_hex);
            on_transfers(transfers.list());
        }
        ResponseFrame::Error { message } => {
            transfers.mark_failed(&job_id, message.clone());
            on_transfers(transfers.list());
            return Err(WireLinkError::Protocol(message));
        }
        other => return Err(WireLinkError::Protocol(format!("Unexpected response: {other:?}"))),
    }

    Ok(transfers
        .list()
        .into_iter()
        .find(|j| j.id == job_id)
        .unwrap_or(initial))
}

/// Download one file. With `reuse`, that existing job (a paused or failed card) is continued in
/// place instead of a new card being created.
pub async fn pull_file(
    peer: PeerInfo,
    remote_relative_path: &str,
    download_dir: &Path,
    policy: DuplicatePolicy,
    transfers: TransferManager,
    on_transfers: Arc<dyn Fn(Vec<TransferJob>) + Send + Sync>,
    reuse: Option<String>,
) -> Result<TransferJob> {
    let result = pull_file_inner(
        peer,
        remote_relative_path,
        download_dir,
        policy,
        &transfers,
        &on_transfers,
        reuse.as_deref(),
    )
    .await;
    if let (Err(e), Some(id)) = (&result, reuse.as_deref()) {
        let open = transfers
            .get(id)
            .map(|j| !j.status.is_finished() && j.status != TransferStatus::Paused)
            .unwrap_or(false);
        if open {
            transfers.mark_failed(id, e.to_string());
        }
        on_transfers(transfers.list());
    }
    result
}

async fn pull_file_inner(
    peer: PeerInfo,
    remote_relative_path: &str,
    download_dir: &Path,
    policy: DuplicatePolicy,
    transfers: &TransferManager,
    on_transfers: &Arc<dyn Fn(Vec<TransferJob>) + Send + Sync>,
    reuse: Option<&str>,
) -> Result<TransferJob> {
    let final_path = resolve_safe_path(download_dir, remote_relative_path)?;
    if let Some(parent) = final_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let part_path = part_path_for(&final_path);
    if !part_path.exists() && resolve_duplicate(&final_path, policy).is_none() {
        let name = final_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let skip_id = match reuse {
            Some(id) => id.to_string(),
            None => {
                let job = TransferJob {
                    id: Uuid::new_v4().to_string(),
                    direction: TransferDirection::Receive,
                    peer_name: peer.device_name.clone(),
                    file_name: name,
                    relative_path: remote_relative_path.to_string(),
                    total_bytes: 0,
                    transferred_bytes: 0,
                    speed_bytes_per_sec: 0,
                    blake3_hex: None,
                    status: TransferStatus::Queued,
                    error: None,
                    resumed_from_byte: 0,
                    saved_path: None,
                    can_resume: true,
                    remote_id: None,
                };
                let id = job.id.clone();
                transfers.upsert(job);
                id
            }
        };
        transfers.mark_skipped(&skip_id, "Already exists here; skipped".into());
        on_transfers(transfers.list());
        return transfers
            .get(&skip_id)
            .ok_or_else(|| WireLinkError::Protocol("Transfer job vanished".into()));
    }
    let offset = if part_path.exists() {
        fs::metadata(&part_path)?.len()
    } else {
        0
    };

    let mut stream = connect_pinned(&peer).await?;
    write_json_frame(
        &mut stream,
        &RequestFrame::PullFile {
            relative_path: remote_relative_path.to_string(),
            offset,
        },
    )
    .await?;

    let (file_name, total_bytes, start_offset) =
        match read_json_frame::<_, ResponseFrame>(&mut stream).await? {
            ResponseFrame::PullReady {
                file_name,
                total_bytes,
                start_offset,
            } => (file_name, total_bytes, start_offset),
            ResponseFrame::Error { message } => return Err(WireLinkError::Protocol(message)),
            other => return Err(WireLinkError::Protocol(format!("Unexpected response: {other:?}"))),
        };

    check_free_space(download_dir, total_bytes.saturating_sub(start_offset))?;

    let (job_id, initial, _run) = match reuse {
        Some(id) => {
            transfers.begin_receive(id, file_name, total_bytes, start_offset);
            let job = transfers
                .get(id)
                .ok_or_else(|| WireLinkError::Protocol("Transfer job vanished".into()))?;
            (id.to_string(), job, None)
        }
        None => {
            let id = Uuid::new_v4().to_string();
            let job = TransferJob {
                id: id.clone(),
                direction: TransferDirection::Receive,
                peer_name: peer.device_name.clone(),
                file_name,
                relative_path: remote_relative_path.to_string(),
                total_bytes,
                transferred_bytes: start_offset,
                speed_bytes_per_sec: 0,
                blake3_hex: None,
                status: TransferStatus::Transferring,
                error: None,
                resumed_from_byte: start_offset,
                saved_path: None,
                can_resume: true,
                remote_id: None,
            };
            transfers.upsert(job.clone());
            let guard = transfers.force_begin(&id);
            (id, job, Some(guard))
        }
    };
    on_transfers(transfers.list());

    // Hash the part we already have (resume only); everything else is hashed as it arrives.
    let hasher = if start_offset > 0 {
        transfers.update_progress(&job_id, start_offset, 0, TransferStatus::Hashing);
        on_transfers(transfers.list());
        hash_prefix_async(part_path.clone(), start_offset).await?
    } else {
        blake3::Hasher::new()
    };

    let started = Instant::now();
    let received = recv_file(
        &mut stream,
        &part_path,
        start_offset,
        total_bytes,
        hasher,
        |got| {
            let elapsed = started.elapsed().as_secs_f64().max(0.05);
            let speed = ((got - start_offset) as f64 / elapsed) as u64;
            transfers.update_progress(&job_id, got, speed, TransferStatus::Transferring);
            on_transfers(transfers.list());
        },
        || transfers.is_stopped(&job_id),
    )
    .await;
    let actual = match received {
        Ok(h) => h,
        Err(e) => {
            transfers.mark_failed(&job_id, e.to_string());
            on_transfers(transfers.list());
            return Err(e);
        }
    };

    transfers.update_progress(&job_id, total_bytes, 0, TransferStatus::Verifying);
    on_transfers(transfers.list());

    // The sender's digest follows the data.
    let expected_hash = match read_json_frame::<_, ResponseFrame>(&mut stream).await? {
        ResponseFrame::Ok { blake3_hex: Some(h), .. } => h,
        ResponseFrame::Error { message } => {
            transfers.mark_failed(&job_id, message.clone());
            on_transfers(transfers.list());
            return Err(WireLinkError::Protocol(message));
        }
        other => return Err(WireLinkError::Protocol(format!("Unexpected response: {other:?}"))),
    };
    if !actual.eq_ignore_ascii_case(&expected_hash) {
        // A mismatch after a resume means the source changed; start clean next time.
        let _ = fs::remove_file(&part_path);
        let err = WireLinkError::ChecksumMismatch {
            expected: expected_hash,
            actual,
        };
        transfers.mark_failed(&job_id, err.to_string());
        on_transfers(transfers.list());
        return Err(err);
    }

    let target = resolve_duplicate(&final_path, policy).unwrap_or_else(|| final_path.clone());
    fs::rename(&part_path, &target)?;
    let saved_name = target
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    transfers.mark_done_at(&job_id, actual, Some((saved_name, target.to_string_lossy().to_string())));
    on_transfers(transfers.list());

    Ok(transfers
        .list()
        .into_iter()
        .find(|j| j.id == job_id)
        .unwrap_or(initial))
}
