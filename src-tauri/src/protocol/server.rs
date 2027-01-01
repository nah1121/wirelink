//! Incoming connections from the cable.

use crate::config::{clean_name, lock};
use crate::error::{Result, WireLinkError};
use crate::protocol::frames::*;
use crate::protocol::pairing;
use crate::security::path_guard::{resolve_existing, resolve_safe_path, sanitize_component};
use crate::security::tls::{sha256_hex, PAIRING_ALPN};
use crate::transfer::approvals::{Answer, IncomingRequest, PROMPT_TIMEOUT};
use crate::transfer::engine::{store_received, store_small, AppEvent, Engine, ReceivedText};
use crate::transfer::files::*;
use crate::transfer::lanes::{self, Job, Offer, Span, LANES_FROM};
use crate::transfer::pipeline::{guarded, hash_prefix_async, recv_file, recv_small, send_file};
use crate::transfer::store::*;
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::net::TcpListener;
use tokio_rustls::LazyConfigAcceptor;
use uuid::Uuid;

const MAX_HANDSHAKES: usize = 128;
/// Anybody can start a handshake, so one address never gets all of them.
const MAX_HANDSHAKES_PER_ADDRESS: usize = 32;
const MAX_SESSIONS: usize = 192;
/// Room for three batches with their files and extra connections, browsing, control messages and
/// reachability checks.
const MAX_PER_ADDRESS: usize = 96;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a connection may sit between two requests.
const SESSION_IDLE: Duration = Duration::from_secs(60);

/// Listen on IPv6 and IPv4 at once so zero-config `fe80::` links and IPv4 links reach the same
/// server. Falls back to IPv4 only if IPv6 is unavailable.
fn bind_dual_stack(port: u16) -> std::io::Result<std::net::TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    use std::net::{Ipv6Addr, SocketAddrV6};
    let v6 = || -> std::io::Result<std::net::TcpListener> {
        let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
        socket.set_only_v6(false)?;
        #[cfg(unix)]
        socket.set_reuse_address(true)?;
        socket.bind(&SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, port, 0, 0).into())?;
        socket.listen(128)?;
        Ok(socket.into())
    };
    let l = match v6() {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => return Err(e),
        Err(_) => std::net::TcpListener::bind(("0.0.0.0", port))?,
    };
    l.set_nonblocking(true)?;
    Ok(l)
}

/// Counts open connections per address and frees the place when dropped.
#[derive(Clone, Default)]
struct PerAddress(Arc<Mutex<HashMap<IpAddr, usize>>>);

struct Place(PerAddress, IpAddr);

impl PerAddress {
    fn take(&self, ip: IpAddr, most: usize) -> Option<Place> {
        let mut g = lock(&self.0);
        let n = g.entry(ip).or_default();
        if *n >= most {
            return None;
        }
        *n += 1;
        Some(Place(self.clone(), ip))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut g = lock(&self.0 .0);
        if let Some(n) = g.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                g.remove(&self.1);
            }
        }
    }
}

