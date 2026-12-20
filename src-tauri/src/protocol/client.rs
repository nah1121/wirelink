use crate::error::{Result, WireLinkError};
use crate::network::discovery::PeerInfo;
use crate::network::interface::peer_socket_addr;
use crate::protocol::frames::{read_json_frame, write_json_frame, RemoteEntry, RequestFrame, ResponseFrame};
use crate::security::path_guard::{resolve_safe_path, sanitize_component};
use crate::security::tls::DeviceIdentity;
use crate::transfer::hasher::{blake3_file_hex_async, check_free_space, part_path_for, CHUNK_SIZE};
use crate::transfer::manager::{TransferDirection, TransferJob, TransferManager, TransferStatus};
use rustls::pki_types::ServerName;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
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

pub async fn push_file(
    peer: PeerInfo,
    local_path: &Path,
    remote_subdir: &str,
    transfers: TransferManager,
    on_transfers: Arc<dyn Fn(Vec<TransferJob>) + Send + Sync>,
) -> Result<TransferJob> {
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
    let total_bytes = fs::metadata(local_path)?.len();

    let job_id = Uuid::new_v4().to_string();
    let initial = TransferJob {
        id: job_id.clone(),
        direction: TransferDirection::Send,
        peer_name: peer.device_name.clone(),
        file_name: safe_name,
        relative_path: relative_path.clone(),
        total_bytes,
        transferred_bytes: 0,
        speed_bytes_per_sec: 0,
        blake3_hex: None,
        status: TransferStatus::Hashing,
        error: None,
        resumed_from_byte: 0,
    };
    transfers.upsert(initial.clone());
    on_transfers(transfers.list());

    let blake3_hex = blake3_file_hex_async(local_path.to_path_buf()).await?;
    let mut stream = connect_pinned(&peer).await?;
    write_json_frame(
        &mut stream,
        &RequestFrame::PushFileInit {
            relative_path,
            total_bytes,
            blake3_hex: blake3_hex.clone(),
        },
    )
    .await?;

    let resume_offset = match read_json_frame::<_, ResponseFrame>(&mut stream).await? {
        ResponseFrame::PushReady { resume_offset } => resume_offset,
        ResponseFrame::Error { message } => {
            transfers.mark_failed(&job_id, message.clone());
            on_transfers(transfers.list());
            return Err(WireLinkError::Protocol(message));
        }
        other => return Err(WireLinkError::Protocol(format!("Unexpected response: {other:?}"))),
    };

    let mut file = File::open(local_path)?;
    file.seek(SeekFrom::Start(resume_offset))?;
    let mut sent = resume_offset;
    let mut buf = vec![0u8; CHUNK_SIZE];
    let started = Instant::now();

    loop {
        if transfers.is_cancelled(&job_id) {
            return Err(WireLinkError::Cancelled);
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        stream.write_all(&buf[..n]).await?;
        sent += n as u64;
        let elapsed = started.elapsed().as_secs_f64().max(0.05);
        let speed = ((sent - resume_offset) as f64 / elapsed) as u64;
        transfers.update_progress(&job_id, sent, speed, TransferStatus::Transferring);
        on_transfers(transfers.list());
    }
    stream.flush().await?;

    transfers.update_progress(&job_id, total_bytes, 0, TransferStatus::Verifying);
    on_transfers(transfers.list());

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

pub async fn pull_file(
    peer: PeerInfo,
    remote_relative_path: &str,
    download_dir: &Path,
    transfers: TransferManager,
    on_transfers: Arc<dyn Fn(Vec<TransferJob>) + Send + Sync>,
) -> Result<TransferJob> {
    let final_path = resolve_safe_path(download_dir, remote_relative_path)?;
    if let Some(parent) = final_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let part_path = part_path_for(&final_path);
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

    let (file_name, total_bytes, expected_hash, start_offset) =
        match read_json_frame::<_, ResponseFrame>(&mut stream).await? {
            ResponseFrame::PullReady {
                file_name,
                total_bytes,
                blake3_hex,
                start_offset,
            } => (file_name, total_bytes, blake3_hex, start_offset),
            ResponseFrame::Error { message } => return Err(WireLinkError::Protocol(message)),
            other => return Err(WireLinkError::Protocol(format!("Unexpected response: {other:?}"))),
        };

    check_free_space(download_dir, total_bytes.saturating_sub(start_offset))?;

    let job_id = Uuid::new_v4().to_string();
    let initial = TransferJob {
        id: job_id.clone(),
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
    };
    transfers.upsert(initial.clone());
    on_transfers(transfers.list());

    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .open(&part_path)?;
    file.seek(SeekFrom::Start(start_offset))?;

    let mut received = start_offset;
    let mut buf = vec![0u8; CHUNK_SIZE];
    let started = Instant::now();

    while received < total_bytes {
        if transfers.is_cancelled(&job_id) {
            return Err(WireLinkError::Cancelled);
        }
        let remaining = (total_bytes - received) as usize;
        let to_read = remaining.min(CHUNK_SIZE);
        let n = stream.read(&mut buf[..to_read]).await?;
        if n == 0 {
            transfers.mark_failed(&job_id, "Download interrupted (resumable)".into());
            on_transfers(transfers.list());
            return Err(WireLinkError::Protocol("Unexpected EOF during download".into()));
        }
        file.write_all(&buf[..n])?;
        received += n as u64;
        let elapsed = started.elapsed().as_secs_f64().max(0.05);
        let speed = ((received - start_offset) as f64 / elapsed) as u64;
        transfers.update_progress(&job_id, received, speed, TransferStatus::Transferring);
        on_transfers(transfers.list());
    }
    file.flush()?;
    drop(file);

    transfers.update_progress(&job_id, total_bytes, 0, TransferStatus::Verifying);
    on_transfers(transfers.list());

    let actual = blake3_file_hex_async(part_path.clone()).await?;
    if !actual.eq_ignore_ascii_case(&expected_hash) {
        let err = WireLinkError::ChecksumMismatch {
            expected: expected_hash,
            actual,
        };
        transfers.mark_failed(&job_id, err.to_string());
        on_transfers(transfers.list());
        return Err(err);
    }

    fs::rename(&part_path, &final_path)?;
    transfers.mark_done(&job_id, actual);
    on_transfers(transfers.list());

    Ok(transfers
        .list()
        .into_iter()
        .find(|j| j.id == job_id)
        .unwrap_or(initial))
}
