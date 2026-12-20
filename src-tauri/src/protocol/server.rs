use crate::config::AppConfig;
use crate::error::{Result, WireLinkError};
use crate::network::interface::is_peer_on_cable;
use crate::protocol::frames::{read_json_frame, write_json_frame, RemoteEntry, RequestFrame, ResponseFrame};
use crate::security::path_guard::resolve_safe_path;
use crate::security::tls::DeviceIdentity;
use crate::transfer::hasher::{check_free_space, part_path_for};
use crate::transfer::manager::{TransferDirection, TransferJob, TransferManager, TransferStatus};
use crate::transfer::pipeline::{hash_prefix_async, recv_file, send_file};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Instant, UNIX_EPOCH};
use tokio::net::TcpListener;

/// Listen on IPv6 and IPv4 at once (dual-stack) so both zero-config `fe80::` links and
/// IPv4 links reach the same server. Falls back to IPv4 only if IPv6 is unavailable.
fn bind_dual_stack(port: u16) -> std::io::Result<std::net::TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    use std::net::{Ipv6Addr, SocketAddrV6};
    let try_v6 = || -> std::io::Result<std::net::TcpListener> {
        let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
        socket.set_only_v6(false)?;
        socket.bind(&SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, port, 0, 0).into())?;
        socket.listen(1024)?;
        socket.set_nonblocking(true)?;
        Ok(socket.into())
    };
    match try_v6() {
        Ok(l) => Ok(l),
        Err(_) => {
            let l = std::net::TcpListener::bind(("0.0.0.0", port))?;
            l.set_nonblocking(true)?;
            Ok(l)
        }
    }
}
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

const MAX_CONNECTIONS: usize = 32;
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

pub async fn run_server(
    cfg: Arc<Mutex<AppConfig>>,
    identity: DeviceIdentity,
    transfers: TransferManager,
    on_transfers: Arc<dyn Fn(Vec<TransferJob>) + Send + Sync>,
) -> Result<()> {
    let port = cfg.lock().map(|c| c.listen_port).unwrap_or(54321);
    // Mutual TLS: only peers whose certificate fingerprint was paired on THIS PC may connect.
    let cfg_trust = cfg.clone();
    let is_trusted: crate::security::tls::TrustFn = Arc::new(move |fp: &str| {
        cfg_trust
            .lock()
            .map(|c| c.trusted_peers.values().any(|v| v.eq_ignore_ascii_case(fp)))
            .unwrap_or(false)
    });
    let server_cfg = identity.build_server_config(is_trusted)?;
    let acceptor = TlsAcceptor::from(server_cfg);

    let listener = TcpListener::from_std(bind_dual_stack(port)?)?;
    // Cap simultaneous connections so a misbehaving host cannot exhaust tasks and memory.
    let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
    log::info!("WireLink TLS 1.3 server listening on port {port} (cable-only IP gate active)");

    loop {
        let (stream, peer_addr) = match listener.accept().await {
            Ok(v) => v,
            Err(e) => {
                log::warn!("Accept failed: {e}");
                continue;
            }
        };

        // Strict cable-only enforcement: immediately drop connections arriving over Wi-Fi/WAN/VPN.
        if !is_peer_on_cable(peer_addr) {
            log::warn!(
                "Rejected non-cable connection attempt from {} (strict cable-only policy)",
                peer_addr
            );
            continue;
        }

        let Ok(permit) = slots.clone().try_acquire_owned() else {
            log::warn!("Too many open connections; dropping {peer_addr}");
            continue;
        };
        let _ = stream.set_nodelay(true);
        crate::protocol::tune_socket(&stream);
        let acceptor = acceptor.clone();
        let cfg = cfg.clone();
        let fp = identity.fingerprint_sha256.clone();
        let transfers = transfers.clone();
        let on_transfers = on_transfers.clone();

        tokio::spawn(async move {
            let _permit = permit; // released when this connection ends
            let mut tls_stream = match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => {
                    log::warn!("TLS handshake failed from {peer_addr}: {e}");
                    return;
                }
                Err(_) => {
                    log::warn!("TLS handshake from {peer_addr} timed out");
                    return;
                }
            };

            if let Err(e) = handle_connection(
                &mut tls_stream,
                peer_addr.ip().to_canonical().to_string(),
                fp,
                cfg,
                transfers,
                on_transfers,
            )
            .await
            {
                log::warn!("Connection error from {peer_addr}: {e}");
            }
        });
    }
}