pub async fn run_server(e: Arc<Engine>) {
    loop {
        let port = lock(&e.cfg).listen_port;
        let listener = bind_dual_stack(port).and_then(TcpListener::from_std);
        match listener {
            Ok(l) => {
                *lock(&e.listener_error) = None;
                serve(e.clone(), l).await;
            }
            Err(err) => {
                log::error!("Cannot listen on port {port}: {err}");
                *lock(&e.listener_error) = Some(format!(
                    "Another program is using port {port}, so this computer cannot receive files. Close other copies of WireLink, or restart the computer."
                ));
            }
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

pub async fn serve(e: Arc<Engine>, listener: TcpListener) {
    let trust = e.clone();
    let normal = e.identity.build_server_config(Arc::new(move |fp| lock(&trust.cfg).device_id_for(fp).is_some()));
    let (Ok(normal), Ok(pair)) = (normal, e.identity.build_pairing_server_config()) else {
        log::error!("This computer's identity is damaged; not listening");
        return;
    };
    let handshakes = Arc::new(tokio::sync::Semaphore::new(MAX_HANDSHAKES));
    let sessions = Arc::new(tokio::sync::Semaphore::new(MAX_SESSIONS));
    let (places, shakes) = (PerAddress::default(), PerAddress::default());
    let mut errors = 0;
    loop {
        let (tcp, addr) = match listener.accept().await {
            Ok(v) => v,
            Err(err) => {
                log::warn!("Accept failed: {err}");
                errors += 1;
                if errors > 50 {
                    return; // the caller opens a fresh listener
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        errors = 0;
        // Cable only: drop everything that arrives over Wi-Fi, a VPN or a router.
        if !tcp.local_addr().map(|l| (e.gate)(l, addr)).unwrap_or(false) {
            log::warn!("Rejected a connection that did not come over the cable: {addr}");
            continue;
        }
        let shared = tcp.local_addr().is_ok_and(|l| crate::network::interface::is_connection_shared(l, addr));
        let ip = addr.ip().to_canonical();
        let Some(place) = places.take(ip, MAX_PER_ADDRESS) else { continue };
        let Some(shake_place) = shakes.take(ip, MAX_HANDSHAKES_PER_ADDRESS) else { continue };
        let Ok(shaking) = handshakes.clone().try_acquire_owned() else { continue };
        let tcp = crate::protocol::wire(tcp, Default::default());
        let (e, normal, pair, sessions) = (e.clone(), normal.clone(), pair.clone(), sessions.clone());
        tokio::spawn(async move {
            let _place = place;
            let shake = async {
                let start = LazyConfigAcceptor::new(rustls::server::Acceptor::default(), tcp).await?;
                let pairing = start.client_hello().alpn().is_some_and(|mut a| a.any(|p| p == PAIRING_ALPN));
                let tls = start.into_stream(if pairing { pair } else { normal }).await?;
                std::io::Result::Ok((tls, pairing))
            };
            let (mut tls, pairing) = match tokio::time::timeout(HANDSHAKE_TIMEOUT, shake).await {
                Ok(Ok(v)) => v,
                // A look whether this computer can be reached, which every paired one takes often.
                Ok(Err(err)) if err.kind() == std::io::ErrorKind::UnexpectedEof => return,
                Ok(Err(err)) => return log::info!("Handshake with {addr} failed: {err}"),
                Err(_) => return,
            };
            drop((shaking, shake_place));
            let certs = tls.get_ref().1.peer_certificates();
            let Some(fp) = certs.and_then(|c| c.first()).map(|c| sha256_hex(c)) else { return };
            if pairing {
                if lock(&e.cfg).hidden() {
                    return log::info!("Pairing with {addr} refused: this computer is hidden");
                }
                if let Err(err) = pairing::incoming(&e, &mut tls, fp).await {
                    log::info!("Pairing with {addr} ended: {err}");
                }
                return;
            }
            let Ok(_session) = sessions.try_acquire_owned() else { return };
            if let Err(err) = session(&e, &mut tls, &fp, shared).await {
                log::info!("Connection from {addr} ended: {err}");
            }
        });
    }
}

/// The paired computer on the other end of a connection.
struct Who {
    id: String,
    fp: String,
    name: String,
    auto_accept: bool,
    allow_browse: bool,
    mark: bool,
    /// Connected over Wi-Fi or a router.
    shared: bool,
}

/// Answer requests until the other side hangs up.
pub async fn session<S>(e: &Arc<Engine>, s: &mut S, fp: &str, shared: bool) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut limit = REQUEST_TIMEOUT;
    loop {
        let next = tokio::time::timeout(limit, read_next_frame::<_, RequestFrame>(s, MAX_REQUEST));
        let Ok(req) = next.await else { return Ok(()) };
        let Some(req) = req? else { return Ok(()) };
        limit = SESSION_IDLE;
        // Checked for every request, so removing a computer takes effect at once.
        let who = {
            let c = lock(&e.cfg);
            let Some(id) = c.device_id_for(fp) else { return Ok(()) };
            let d = c.device(&id);
            Who {
                name: if d.name.is_empty() { "Paired computer".into() } else { d.name },
                auto_accept: c.auto_accept || d.auto_accept,
                allow_browse: d.allow_browse,
                mark: d.mark_downloads,
                shared,
                id,
                fp: fp.to_lowercase(),
            }
        };
        if e.barred(shared) {
            return Ok(());
        }
        match handle(e, s, &who, req).await {
            Ok(()) => {}
            Err(err) if err.is_link() => return Err(err),
            Err(err) => {
                // Tell the other side why, then let it read that before the connection closes.
                let frame = match &err {
                    WireLinkError::StoppedByPeer { cancel } => ResponseFrame::Stopped { cancel: *cancel, note: None },
                    WireLinkError::OnHold(why) => ResponseFrame::Stopped { cancel: false, note: Some(why.clone()) },
                    other => ResponseFrame::Error { message: other.friendly() },
                };
                write_json_frame(s, &frame).await?;
                let mut sink = vec![0u8; 256 * 1024];
                let drain = async { while matches!(s.read(&mut sink).await, Ok(n) if n > 0) {} };
                let _ = tokio::time::timeout(Duration::from_secs(3), drain).await;
                return Err(err);
            }
        }
    }
}

fn ok(message: &str) -> ResponseFrame {
    ResponseFrame::Ok { message: message.into(), blake3_hex: None }
}

async fn handle<S>(e: &Arc<Engine>, s: &mut S, who: &Who, req: RequestFrame) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let shared = PathBuf::from(&lock(&e.cfg).shared_dir);
    let private = || WireLinkError::Protocol("This computer does not share its folder with you.".into());
    let reply = match req {
        RequestFrame::Ping => {
            let c = lock(&e.cfg).clone();
            ResponseFrame::Pong {
                device_id: c.device_id,
                device_name: c.device_name,
                os: std::env::consts::OS.into(),
                fingerprint_sha256: e.identity.fingerprint_sha256.clone(),
            }
        }
        RequestFrame::BrowseDir { relative_path } => {
            if !who.allow_browse {
                return Err(private());
            }
            let list = tokio::task::spawn_blocking(move || list_dir(&shared, &relative_path)).await;
            ResponseFrame::DirListing { entries: list.map_err(|_| WireLinkError::Protocol("Could not read the folder.".into()))?? }
        }
        RequestFrame::Mkdir { relative_path } => {
            if !who.allow_browse {
                return Err(private());
            }
            std::fs::create_dir_all(resolve_safe_path(&shared, &relative_path)?)?;
            ok("Folder created")
        }
        RequestFrame::Control { transfer_id, action, .. } => {
            let gone = || WireLinkError::Protocol("That transfer is no longer here.".into());
            let id = e.store.find_wire(&who.fp, &transfer_id).ok_or_else(gone)?;
            // Releases before 0.3 stop single files of a folder and carry on with the others.
            let single = e.store.get(&id, |b| !b.local && b.wire_id != transfer_id && b.file_count > 1).unwrap_or(false);
            match action {
                ControlAction::Pause if single => e.stop_one(&id, &transfer_id, false),
                ControlAction::Cancel if single => e.stop_one(&id, &transfer_id, true),
                ControlAction::Pause => e.stop_local(&id, false, true),
                ControlAction::Cancel => e.stop_local(&id, true, true),
                ControlAction::Resume => e.resume_from_peer(&id).await?,
            }
            ok("Done")
        }
        RequestFrame::BatchDone { batch_id, missing } => {
            if let Some(id) = e.store.find_wire(&who.fp, &batch_id) {
                if e.store.get(&id, |b| !b.local).unwrap_or(false) {
                    e.store.finish(&id, missing);
                }
            }
            ok("Done")
        }
        RequestFrame::PushFileInit { relative_path, total_bytes, batch, transfer_id, modified_ms, unix_mode, proto, lanes } => {
            let file_id = transfer_id.unwrap_or_else(|| Uuid::new_v4().to_string());
            let info = batch.unwrap_or_else(|| BatchInfo {
                interruptions: 0,
                id: file_id.clone(),
                label: String::new(),
                file_count: 1,
                total_bytes,
                attempt: 0,
            });
            let mut item = FileItem::new(relative_path, String::new(), total_bytes);
            item.id = file_id;
            item.modified_ms = modified_ms;
            let r = receive(e, s, who, info, item, FileMeta { modified_ms, unix_mode }, proto, lanes).await;
            match r {
                // Releases before 0.3 only know "declined".
                Ok(ResponseFrame::NoAnswer) if proto == 0 => ResponseFrame::Declined,
                Ok(ResponseFrame::AlreadyHere) if proto == 0 => ResponseFrame::Skipped,
                Err(WireLinkError::StoppedByPeer { .. }) if proto == 0 => ResponseFrame::Declined,
                Err(WireLinkError::OnHold(why)) if proto == 0 => return Err(WireLinkError::Protocol(why)),
                other => other?,
            }
        }
        RequestFrame::PushDir { relative_path, batch, transfer_id } => {
            let mut item = FileItem::new(relative_path, String::new(), 0);
            item.id = transfer_id;
            item.is_dir = true;
            receive(e, s, who, batch, item, FileMeta::default(), 1, false).await?
        }
        RequestFrame::SendText { text } => {
            if text.len() > MAX_TEXT_BYTES {
                return Err(WireLinkError::Protocol("That text is too large (limit 1 MB).".into()));
            }
            let accepted = who.auto_accept || {
                let request = IncomingRequest {
                    request_id: Uuid::new_v4().to_string(),
                    peer_id: who.id.clone(),
                    peer_name: who.name.clone(),
                    kind: "text".into(),
                    label: text.chars().take(200).collect(),
                    file_count: 0,
                    total_bytes: text.len() as u64,
                };
                ask(e, s, &Uuid::new_v4().to_string(), request).await?.0 == Answer::Accepted
            };
            if accepted && e.trusts(&who.fp) {
                e.text_received(ReceivedText::new(who.id.clone(), who.name.clone(), text));
                ok("Received")
            } else {
                ResponseFrame::Declined
            }
        }
        RequestFrame::Lane { token, number } => {
            let job = e.lanes.join(&token, number, &who.fp).ok_or_else(|| WireLinkError::Protocol("That file is not being copied.".into()))?;
            write_json_frame(s, &ok("Joined")).await?;
            let over = || WireLinkError::Link("This connection is no longer needed.".into());
            let job = tokio::time::timeout(REQUEST_TIMEOUT, job).await.map_err(|_| over())?.map_err(|_| over())?;
            // Raw file data runs here, so no message can explain an error; the main one does that.
            return job.run(s).await.map_err(|_| over());
        }
        RequestFrame::PushDone { .. } | RequestFrame::LanesOpen { .. } => return Err(WireLinkError::Protocol("Unexpected message.".into())),
        RequestFrame::PullFile { relative_path, offset, batch, transfer_id, lanes } => {
            if !who.allow_browse {
                return Err(private());
            }
            return serve_pull(e, s, who, &shared, relative_path, offset, batch.zip(transfer_id), lanes).await;
        }
    };
    write_json_frame(s, &reply).await
}

/// Wait until the other side says which extra connections joined, then put them to work.
/// `split` makes our ends and one job for each connection.
async fn start_lanes<S: AsyncRead + Unpin, L: Default>(
    s: &mut S,
    offer: Option<Offer>,
    stop: &impl Fn() -> bool,
    split: impl FnOnce(usize) -> (L, Vec<Job>),
) -> Result<L> {
    let Some(offer) = offer else { return Ok(L::default()) };
    let RequestFrame::LanesOpen { numbers } = guarded(read_json_frame::<_, RequestFrame>(s, MAX_REQUEST), stop, REQUEST_TIMEOUT).await? else {
        return Err(WireLinkError::Protocol("Unexpected message.".into()));
    };
    // One that joined but was given up over there is not named, and closes here.
    let joined = offer.joined(&numbers).ok_or_else(|| WireLinkError::Link("An extra connection was lost.".into()))?;
    let (ends, jobs) = split(joined.len());
    for (to, job) in joined.into_iter().zip(jobs) {
        // If it is gone by now, its end closes and the copy reports a lost connection.
        let _ = to.send(job);
    }
    Ok(ends)
}

/// Ask the user, but stop asking when the other computer hangs up.
async fn ask<S: AsyncRead + Unpin>(e: &Arc<Engine>, s: &mut S, key: &str, request: IncomingRequest) -> Result<(Answer, IncomingRequest)> {
    let events = e.clone();
    let question = e.approvals.ask(key, request, move |ev| events.emit(AppEvent::Approval(ev)), PROMPT_TIMEOUT);
    let mut byte = [0u8; 1];
    tokio::select! {
        a = question => Ok(a),
        // Nothing may be sent while the question is open, so any result here means it is over.
        _ = s.read(&mut byte) => Err(WireLinkError::Link("The other computer stopped waiting.".into())),
    }
}

fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Take one file or folder of a send. Returns the final answer; errors are sent by the caller.
#[allow(clippy::too_many_arguments)]
async fn receive<S>(e: &Arc<Engine>, s: &mut S, who: &Who, mut info: BatchInfo, item: FileItem, meta: FileMeta, proto: u32, want_lanes: bool) -> Result<ResponseFrame>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    if !valid_id(&info.id) || !valid_id(&item.id) {
        return Err(WireLinkError::Protocol("Invalid transfer id.".into()));
    }
    let (root, policy, here, auto_resume) = {
        let c = lock(&e.cfg);
        (PathBuf::from(&c.download_dir), c.duplicate_policy, c.device_name.clone(), c.auto_resume)
    };
    let missing = |_| WireLinkError::OnHold(format!("The download folder on {here} is not available. Is its drive connected?"));
    make_dir(&root).map_err(missing)?;
    let final_path = resolve_safe_path(&root, &item.rel)?;
    if final_path == root {
        return Err(WireLinkError::Protocol("Invalid file name.".into()));
    }
    let name = final_path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    info.label = info.label.chars().filter(|c| !c.is_control()).take(200).collect();
    // For a single file show its real name, whatever the sender calls the batch.
    if info.file_count <= 1 && !item.is_dir || info.label.is_empty() {
        info.label = name.clone();
    }

    let known = e.store.find_wire(&who.fp, &info.id).or_else(|| e.store.find_wire(&who.fp, &item.id));
    let known = known.filter(|id| e.store.get(id, |b| !b.local && b.direction == TransferDirection::Receive).unwrap_or(false));
    if let Some(id) = known.as_deref().filter(|id| e.store.must_ask_to_go_on(id, &info, auto_resume)) {
        e.store.stop(id, false, false, Some(crate::transfer::engine::INTERRUPTED.into()));
        return Err(WireLinkError::OnHold(format!("The connection was interrupted, and {here} does not go on by itself. Press Resume here or there.")));
    }
    let admit = |id: &str| e.store.admit(id, &info, &item.id, &item.rel, item.size, item.modified_ms);
    let admission = loop {
        let a = known.as_deref().map_or(Admission::Ask, admit);
        if proto > 0 || a != (Admission::Stopped { cancel: false }) {
            break a;
        }
        // Releases before 0.3 have no "paused": any refusal ends all their other files. They wait for
        // an answer as long as it takes, so let them wait until this batch goes on.
        let mut byte = [0u8; 1];
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            _ = s.read(&mut byte) => return Err(WireLinkError::Link("The other computer stopped waiting.".into())),
        }
    };
    let mut question = None;
    match admission {
        Admission::Go => {}
        Admission::Refused => return Err(WireLinkError::Protocol("Invalid transfer id.".into())),
        Admission::AlreadyHere => {
            if let Some(id) = known.filter(|id| e.store.all_arrived(id)) {
                e.finished(&id);
            }
            return Ok(ResponseFrame::AlreadyHere);
        }
        Admission::Stopped { cancel } => return Err(WireLinkError::StoppedByPeer { cancel }),
        Admission::Ask if who.auto_accept => {}
        Admission::Ask => {
            let request = IncomingRequest {
                request_id: Uuid::new_v4().to_string(),
                peer_id: who.id.clone(),
                peer_name: who.name.clone(),
                kind: "files".into(),
                label: info.label.clone(),
                file_count: info.file_count,
                total_bytes: info.total_bytes.max(item.size),
            };
            match ask(e, s, &format!("{}|{}|{}", who.fp, info.id, info.attempt), request).await? {
                (Answer::Accepted, shown) => question = Some(shown),
                (Answer::Declined, _) => return Ok(ResponseFrame::Declined),
                (Answer::NoAnswer, _) => return Ok(ResponseFrame::NoAnswer),
            }
            // It may have been removed while the question was open.
            if !e.trusts(&who.fp) {
                return Ok(ResponseFrame::Declined);
            }
        }
    }
    let id = known.unwrap_or_else(|| {
        e.store.ensure_remote(&info, TransferDirection::Receive, (who.id.clone(), who.fp.clone(), who.name.clone()))
    });
    if admission == Admission::Ask {
        // Only what the user saw was accepted, not what this file claims.
        let (key, files, bytes) = match &question {
            Some(q) => (Some(q.request_id.as_str()), q.file_count, q.total_bytes),
            None => (None, info.file_count, info.total_bytes),
        };
        e.store.accept(&id, key, files, bytes, &item.id, item.size);
    }
    let limited = !who.auto_accept;
    if proto == 0 {
        e.store.mark_old_sender(&id);
    }

    let (file_id, size) = (item.id.clone(), item.size);
    if item.is_dir {
        let run = e.store.incoming_file(&id, &info, item, limited)?;
        std::fs::create_dir_all(&final_path)?;
        e.store.file_done(&id, &file_id, Some(final_path.to_string_lossy().into()));
        drop(run);
        if e.store.all_arrived(&id) {
            e.finished(&id);
        }
        return Ok(ok("Folder created"));
    }

    if let Some(parent) = final_path.parent() {
        make_dir(parent)?;
    }
    let part = part_path_for(&final_path, &who.fp, size, meta.modified_ms);
    // After a lost cable or a quick resume, the old connection may still be writing this file.
    let taking_over = e.store.stop_file(&id, &file_id, FILE_REPLACED);
    let writing = match e.locks.acquire(&part, Duration::from_secs(if taking_over { 30 } else { 5 })).await {
        Err(_) if taking_over => return Err(WireLinkError::Link("Still saving the last piece of this file.".into())),
        r => r?,
    };
    if e.store.admit(&id, &info, &file_id, &item.rel, size, item.modified_ms) == Admission::AlreadyHere {
        // The old connection had everything and finished while this one waited.
        if e.store.all_arrived(&id) {
            e.finished(&id);
        }
        return Ok(ResponseFrame::AlreadyHere);
    }
    if let Some(old) = e.store.file(&id, &file_id).filter(|f| f.state != FileState::Done) {
        // The source changed since the last try, so that partial file is of no use any more.
        let stale = part_path_for(&final_path, &who.fp, old.size, old.modified_ms);
        if stale != part && !e.locks.is_locked(&stale) {
            let _ = std::fs::remove_file(stale);
        }
    }
    if policy == crate::config::DuplicatePolicy::Skip && final_path.exists() && !part.exists() {
        let mut item = item;
        item.state = FileState::Skipped;
        drop(e.store.incoming_file(&id, &info, item, limited)?);
        if e.store.all_arrived(&id) {
            e.finished(&id);
        }
        return Ok(ResponseFrame::Skipped);
    }
    let offset = std::fs::metadata(&part).map(|m| m.len()).ok().filter(|&n| n <= size).unwrap_or(0);
    let mut item = item;
    item.state = FileState::Active;
    item.done_bytes = offset;
    let run = e.store.incoming_file(&id, &info, item, limited)?;

    let result = async {
        if let Some(need) = lacks_space(&root, size - offset) {
            return Err(WireLinkError::OnHold(need));
        }
        let offer = (want_lanes && size - offset >= LANES_FROM).then(|| e.lanes.offer(&who.fp));
        write_json_frame(s, &ResponseFrame::PushReady { resume_offset: offset, lane_token: offer.as_ref().map(|o| o.token.clone()) }).await?;
        let stop = || run.stopped() || e.barred(who.shared);
        let (small, actual) = if offset == 0 && size <= SMALL_FILE {
            let (data, actual) = recv_small(s, size, &stop).await?;
            e.store.progress(&id, &file_id, size, size);
            (Some(data), actual)
        } else {
            let extra = start_lanes(s, offer, &stop, |n| lanes::receiving(n, Span { start: offset, total: size })).await?;
            let hasher = hash_prefix_async(part.clone(), offset, &stop).await?;
            let mut last = offset;
            let actual = recv_file(s, extra, &part, offset, size, hasher, |n| {
                e.store.progress(&id, &file_id, n, n - last);
                last = n;
            }, &stop)
            .await?;
            (None, actual)
        };
        let done = guarded(read_json_frame::<_, RequestFrame>(s, MAX_REQUEST), &stop, REQUEST_TIMEOUT).await?;
        let RequestFrame::PushDone { blake3_hex } = done else {
            return Err(WireLinkError::Protocol("Expected the file digest after the data.".into()));
        };
        if !actual.eq_ignore_ascii_case(&blake3_hex) {
            let _ = std::fs::remove_file(&part);
            return Err(WireLinkError::ChecksumMismatch);
        }
        let saved = match small {
            Some(data) => store_small(data, part.clone(), final_path.clone(), policy, meta, who.mark, e.saving.clone()).await?,
            None => store_received(part.clone(), final_path.clone(), policy, meta, who.mark).await?,
        };
        Ok((saved, actual))
    }
    .await;

    match result {
        Ok((Some(saved), digest)) => {
            e.saved(&id, &root, &saved);
            e.store.file_done(&id, &file_id, Some(saved.to_string_lossy().into()));
            drop(run);
            if e.store.all_arrived(&id) {
                e.finished(&id);
            }
            Ok(ResponseFrame::Ok { message: "Verified and saved".into(), blake3_hex: Some(digest) })
        }
        // Another file took the name while this one was arriving, and the setting is "skip".
        Ok((None, digest)) => {
            let _ = std::fs::remove_file(&part);
            e.store.edit_file(&id, &file_id, |f| f.state = FileState::Skipped);
            drop(run);
            if e.store.all_arrived(&id) {
                e.finished(&id);
            }
            Ok(ResponseFrame::Ok { message: "Already there".into(), blake3_hex: Some(digest) })
        }
        Err(err) => {
            let why = run.file_stop();
            let stopped = matches!(err, WireLinkError::Cancelled);
            // What to say here and what to say over there.
            let hold = match &err {
                _ if stopped || err.is_link() => None,
                WireLinkError::OnHold(need) => Some((format!("Not enough free space: {need}. Free some space, then resume."), format!("Not enough free space on {here}: {need}."))),
                _ if err.is_disk_full() => Some(("The disk is full. Free some space, then resume.".into(), format!("The disk of {here} is full. Free some space there, then resume."))),
                _ if !root.is_dir() => Some(("The download folder is not available. Connect its drive, then resume.".into(), format!("The download folder on {here} is not available. Is its drive connected?"))),
                _ => None,
            };
            match why {
                FILE_REPLACED => {} // the new connection keeps the card up to date
                FILE_CANCELLED => e.store.file_failed(&id, &file_id, "Cancelled on the other computer.".into()),
                _ if stopped || err.is_link() || hold.is_some() => e.store.edit_file(&id, &file_id, |f| f.state = FileState::Queued),
                _ => e.store.file_failed(&id, &file_id, err.friendly()),
            }
            drop(run);
            drop(writing);
            // Checked after letting go of the file: whoever cancels from now on removes it themselves.
            let cancelled = e.store.get(&id, |b| b.state == BatchState::Cancelled).unwrap_or(false);
            // Replaced because the source changed: the new connection writes to another partial file.
            let useless = why == FILE_REPLACED
                && e.store.file(&id, &file_id).is_some_and(|f| part_path_for(&final_path, &who.fp, f.size, f.modified_ms) != part);
            if (cancelled || useless || why == FILE_CANCELLED) && !e.locks.is_locked(&part) {
                let _ = std::fs::remove_file(&part);
            }
            if !stopped && e.store.all_arrived(&id) || why == FILE_CANCELLED && e.store.all_arrived(&id) {
                e.finished(&id);
            }
            if let Some((mine, theirs)) = hold {
                e.store.stop(&id, false, false, Some(mine));
                return Err(WireLinkError::OnHold(theirs));
            }
            Err(match err {
                WireLinkError::Cancelled if why != 0 || e.barred(who.shared) => WireLinkError::Link("This connection is no longer needed.".into()),
                WireLinkError::Cancelled => WireLinkError::StoppedByPeer { cancel: cancelled },
                other => other,
            })
        }
    }
}

/// Send a file from the shared folder. Downloads by current versions show up as a card here.
#[allow(clippy::too_many_arguments)]
async fn serve_pull<S>(e: &Arc<Engine>, s: &mut S, who: &Who, shared: &Path, rel: String, offset: u64, batch: Option<(BatchInfo, String)>, want_lanes: bool) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let path = resolve_existing(shared, &rel)?;
    // Open it first: a file that cannot be read is reported before anything is promised.
    let m = std::fs::File::open(&path).and_then(|f| f.metadata())?;
    if !m.is_file() {
        return Err(WireLinkError::Protocol("This is not a file.".into()));
    }
    let (total, meta) = (m.len(), read_meta(&m));
    let start = offset.min(total);
    let mut card = None;
    if let Some((mut info, file_id)) = batch.filter(|(i, f)| valid_id(&i.id) && valid_id(f)) {
        info.label = clean_name(&info.label);
        let peer = (who.id.clone(), who.fp.clone(), who.name.clone());
        let id = e.store.ensure_remote(&info, TransferDirection::Send, peer);
        let mut item = FileItem::new(rel, path.to_string_lossy().into(), total);
        item.id = file_id.clone();
        item.state = FileState::Active;
        item.done_bytes = start;
        let run = e.store.incoming_file(&id, &info, item, false)?;
        card = Some((id, file_id, run));
    }
    // Removing the computer or no longer sharing the folder ends a running download too.
    let stop = || card.as_ref().is_some_and(|(_, _, run)| run.stopped()) || !e.shares_with(&who.fp) || e.barred(who.shared);
    let r = async {
        let offer = (want_lanes && total - start >= LANES_FROM).then(|| e.lanes.offer(&who.fp));
        let ready = ResponseFrame::PullReady {
            file_name: path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            total_bytes: total,
            start_offset: start,
            modified_ms: meta.modified_ms,
            unix_mode: meta.unix_mode,
            lane_token: offer.as_ref().map(|o| o.token.clone()),
        };
        write_json_frame(s, &ready).await?;
        let extra = start_lanes(s, offer, &stop, |n| lanes::sending(n, Span { start, total })).await?;
        let hasher = hash_prefix_async(path.clone(), start, &stop).await?;
        let mut last = start;
        let hex = send_file(s, extra, &path, start, total, hasher, |n| {
            if let Some((id, file, _)) = &card {
                e.store.progress(id, file, n, n - last);
            }
            last = n;
        }, &stop)
        .await?;
        if let Err(err) = still_the_same(&path, total, meta.modified_ms) {
            // All announced bytes are across, so this is read as the answer, not as file contents.
            write_json_frame(s, &ResponseFrame::Error { message: err.friendly() }).await?;
            return Err(err);
        }
        guarded(write_json_frame(s, &ResponseFrame::Ok { message: "Sent".into(), blake3_hex: Some(hex) }), &stop, REQUEST_TIMEOUT).await
    }
    .await;
    if let Some((id, file, run)) = card {
        match &r {
            Ok(()) => e.store.file_done(&id, &file, None),
            Err(err) if err.is_link() || matches!(err, WireLinkError::Cancelled | WireLinkError::Changed) => {
                e.store.edit_file(&id, &file, |f| f.state = FileState::Queued)
            }
            Err(err) => e.store.file_failed(&id, &file, err.friendly()),
        }
        drop(run);
    }
    // In the middle of the data an error message would be read as file contents, so just hang up;
    // the other side learns the reason from the control message or its next request.
    r.map_err(|err| match err {
        WireLinkError::Link(m) => WireLinkError::Link(m),
        other => WireLinkError::Link(other.friendly()),
    })
}

pub fn list_dir(root: &Path, relative_path: &str) -> Result<Vec<RemoteEntry>> {
    if !root.is_dir() {
        return Err(WireLinkError::Protocol(if cfg!(target_os = "android") {
            "The phone does not let WireLink open its files yet. Open WireLink there and allow access to files.".into()
        } else {
            "The shared folder on the other computer is not available.".into()
        }));
    }
    let dir = resolve_existing(root, relative_path)?;
    let mut entries = Vec::new();
    for item in std::fs::read_dir(&dir)?.filter_map(|i| i.ok()) {
        // A name that is not valid text cannot be asked for again, so it is not offered.
        let Ok(name) = item.file_name().into_string() else { continue };
        // Follow links so a linked folder opens as a folder; broken ones are left out.
        let Ok(meta) = std::fs::metadata(item.path()) else { continue };
        if name.ends_with(PART_SUFFIX) {
            continue;
        }
        let modified = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
        entries.push(RemoteEntry {
            relative_path: crate::transfer::plan::join(relative_path, &name),
            name,
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified_epoch: modified.map_or(0, |d| d.as_secs()),
        });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(entries)
}

/// Top folder of a received path, for "Show in folder".
pub fn top_folder(root: &Path, label: &str) -> PathBuf {
    let p = root.join(sanitize_component(label));
    if p.is_dir() { p } else { root.to_path_buf() }
}
