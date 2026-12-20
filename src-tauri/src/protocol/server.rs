use crate::config::AppConfig;
use crate::error::{Result, WireLinkError};
use crate::network::interface::is_peer_on_cable;
use crate::protocol::frames::{
    read_json_frame, write_json_frame, ControlAction, ControlTarget, RemoteEntry, RequestFrame,
    ResponseFrame, MAX_TEXT_BYTES,
};
use crate::security::path_guard::resolve_safe_path;
use crate::security::tls::DeviceIdentity;
use crate::network::discovery::PeerInfo;
use crate::transfer::approvals::{ApprovalEvent, Approvals, IncomingRequest, PROMPT_TIMEOUT};
use crate::transfer::hasher::{check_free_space, part_path_for, resolve_duplicate};
use crate::transfer::manager::{TransferDirection, TransferJob, TransferManager, TransferStatus};
use crate::transfer::pipeline::{hash_prefix_async, recv_file, send_file};
use std::collections::HashMap;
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

/// Everything the server needs from the rest of the app besides config and identity.
#[derive(Clone)]
pub struct ServerContext {
    pub transfers: TransferManager,
    pub on_transfers: Arc<dyn Fn(Vec<TransferJob>) + Send + Sync>,
    pub peers: Arc<Mutex<HashMap<String, PeerInfo>>>,
    pub approvals: Approvals,
    pub on_approval: Arc<dyn Fn(ApprovalEvent) + Send + Sync>,
    pub on_text: Arc<dyn Fn(ReceivedText) + Send + Sync>,
    /// Called with (sender name, file name) after each file was saved.
    pub on_received: Arc<dyn Fn(&str, &str) + Send + Sync>,
    /// The other PC asked to resume one of our send jobs (given by job id).
    pub on_resume: Arc<dyn Fn(String) + Send + Sync>,
}

/// A text message that arrived and was accepted.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ReceivedText {
    pub id: String,
    pub peer_name: String,
    pub text: String,
    pub received_epoch: u64,
}

pub async fn run_server(
    cfg: Arc<Mutex<AppConfig>>,
    identity: DeviceIdentity,
    ctx: ServerContext,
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
        let ctx = ctx.clone();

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

            // The client certificate was already checked against the paired list; its fingerprint
            // tells us which paired PC this is, so prompts can show a name instead of an address.
            let peer_fp = tls_stream
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|c| c.first())
                .map(|c| crate::security::tls::sha256_hex(c.as_ref()));
            let peer_name = peer_fp
                .as_deref()
                .and_then(|fp| {
                    ctx.peers.lock().ok().and_then(|m| {
                        m.values()
                            .find(|p| p.fingerprint_sha256.eq_ignore_ascii_case(fp))
                            .map(|p| p.device_name.clone())
                    })
                })
                .unwrap_or_else(|| peer_addr.ip().to_canonical().to_string());

            if let Err(e) = handle_connection(&mut tls_stream, peer_name, fp, cfg, ctx)
            .await
            {
                log::warn!("Connection error from {peer_addr}: {e}");
            }
        });
    }
}