async fn handle_connection<S>(
    stream: &mut S,
    peer_ip: String,
    my_fingerprint: String,
    cfg: Arc<Mutex<AppConfig>>,
    transfers: TransferManager,
    on_transfers: Arc<dyn Fn(Vec<TransferJob>) + Send + Sync>,
) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    // An authenticated peer must still send its request promptly; do not hold a slot open forever.
    let req: RequestFrame = tokio::time::timeout(REQUEST_TIMEOUT, read_json_frame(stream))
        .await
        .map_err(|_| WireLinkError::Protocol("Timed out waiting for the request".into()))??;
    let (device_id, device_name, shared_dir, download_dir) = {
        let c = cfg.lock().map_err(|_| WireLinkError::Protocol("Config lock poisoned".into()))?;
        (
            c.device_id.clone(),
            c.device_name.clone(),
            Path::new(&c.shared_dir).to_path_buf(),
            Path::new(&c.download_dir).to_path_buf(),
        )
    };

    match req {
        RequestFrame::Ping => {
            write_json_frame(
                stream,
                &ResponseFrame::Pong {
                    device_id,
                    device_name,
                    os: std::env::consts::OS.to_string(),
                    fingerprint_sha256: my_fingerprint,
                },
            )
            .await?;
        }
        RequestFrame::BrowseDir { relative_path } => {
            match list_dir_safe(&shared_dir, &relative_path) {
                Ok(entries) => {
                    write_json_frame(stream, &ResponseFrame::DirListing { entries }).await?;
                }
                Err(e) => {
                    write_json_frame(stream, &ResponseFrame::Error { message: e.to_string() }).await?;
                }
            }
        }
        RequestFrame::Mkdir { relative_path } => {
            match resolve_safe_path(&shared_dir, &relative_path) {
                Ok(target) => {
                    fs::create_dir_all(&target)?;
                    write_json_frame(
                        stream,
                        &ResponseFrame::Ok {
                            message: "Directory created".into(),
                            blake3_hex: None,
                        },
                    )
                    .await?;
                }
                Err(e) => {
                    write_json_frame(stream, &ResponseFrame::Error { message: e.to_string() }).await?;
                }
            }
        }
        RequestFrame::PushFileInit {
            relative_path,
            total_bytes,
        } => {
            let final_path = resolve_safe_path(&download_dir, &relative_path)?;
            if let Some(parent) = final_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let part_path = part_path_for(&final_path);

            let resume_offset = if part_path.exists() {
                let len = fs::metadata(&part_path)?.len();
                if len <= total_bytes { len } else { 0 }
            } else {
                0
            };

            let remaining_needed = total_bytes.saturating_sub(resume_offset);
            if let Err(e) = check_free_space(&download_dir, remaining_needed) {
                write_json_frame(stream, &ResponseFrame::Error { message: e.to_string() }).await?;
                return Err(e);
            }

            let file_name = final_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_string();
            let job_id = Uuid::new_v4().to_string();
            transfers.upsert(TransferJob {
                id: job_id.clone(),
                direction: TransferDirection::Receive,
                peer_name: peer_ip,
                file_name,
                relative_path: relative_path.clone(),
                total_bytes,
                transferred_bytes: resume_offset,
                speed_bytes_per_sec: 0,
                blake3_hex: None,
                status: TransferStatus::Transferring,
                error: None,
                resumed_from_byte: resume_offset,
            });
            on_transfers(transfers.list());

            write_json_frame(stream, &ResponseFrame::PushReady { resume_offset }).await?;

            // Hash only the part already on disk (resume); the rest is hashed as it arrives.
            let hasher = hash_prefix_async(part_path.clone(), resume_offset).await?;
            let started = Instant::now();
            let received = recv_file(
                stream,
                &part_path,
                resume_offset,
                total_bytes,
                hasher,
                |got| {
                    let elapsed = started.elapsed().as_secs_f64().max(0.05);
                    let speed = ((got - resume_offset) as f64 / elapsed) as u64;
                    transfers.update_progress(&job_id, got, speed, TransferStatus::Transferring);
                    on_transfers(transfers.list());
                },
                || transfers.is_cancelled(&job_id),
            )
            .await;
            let actual = match received {
                Ok(h) => h,
                Err(e) => {
                    transfers.mark_failed(&job_id, format!("{e} (resumable via .wirelink.part)"));
                    on_transfers(transfers.list());
                    return Err(e);
                }
            };

            transfers.update_progress(&job_id, total_bytes, 0, TransferStatus::Verifying);
            on_transfers(transfers.list());

            // The sender's digest follows the data.
            let blake3_hex = match tokio::time::timeout(REQUEST_TIMEOUT, read_json_frame::<_, RequestFrame>(stream))
                .await
                .map_err(|_| WireLinkError::Protocol("Timed out waiting for the file digest".into()))??
            {
                RequestFrame::PushDone { blake3_hex } => blake3_hex,
                _ => return Err(WireLinkError::Protocol("Expected the file digest after the data".into())),
            };
            if !actual.eq_ignore_ascii_case(&blake3_hex) {
                // Drop the partial file so a retry starts clean instead of resuming corrupt data.
                let _ = fs::remove_file(&part_path);
                let err = WireLinkError::ChecksumMismatch {
                    expected: blake3_hex,
                    actual,
                };
                transfers.mark_failed(&job_id, err.to_string());
                on_transfers(transfers.list());
                write_json_frame(stream, &ResponseFrame::Error { message: err.to_string() }).await?;
                return Err(err);
            }

            fs::rename(&part_path, &final_path)?;
            transfers.mark_done(&job_id, actual.clone());
            on_transfers(transfers.list());

            write_json_frame(
                stream,
                &ResponseFrame::Ok {
                    message: "Verified and saved".into(),
                    blake3_hex: Some(actual),
                },
            )
            .await?;
        }
        RequestFrame::PushDone { .. } => {
            write_json_frame(
                stream,
                &ResponseFrame::Error {
                    message: "Unexpected digest without an upload".into(),
                },
            )
            .await?;
        }
        RequestFrame::PullFile {
            relative_path,
            offset,
        } => {
            let src_path = resolve_safe_path(&shared_dir, &relative_path)?;
            if !src_path.is_file() {
                write_json_frame(
                    stream,
                    &ResponseFrame::Error {
                        message: "Requested path is not a file".into(),
                    },
                )
                .await?;
                return Ok(());
            }

            let meta = fs::metadata(&src_path)?;
            let total_bytes = meta.len();
            let start_offset = offset.min(total_bytes);
            let file_name = src_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_string();

            write_json_frame(
                stream,
                &ResponseFrame::PullReady {
                    file_name,
                    total_bytes,
                    start_offset,
                },
            )
            .await?;

            // Stream immediately; the digest of the whole file follows the data.
            let hasher = hash_prefix_async(src_path.clone(), start_offset).await?;
            let blake3_hex =
                send_file(stream, &src_path, start_offset, total_bytes, hasher, |_| {}, || false).await?;
            write_json_frame(
                stream,
                &ResponseFrame::Ok {
                    message: "Sent".into(),
                    blake3_hex: Some(blake3_hex),
                },
            )
            .await?;
        }
    }

    Ok(())
}

fn list_dir_safe(root: &Path, relative_path: &str) -> Result<Vec<RemoteEntry>> {
    let dir = resolve_safe_path(root, relative_path)?;
    if !dir.is_dir() {
        return Err(WireLinkError::Protocol("Not a directory".into()));
    }

    let mut entries = Vec::new();
    for item in fs::read_dir(&dir)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().to_string();
        if name.ends_with(".wirelink.part") {
            continue;
        }
        let meta = item.metadata()?;
        let rel = if relative_path.is_empty() {
            name.clone()
        } else {
            format!("{}/{}", relative_path.trim_end_matches('/'), name)
        };
        let modified_epoch = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);

        entries.push(RemoteEntry {
            name,
            relative_path: rel,
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified_epoch,
        });
    }

    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(entries)
}