async fn handle_connection<S>(
    stream: &mut S,
    peer_name: String,
    my_fingerprint: String,
    cfg: Arc<Mutex<AppConfig>>,
    ctx: ServerContext,
) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    // An authenticated peer must still send its request promptly; do not hold a slot open forever.
    let req: RequestFrame = tokio::time::timeout(REQUEST_TIMEOUT, read_json_frame(stream))
        .await
        .map_err(|_| WireLinkError::Protocol("Timed out waiting for the request".into()))??;
    let ServerContext {
        transfers,
        on_transfers,
        approvals,
        on_approval,
        on_text,
        on_received,
        on_resume,
        ..
    } = ctx;
    let (device_id, device_name, shared_dir, download_dir, auto_accept, policy) = {
        let c = cfg.lock().map_err(|_| WireLinkError::Protocol("Config lock poisoned".into()))?;
        (
            c.device_id.clone(),
            c.device_name.clone(),
            Path::new(&c.shared_dir).to_path_buf(),
            Path::new(&c.download_dir).to_path_buf(),
            c.auto_accept,
            c.duplicate_policy,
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
        RequestFrame::Control { transfer_id, target, action } => {
            // Sender: our own send job. Receiver: the incoming job we made for that sender's id.
            let job_id = match target {
                ControlTarget::Sender => transfer_id.clone(),
                ControlTarget::Receiver => format!("in-{transfer_id}"),
            };
            let allowed = transfers
                .get(&job_id)
                .map(|j| j.peer_name == peer_name && j.can_resume)
                .unwrap_or(false);
            let reply = if !allowed {
                ResponseFrame::Error { message: "That transfer is no longer here".into() }
            } else {
                match action {
                    ControlAction::Pause => {
                        transfers.pause(&job_id);
                    }
                    ControlAction::Cancel => transfers.cancel(&job_id),
                    ControlAction::Resume => (on_resume)(job_id.clone()),
                }
                on_transfers(transfers.list());
                ResponseFrame::Ok { message: "Done".into(), blake3_hex: None }
            };
            write_json_frame(stream, &reply).await?;
        }
        RequestFrame::PushFileInit {
            relative_path,
            total_bytes,
            batch,
            transfer_id,
        } => {
            let final_path = resolve_safe_path(&download_dir, &relative_path)?;

            // Ask the user once per send (a folder or multi-file send is one question).
            let (batch_key, label, file_count, batch_bytes) = match &batch {
                Some(b) => (b.id.clone(), b.label.clone(), b.file_count, b.total_bytes),
                None => (
                    Uuid::new_v4().to_string(),
                    final_path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "file".into()),
                    1,
                    total_bytes,
                ),
            };
            let request = IncomingRequest {
                request_id: Uuid::new_v4().to_string(),
                peer_name: peer_name.clone(),
                kind: "files".into(),
                label,
                file_count,
                total_bytes: batch_bytes,
            };
            let accepted = approvals
                .decide(&batch_key, request, auto_accept, |e| on_approval(e), PROMPT_TIMEOUT)
                .await;
            if !accepted {
                write_json_frame(stream, &ResponseFrame::Declined).await?;
                return Ok(());
            }

            if let Some(parent) = final_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let part_path = part_path_for(&final_path);

            // Policy "skip": leave an existing file alone (but never abandon a half-finished upload).
            if !part_path.exists() && resolve_duplicate(&final_path, policy).is_none() {
                write_json_frame(stream, &ResponseFrame::Skipped).await?;
                return Ok(());
            }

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
            let job_id = match &transfer_id {
                Some(t) => format!("in-{t}"),
                None => Uuid::new_v4().to_string(),
            };
            // A resumed transfer reuses its card; give the old connection a moment to wind down.
            for _ in 0..10 {
                if !transfers.is_running(&job_id) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
            transfers.begin_incoming(TransferJob {
                id: job_id.clone(),
                direction: TransferDirection::Receive,
                peer_name: peer_name.clone(),
                file_name,
                relative_path: relative_path.clone(),
                total_bytes,
                transferred_bytes: resume_offset,
                speed_bytes_per_sec: 0,
                blake3_hex: None,
                status: TransferStatus::Transferring,
                error: None,
                resumed_from_byte: resume_offset,
                saved_path: None,
                can_resume: transfer_id.is_some(),
                remote_id: transfer_id.clone(),
            });
            let _run = transfers.force_begin(&job_id);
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
                || transfers.is_stopped(&job_id),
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

            // Resolve name clashes now, at the end, so an interrupted upload still resumes under its own name.
            let target = resolve_duplicate(&final_path, policy).unwrap_or_else(|| final_path.clone());
            fs::rename(&part_path, &target)?;
            let saved_name = target
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            transfers.mark_done_at(
                &job_id,
                actual.clone(),
                Some((saved_name.clone(), target.to_string_lossy().to_string())),
            );
            on_received(&peer_name, &saved_name);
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
        RequestFrame::SendText { text } => {
            if text.len() > MAX_TEXT_BYTES {
                write_json_frame(
                    stream,
                    &ResponseFrame::Error { message: "That text is too large (limit 1 MB)".into() },
                )
                .await?;
                return Ok(());
            }
            let preview: String = text.chars().take(60).collect();
            let request = IncomingRequest {
                request_id: Uuid::new_v4().to_string(),
                peer_name: peer_name.clone(),
                kind: "text".into(),
                label: preview,
                file_count: 0,
                total_bytes: text.len() as u64,
            };
            // Text is its own one-off question (no batch).
            let accepted = approvals
                .decide(&Uuid::new_v4().to_string(), request, auto_accept, |e| on_approval(e), PROMPT_TIMEOUT)
                .await;
            if !accepted {
                write_json_frame(stream, &ResponseFrame::Declined).await?;
                return Ok(());
            }
            on_text(ReceivedText {
                id: Uuid::new_v4().to_string(),
                peer_name,
                text,
                received_epoch: std::time::SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            });
            write_json_frame(stream, &ResponseFrame::Ok { message: "Received".into(), blake3_hex: None }).await?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DuplicatePolicy;
    use crate::protocol::frames::BatchInfo;
    use std::time::Duration;
    use tokio::io::AsyncWriteExt;

    struct Rig {
        cfg: Arc<Mutex<AppConfig>>,
        ctx: ServerContext,
        dir: std::path::PathBuf,
        prompts: Arc<Mutex<Vec<IncomingRequest>>>,
        texts: Arc<Mutex<Vec<ReceivedText>>>,
    }

    fn rig(name: &str, auto_accept: bool, policy: DuplicatePolicy) -> Rig {
        let dir = std::env::temp_dir().join(format!("wirelink_srv_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("shared")).unwrap();
        fs::create_dir_all(dir.join("down")).unwrap();
        let cfg = AppConfig {
            device_id: "me".into(),
            device_name: "me".into(),
            shared_dir: dir.join("shared").to_string_lossy().to_string(),
            download_dir: dir.join("down").to_string_lossy().to_string(),
            listen_port: 0,
            elevated_mode: false,
            target_usb4_mtu: 1500,
            require_pairing_pin: false,
            trusted_peers: HashMap::new(),
            auto_accept,
            duplicate_policy: policy,
            history_enabled: false,
            start_with_windows: false,
            close_to_tray: true,
            notifications: true,
        };
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let seen = prompts.clone();
        let texts = Arc::new(Mutex::new(Vec::new()));
        let texts_seen = texts.clone();
        let ctx = ServerContext {
            transfers: TransferManager::new(),
            on_transfers: Arc::new(|_| {}),
            peers: Arc::new(Mutex::new(HashMap::new())),
            approvals: Approvals::new(),
            on_approval: Arc::new(move |e| {
                if let ApprovalEvent::Open(r) = e {
                    seen.lock().unwrap().push(r);
                }
            }),
            on_text: Arc::new(move |t| texts.lock().unwrap().push(t)),
            on_received: Arc::new(|_, _| {}),
            on_resume: Arc::new(|_| {}),
        };
        Rig { cfg: Arc::new(Mutex::new(cfg)), ctx, dir, prompts, texts: texts_seen }
    }

    fn batch(id: &str, count: u32) -> Option<BatchInfo> {
        Some(BatchInfo { id: id.into(), label: "stuff".into(), file_count: count, total_bytes: 100 })
    }

    /// Run one connection through `handle_connection` and hand back the client end.
    fn connect(r: &Rig) -> (tokio::io::DuplexStream, tokio::task::JoinHandle<Result<()>>) {
        let (client, mut server) = tokio::io::duplex(256 * 1024);
        let (cfg, ctx) = (r.cfg.clone(), r.ctx.clone());
        let h = tokio::spawn(async move {
            handle_connection(&mut server, "laptop".into(), "fp".into(), cfg, ctx).await
        });
        (client, h)
    }

    async fn push(c: &mut tokio::io::DuplexStream, path: &str, data: &[u8], b: Option<BatchInfo>) -> ResponseFrame {
        write_json_frame(c, &RequestFrame::PushFileInit { relative_path: path.into(), total_bytes: data.len() as u64, batch: b, transfer_id: None })
            .await
            .unwrap();
        match read_json_frame::<_, ResponseFrame>(c).await.unwrap() {
            ResponseFrame::PushReady { .. } => {
                c.write_all(data).await.unwrap();
                let hex = blake3::hash(data).to_hex().to_string();
                write_json_frame(c, &RequestFrame::PushDone { blake3_hex: hex }).await.unwrap();
                read_json_frame::<_, ResponseFrame>(c).await.unwrap()
            }
            other => other,
        }
    }

    #[tokio::test]
    async fn receiver_can_pause_a_sender_and_the_resume_reuses_the_same_card() {
        use crate::protocol::frames::{ControlAction, ControlTarget};
        let r = rig("control", true, DuplicatePolicy::Rename);
        let data: Vec<u8> = (0..3 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
        let init = || RequestFrame::PushFileInit {
            relative_path: "big.bin".into(),
            total_bytes: data.len() as u64,
            batch: None,
            transfer_id: Some("t1".into()),
        };

        let (mut c, h) = connect(&r);
        write_json_frame(&mut c, &init()).await.unwrap();
        assert!(matches!(read_json_frame::<_, ResponseFrame>(&mut c).await.unwrap(), ResponseFrame::PushReady { .. }));
        c.write_all(&data[..512 * 1024]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;

        // The sending PC is not the one pausing: a Control message arrives on a second connection.
        let (mut ctl, hc) = connect(&r);
        write_json_frame(
            &mut ctl,
            &RequestFrame::Control { transfer_id: "t1".into(), target: ControlTarget::Receiver, action: ControlAction::Pause },
        )
        .await
        .unwrap();
        assert!(matches!(read_json_frame::<_, ResponseFrame>(&mut ctl).await.unwrap(), ResponseFrame::Ok { .. }));
        hc.await.unwrap().unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(5), h).await.expect("receiver stops reading");
        let job = r.ctx.transfers.get("in-t1").unwrap();
        assert_eq!(job.status, TransferStatus::Paused);

        // Resume: same transfer id, so the same card carries on and the file completes intact.
        let (mut c2, h2) = connect(&r);
        write_json_frame(&mut c2, &init()).await.unwrap();
        let offset = match read_json_frame::<_, ResponseFrame>(&mut c2).await.unwrap() {
            ResponseFrame::PushReady { resume_offset } => resume_offset as usize,
            other => panic!("{other:?}"),
        };
        c2.write_all(&data[offset..]).await.unwrap();
        let hex = blake3::hash(&data).to_hex().to_string();
        write_json_frame(&mut c2, &RequestFrame::PushDone { blake3_hex: hex }).await.unwrap();
        assert!(matches!(read_json_frame::<_, ResponseFrame>(&mut c2).await.unwrap(), ResponseFrame::Ok { .. }));
        h2.await.unwrap().unwrap();
        assert_eq!(r.ctx.transfers.list().len(), 1, "no second card");
        assert_eq!(r.ctx.transfers.get("in-t1").unwrap().status, TransferStatus::Completed);
        assert_eq!(fs::read(r.dir.join("down/big.bin")).unwrap(), data);
    }

    #[tokio::test]
    async fn control_for_an_unknown_transfer_is_refused() {
        use crate::protocol::frames::{ControlAction, ControlTarget};
        let r = rig("control_unknown", true, DuplicatePolicy::Rename);
        let (mut c, h) = connect(&r);
        write_json_frame(
            &mut c,
            &RequestFrame::Control { transfer_id: "nope".into(), target: ControlTarget::Sender, action: ControlAction::Cancel },
        )
        .await
        .unwrap();
        assert!(matches!(read_json_frame::<_, ResponseFrame>(&mut c).await.unwrap(), ResponseFrame::Error { .. }));
        h.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn auto_accept_saves_the_file_without_prompting() {
        let r = rig("auto", true, DuplicatePolicy::Rename);
        let (mut c, h) = connect(&r);
        let reply = push(&mut c, "sub/a.txt", b"hello", batch("b", 1)).await;
        assert!(matches!(reply, ResponseFrame::Ok { .. }), "{reply:?}");
        h.await.unwrap().unwrap();
        assert_eq!(fs::read(r.dir.join("down/sub/a.txt")).unwrap(), b"hello");
        assert!(r.prompts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn prompt_decline_stops_the_transfer_and_writes_nothing() {
        let r = rig("decline", false, DuplicatePolicy::Rename);
        let (mut c, h) = connect(&r);
        let approvals = r.ctx.approvals.clone();
        let prompts = r.prompts.clone();
        tokio::spawn(async move {
            loop {
                if let Some(p) = prompts.lock().unwrap().first().cloned() {
                    assert_eq!(p.peer_name, "laptop");
                    assert_eq!(p.file_count, 3);
                    approvals.respond(&p.request_id, false);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        let reply = push(&mut c, "a.txt", b"x", batch("b2", 3)).await;
        assert!(matches!(reply, ResponseFrame::Declined), "{reply:?}");
        h.await.unwrap().unwrap();
        assert!(!r.dir.join("down/a.txt").exists());
        assert!(!r.dir.join("down/a.txt.wirelink.part").exists());
    }

    #[tokio::test]
    async fn one_accept_covers_every_file_of_the_batch() {
        let r = rig("batch", false, DuplicatePolicy::Rename);
        let approvals = r.ctx.approvals.clone();
        let prompts = r.prompts.clone();
        tokio::spawn(async move {
            loop {
                if let Some(p) = prompts.lock().unwrap().first().cloned() {
                    approvals.respond(&p.request_id, true);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        for (i, name) in ["one.txt", "two.txt", "three.txt"].iter().enumerate() {
            let (mut c, h) = connect(&r);
            let reply = push(&mut c, name, b"data", batch("same", 3)).await;
            assert!(matches!(reply, ResponseFrame::Ok { .. }), "file {i}: {reply:?}");
            h.await.unwrap().unwrap();
        }
        assert_eq!(r.prompts.lock().unwrap().len(), 1, "asked exactly once");
    }

    #[tokio::test]
    async fn duplicate_policies_rename_replace_skip() {
        // Rename keeps both.
        let r = rig("dup_rename", true, DuplicatePolicy::Rename);
        fs::write(r.dir.join("down/f.txt"), b"old").unwrap();
        let (mut c, h) = connect(&r);
        assert!(matches!(push(&mut c, "f.txt", b"new", batch("d", 1)).await, ResponseFrame::Ok { .. }));
        h.await.unwrap().unwrap();
        assert_eq!(fs::read(r.dir.join("down/f.txt")).unwrap(), b"old");
        assert_eq!(fs::read(r.dir.join("down/f (1).txt")).unwrap(), b"new");

        // Replace overwrites.
        let r = rig("dup_replace", true, DuplicatePolicy::Replace);
        fs::write(r.dir.join("down/f.txt"), b"old").unwrap();
        let (mut c, h) = connect(&r);
        assert!(matches!(push(&mut c, "f.txt", b"new", batch("d", 1)).await, ResponseFrame::Ok { .. }));
        h.await.unwrap().unwrap();
        assert_eq!(fs::read(r.dir.join("down/f.txt")).unwrap(), b"new");

        // Skip leaves the existing file alone and tells the sender.
        let r = rig("dup_skip", true, DuplicatePolicy::Skip);
        fs::write(r.dir.join("down/f.txt"), b"old").unwrap();
        let (mut c, h) = connect(&r);
        assert!(matches!(push(&mut c, "f.txt", b"new", batch("d", 1)).await, ResponseFrame::Skipped));
        h.await.unwrap().unwrap();
        assert_eq!(fs::read(r.dir.join("down/f.txt")).unwrap(), b"old");
    }

    #[tokio::test]
    async fn text_messages_are_delivered_or_declined() {
        let r = rig("text_ok", true, DuplicatePolicy::Rename);
        let (mut c, h) = connect(&r);
        write_json_frame(&mut c, &RequestFrame::SendText { text: "hello clipboard".into() }).await.unwrap();
        assert!(matches!(read_json_frame::<_, ResponseFrame>(&mut c).await.unwrap(), ResponseFrame::Ok { .. }));
        h.await.unwrap().unwrap();
        let got = r.texts.lock().unwrap().clone();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].text, "hello clipboard");
        assert_eq!(got[0].peer_name, "laptop");

        let r = rig("text_no", false, DuplicatePolicy::Rename);
        let (mut c, h) = connect(&r);
        let (approvals, prompts) = (r.ctx.approvals.clone(), r.prompts.clone());
        tokio::spawn(async move {
            loop {
                if let Some(p) = prompts.lock().unwrap().first().cloned() {
                    assert_eq!(p.kind, "text");
                    approvals.respond(&p.request_id, false);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        write_json_frame(&mut c, &RequestFrame::SendText { text: "secret".into() }).await.unwrap();
        assert!(matches!(read_json_frame::<_, ResponseFrame>(&mut c).await.unwrap(), ResponseFrame::Declined));
        h.await.unwrap().unwrap();
        assert!(r.texts.lock().unwrap().is_empty(), "declined text must not be delivered");

        let r = rig("text_big", true, DuplicatePolicy::Rename);
        let (mut c, h) = connect(&r);
        write_json_frame(&mut c, &RequestFrame::SendText { text: "x".repeat(MAX_TEXT_BYTES + 1) }).await.unwrap();
        assert!(matches!(read_json_frame::<_, ResponseFrame>(&mut c).await.unwrap(), ResponseFrame::Error { .. }));
        h.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_corrupt_upload_is_rejected_and_the_partial_file_removed() {
        let r = rig("corrupt", true, DuplicatePolicy::Rename);
        let (mut c, h) = connect(&r);
        write_json_frame(&mut c, &RequestFrame::PushFileInit { relative_path: "bad.bin".into(), total_bytes: 4, batch: batch("c", 1), transfer_id: None })
            .await
            .unwrap();
        assert!(matches!(read_json_frame::<_, ResponseFrame>(&mut c).await.unwrap(), ResponseFrame::PushReady { .. }));
        c.write_all(b"abcd").await.unwrap();
        write_json_frame(&mut c, &RequestFrame::PushDone { blake3_hex: "00".repeat(32) }).await.unwrap();
        assert!(matches!(read_json_frame::<_, ResponseFrame>(&mut c).await.unwrap(), ResponseFrame::Error { .. }));
        assert!(h.await.unwrap().is_err());
        assert!(!r.dir.join("down/bad.bin").exists());
        assert!(!r.dir.join("down/bad.bin.wirelink.part").exists());
    }
}
