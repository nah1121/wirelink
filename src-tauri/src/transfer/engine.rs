//! The part of WireLink that does the work, without any user interface, so two of them can be
//! tested against each other. It owns the transfer list and drives sends and downloads.

use crate::config::{clean_name, lock, AppConfig, DuplicatePolicy, KnownDevice, LinkMode};
use crate::error::{Result, WireLinkError};
use crate::network::discovery::{now_epoch, PeerInfo, Reachability};
use crate::network::reachability::probe;
use crate::protocol::client::{Conn, PushRequest, Pushed, Target};
use crate::protocol::frames::{ControlAction, ControlTarget, RemoteEntry, MAX_TEXT_BYTES};
use crate::protocol::pairing::{Pairing, PairingView};
use crate::security::path_guard::{resolve_safe_path, sanitize_component};
use crate::security::tls::DeviceIdentity;
use crate::transfer::approvals::{ApprovalEvent, Approvals};
use crate::transfer::files::*;
use crate::transfer::history::History;
use crate::transfer::pipeline::guarded;
use crate::transfer::plan;
use crate::transfer::store::*;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Small files sent side by side; opening and closing them is slower than sending them.
const WORKERS: usize = 8;
/// A transfer that is alone gets more. Together with two others it stays below the 48 connections
/// that releases before 0.4 take from one computer.
const WORKERS_ALONE: usize = 16;
/// Files at least this big go one at a time, each over several connections, so that it gets
/// everything the network has and a disk does not jump between them. Small ones go on next to it.
const BIG_FILE: u64 = 16 * 1024 * 1024;
/// Batches moving at the same time; more wait for their turn.
const MAX_BATCHES: usize = 3;
/// Give up on a file after this many lost connections in a row without any progress.
const MAX_TRIES: u8 = 5;
const RETRY_EVERY: Duration = Duration::from_millis(1500);
/// When nothing moved for this long, check whether the other computer can still be reached. A pulled
/// cable is otherwise only noticed when the system gives up, which takes Android 20 seconds or more.
const STALLED: Duration = Duration::from_millis(2500);
pub const INTERRUPTED: &str = "The connection was interrupted. Resume to continue.";
const MAX_REMOTE_ITEMS: usize = 1_000_000;

#[derive(Debug, Clone, Serialize)]
pub struct ReceivedText {
    pub id: String,
    pub peer_id: String,
    pub peer_name: String,
    pub text: String,
    pub received_epoch: u64,
}

impl ReceivedText {
    pub fn new(peer_id: String, peer_name: String, text: String) -> Self {
        Self { id: uuid::Uuid::new_v4().to_string(), peer_id, peer_name, text, received_epoch: now_epoch() }
    }
}

pub enum AppEvent {
    Approval(ApprovalEvent),
    Pairing(PairingView),
    Text(ReceivedText),
    /// Devices were paired, renamed or removed.
    Devices,
}

pub struct Engine {
    pub cfg: Mutex<AppConfig>,
    pub identity: DeviceIdentity,
    pub peers: Arc<Mutex<HashMap<String, PeerInfo>>>,
    pub store: Store,
    pub approvals: Approvals,
    pub locks: PathLocks,
    pub saving: Arc<Saving>,
    pub hints: Arc<Mutex<crate::network::discovery::Hints>>,
    pub lanes: crate::transfer::lanes::Hub,
    pub history: History,
    pub pairing: Pairing,
    pub texts: Mutex<Vec<ReceivedText>>,
    /// Why this computer cannot receive at the moment.
    pub listener_error: Mutex<Option<String>>,
    /// Decides whether a connection (local, remote address) came over a cable.
    pub gate: fn(SocketAddr, SocketAddr) -> bool,
    events: Box<dyn Fn(AppEvent) + Send + Sync>,
    batches: tokio::sync::Semaphore,
}

/// What the workers of one pass share.
struct Shared {
    /// The turn for big files.
    big: tokio::sync::Mutex<()>,
    halt: AtomicBool,
    /// Where each worker with a file is connected to.
    via: Mutex<HashMap<usize, (String, u16)>>,
    /// Bytes over all connections of this pass.
    traffic: Arc<AtomicU64>,
}

/// Why a pass over the files of a batch ended.
enum End {
    AllDone,
    Stopped,
    /// The connection is gone; try again when the other computer is back.
    Lost(String),
    /// Ends the batch with this state and message.
    Final(BatchState, String),
    Paused(String),
}

/// Folder listings carry whole seconds, so partial files of downloads are matched on seconds.
fn whole_seconds(ms: Option<i64>) -> Option<i64> {
    ms.map(|m| m.div_euclid(1000) * 1000)
}

/// Move a verified partial file into place. `None` means the name is taken and the policy is Skip.
pub async fn store_small(data: Vec<u8>, part: PathBuf, final_path: PathBuf, policy: DuplicatePolicy, meta: FileMeta, mark: bool, saving: Arc<Saving>) -> Result<Option<PathBuf>> {
    tokio::task::spawn_blocking(move || {
        let saved = save_small(&data, &part, &final_path, policy, meta, &saving)?;
        if let Some(p) = saved.as_ref().filter(|_| mark) {
            mark_as_downloaded(p);
            apply_meta(p, meta);
        }
        Ok(saved)
    })
    .await
    .map_err(|e| WireLinkError::Protocol(format!("Saving failed: {e}")))?
}

pub async fn store_received(part: PathBuf, final_path: PathBuf, policy: DuplicatePolicy, meta: FileMeta, mark: bool) -> Result<Option<PathBuf>> {
    tokio::task::spawn_blocking(move || {
        if !part.exists() {
            std::fs::File::create(&part)?; // an empty file never opened a writer
        }
        let saved = publish(&part, &final_path, policy)?;
        if let Some(p) = &saved {
            if mark {
                mark_as_downloaded(p);
            }
            apply_meta(p, meta);
        }
        Ok(saved)
    })
    .await
    .map_err(|e| WireLinkError::Protocol(format!("Saving failed: {e}")))?
}

impl Engine {
    pub fn new(
        cfg: AppConfig,
        identity: DeviceIdentity,
        history: History,
        store: Store,
        gate: fn(SocketAddr, SocketAddr) -> bool,
        events: Box<dyn Fn(AppEvent) + Send + Sync>,
    ) -> Arc<Self> {
        let notes = cfg.path.as_ref().map(|p| p.with_file_name("saving.jsonl"));
        Arc::new(Self {
            saving: Arc::new(Saving::start(notes)),
            cfg: Mutex::new(cfg),
            identity,
            peers: Default::default(),
            store,
            approvals: Approvals::default(),
            locks: PathLocks::default(),
            hints: Default::default(),
            lanes: Default::default(),
            history,
            pairing: Pairing::default(),
            texts: Mutex::new(Vec::new()),
            listener_error: Mutex::new(None),
            gate,
            events,
            batches: tokio::sync::Semaphore::new(MAX_BATCHES),
        })
    }

    pub fn emit(&self, e: AppEvent) {
        (self.events)(e);
    }

    // ---- devices -------------------------------------------------------------------------

    pub fn remember_peer(&self, device_id: &str, fp: &str, name: &str, os: &str) -> Result<()> {
        {
            let mut cfg = lock(&self.cfg);
            let mut next = cfg.clone();
            // Pairing again must not loosen what the user set for this computer, except that it
            // has to be allowed again to send without asking.
            let before = next.device_id_for(fp).map(|id| next.device(&id)).unwrap_or_default();
            // The same computer under a new id replaces its old entry.
            let old: Vec<String> = next
                .trusted_peers
                .iter()
                .filter(|(id, f)| f.eq_ignore_ascii_case(fp) && *id != device_id)
                .map(|(id, _)| id.clone())
                .collect();
            for id in old {
                next.trusted_peers.remove(&id);
                next.known_devices.remove(&id);
            }
            next.trusted_peers.insert(device_id.into(), fp.to_lowercase());
            let fresh = KnownDevice { name: name.into(), os: os.into(), last_seen_epoch: now_epoch(), auto_accept: false, ..before };
            next.known_devices.insert(device_id.into(), fresh);
            next.save_everywhere()?;
            *cfg = next;
        }
        // Only the computer that was really paired becomes trusted on the live list.
        let mut peers = lock(&self.peers);
        if let Some(p) = peers.get_mut(device_id) {
            p.trusted = p.fingerprint_sha256.eq_ignore_ascii_case(fp);
        }
        drop(peers);
        self.emit(AppEvent::Devices);
        Ok(())
    }

    pub fn forget_peer(&self, device_id: &str) -> Result<()> {
        let fp = {
            let mut cfg = lock(&self.cfg);
            let mut next = cfg.clone();
            let fp = next.trusted_peers.remove(device_id);
            next.known_devices.remove(device_id);
            next.save_everywhere()?;
            *cfg = next;
            fp
        };
        if let Some(p) = lock(&self.peers).get_mut(device_id) {
            p.trusted = false;
        }
        if let Some(fp) = fp {
            self.store.stop_peer(&fp);
        }
        self.approvals.close_peer(device_id);
        self.emit(AppEvent::Devices);
        Ok(())
    }

    pub fn trusts(&self, fp: &str) -> bool {
        lock(&self.cfg).device_id_for(fp).is_some()
    }

    pub fn shares_with(&self, fp: &str) -> bool {
        let c = lock(&self.cfg);
        c.device_id_for(fp).is_some_and(|id| c.device(&id).allow_browse)
    }

    /// Current address of a paired computer. The certificate always comes from the pairing, never
    /// from what is announced on the network.
    pub fn target(&self, device_id: &str) -> Result<Target> {
        let (pin, known) = {
            let c = lock(&self.cfg);
            (c.trusted_peers.get(device_id).cloned(), c.device(device_id))
        };
        let live = lock(&self.peers).get(device_id).cloned();
        let name = match (&known.name, &live) {
            (n, _) if !n.is_empty() => n.clone(),
            (_, Some(p)) => clean_name(&p.device_name),
            _ => "The other computer".into(),
        };
        let Some(pin) = pin else { return Err(WireLinkError::UntrustedPeer(name)) };
        match live {
            Some(p) if p.fingerprint_sha256.eq_ignore_ascii_case(&pin) => Ok(Target {
                device_id: device_id.into(),
                name,
                ip: p.ip,
                port: p.port,
                fingerprint: pin,
                proto: p.proto,
                shared: p.cable_kind.is_shared(),
                proven: p.reachability == Reachability::Reachable,
                traffic: Default::default(),
            }),
            _ => Err(WireLinkError::PeerNotFound(name)),
        }
    }

    /// A paired computer, connected or not: id, certificate and name.
    fn paired(&self, device_id: &str) -> Result<(String, String, String)> {
        let c = lock(&self.cfg);
        let name = Some(c.device(device_id).name).filter(|n| !n.is_empty()).unwrap_or_else(|| "the other computer".into());
        match c.trusted_peers.get(device_id) {
            Some(fp) => Ok((device_id.into(), fp.clone(), name)),
            None => Err(WireLinkError::UntrustedPeer(name)),
        }
    }

    async fn connect(&self, device_id: &str) -> Result<Conn> {
        self.open(&self.target(device_id)?).await
    }

    async fn open(&self, t: &Target) -> Result<Conn> {
        let r = Conn::open(&self.identity, t).await;
        if matches!(r, Err(WireLinkError::WrongComputer)) {
            log::warn!("Another computer answered at {} in place of {}", t.ip, t.name);
            lock(&self.hints).impostors.insert((t.device_id.clone(), t.ip.clone()), now_epoch());
            // Makes room for the real one, which may be heard at another address.
            let mut peers = lock(&self.peers);
            if peers.get(&t.device_id).is_some_and(|p| p.ip == t.ip) {
                peers.remove(&t.device_id);
            }
        }
        r
    }

    /// In wired mode nothing may go over a shared network, also not what was already running.
    pub fn barred(&self, shared: bool) -> bool {
        shared && lock(&self.cfg).mode == LinkMode::Wired
    }

    /// Learn name and system of paired computers over the authenticated connection.
    pub async fn refresh_devices(self: &Arc<Self>) {
        let live: Vec<PeerInfo> = lock(&self.peers).values().filter(|p| p.trusted).cloned().collect();
        for p in live {
            let known = lock(&self.cfg).device(&p.device_id);
            let stale = now_epoch().saturating_sub(known.last_seen_epoch) > 600;
            let named = known.name == clean_name(&p.device_name) || p.device_name == crate::network::discovery::NO_NAME && !known.name.is_empty();
            if !stale && named && !known.os.is_empty() {
                continue;
            }
            let Ok(mut c) = self.connect(&p.device_id).await else { continue };
            let Ok((name, os)) = c.ping().await else { continue };
            let changed = {
                let mut cfg = lock(&self.cfg);
                let Some(d) = cfg.known_devices.get_mut(&p.device_id) else { continue };
                let name = clean_name(&name);
                let changed = d.name != name || d.os != os;
                d.name = name;
                d.os = clean_name(&os);
                d.last_seen_epoch = now_epoch();
                let _ = cfg.save();
                changed
            };
            if changed {
                self.emit(AppEvent::Devices);
            }
        }
    }

    // ---- requests ------------------------------------------------------------------------

    pub async fn browse(&self, device_id: &str, path: &str) -> Result<Vec<RemoteEntry>> {
        self.connect(device_id).await?.browse(path).await
    }

    pub async fn mkdir(&self, device_id: &str, path: &str) -> Result<()> {
        self.connect(device_id).await?.mkdir(path).await
    }

    pub async fn send_text(&self, device_id: &str, text: &str) -> Result<()> {
        if text.trim().is_empty() {
            return Err(WireLinkError::Protocol("There is no text to send.".into()));
        }
        if text.len() > MAX_TEXT_BYTES {
            return Err(WireLinkError::Protocol("That text is too large (limit 1 MB).".into()));
        }
        let t = self.target(device_id)?;
        let name = t.name.clone();
        let mut c = self.open(&t).await?;
        c.send_text(text).await.map_err(|e| match e {
            WireLinkError::Declined(_) => WireLinkError::Declined(format!("{name} did not accept the text.")),
            other => other,
        })?;
        self.history.record_text(uuid::Uuid::new_v4().to_string(), TransferDirection::Send, name, text.into());
        Ok(())
    }

    pub fn text_received(&self, t: ReceivedText) {
        {
            let mut g = lock(&self.texts);
            g.push(t.clone());
            let extra = g.len().saturating_sub(50);
            g.drain(..extra);
        }
        self.history.record_text(t.id.clone(), TransferDirection::Receive, t.peer_name.clone(), t.text.clone());
        self.emit(AppEvent::Text(t));
    }

    // ---- starting and stopping -----------------------------------------------------------

    fn add_batch(self: &Arc<Self>, direction: TransferDirection, device_id: &str, label: String, roots: Vec<Root>, dest: String) -> Result<String> {
        if roots.is_empty() {
            return Err(WireLinkError::Protocol("Choose at least one file or folder.".into()));
        }
        // It need not be connected: the transfer waits and starts by itself.
        let b = Batch::new(direction, self.paired(device_id)?, label, roots, dest);
        if self.store.is_duplicate(&b) {
            return Err(WireLinkError::Protocol(format!("{} is already in the list. Resume or cancel it first.", b.label)));
        }
        let id = b.id.clone();
        self.store.add(b);
        self.start(&id);
        Ok(id)
    }

    pub fn send(self: &Arc<Self>, device_id: &str, paths: Vec<PathBuf>, dest: String, label: Option<String>) -> Result<String> {
        let mut roots = Vec::new();
        for p in paths {
            if p.symlink_metadata().is_err() {
                return Err(WireLinkError::Protocol(format!("Not found: {}", p.display())));
            }
            roots.push(Root { is_dir: p.is_dir(), path: p.to_string_lossy().into(), size: 0, modified_ms: None });
        }
        let label = label.unwrap_or_else(|| plan::label(&roots));
        self.add_batch(TransferDirection::Send, device_id, label, roots, dest)
    }

    pub fn download(self: &Arc<Self>, device_id: &str, items: Vec<RemoteEntry>) -> Result<String> {
        let roots: Vec<Root> = items
            .into_iter()
            .map(|i| Root {
                path: i.relative_path,
                is_dir: i.is_dir,
                size: i.size,
                modified_ms: (i.modified_epoch > 0).then_some(i.modified_epoch as i64 * 1000),
            })
            .collect();
        self.add_batch(TransferDirection::Receive, device_id, plan::label(&roots), roots, String::new())
    }

    fn start(self: &Arc<Self>, id: &str) {
        let (e, id) = (self.clone(), id.to_string());
        tokio::spawn(async move { e.run(&id).await });
    }

    /// Pause or cancel on this computer only (`by_peer`: because the other one asked).
    pub fn stop_local(&self, id: &str, cancel: bool, by_peer: bool) {
        if self.store.stop(id, cancel, by_peer, None) && cancel {
            self.drop_partials(id);
        }
    }

    /// Stop one file of an incoming folder and leave the rest alone.
    pub fn stop_one(&self, id: &str, file_id: &str, cancel: bool) {
        let running = self.store.stop_file(id, file_id, if cancel { FILE_CANCELLED } else { FILE_PAUSED });
        if running || !cancel {
            return;
        }
        let Some(f) = self.store.file(id, file_id).filter(|f| !matches!(f.state, FileState::Done | FileState::Skipped)) else { return };
        let root = PathBuf::from(&lock(&self.cfg).download_dir);
        let fp = self.store.get(id, |b| b.peer_fp.clone()).unwrap_or_default();
        if let Ok(p) = resolve_safe_path(&root, &f.rel) {
            let _ = std::fs::remove_file(part_path_for(&p, &fp, f.size, f.modified_ms));
        }
        self.store.file_failed(id, file_id, "Cancelled on the other computer.".into());
        if self.store.all_arrived(id) {
            self.finished(id);
        }
    }

    /// Partial files on disk that no transfer in the list needs any more.
    pub fn leftovers(&self) -> Vec<(PathBuf, u64)> {
        let root = PathBuf::from(&lock(&self.cfg).download_dir);
        let open = self.store.views().into_iter().filter(|v| !v.state.is_finished() || v.can_retry && v.state != BatchState::Cancelled);
        let needed: HashSet<PathBuf> = open.flat_map(|v| self.partials_of(&v.id, &root)).collect();
        partial_files(&root, &self.locks).into_iter().filter(|(p, _)| !needed.contains(p)).collect()
    }

    fn partials_of(&self, id: &str, root: &Path) -> Vec<PathBuf> {
        let parts = self.store.get(id, |b| {
            if b.direction != TransferDirection::Receive {
                return Vec::new();
            }
            let open = b.files.iter().filter(|f| f.done_bytes > 0 && !matches!(f.state, FileState::Done | FileState::Skipped));
            open.filter_map(|f| {
                // Downloads are matched on whole seconds, see `pull_one`.
                let date = if b.local { whole_seconds(f.modified_ms) } else { f.modified_ms };
                Some(part_path_for(&resolve_safe_path(root, &f.rel).ok()?, &b.peer_fp, f.size, date))
            })
            .collect()
        });
        parts.unwrap_or_default()
    }

    /// Remove the partial files of a cancelled download.
    fn drop_partials(&self, id: &str) {
        let root = PathBuf::from(&lock(&self.cfg).download_dir);
        for p in self.partials_of(id, &root) {
            // The one being written right now is removed by its writer.
            if !self.locks.is_locked(&p) {
                let _ = std::fs::remove_file(p);
            }
        }
    }

    /// Pause or cancel here and tell the other computer.
    pub async fn stop(&self, id: &str, cancel: bool) -> Result<()> {
        let info = self.store.get(id, |b| (b.peer_id.clone(), b.wire_id.clone(), b.direction));
        let Some((peer, wire, direction)) = info else { return Ok(()) };
        // Releases before 0.3 only know single files.
        let file = self.store.get(id, |b| {
            let f = b.files.iter().find(|f| f.state == FileState::Active).map(|f| f.id.clone());
            f
        });
        self.stop_local(id, cancel, false);
        let Ok(t) = self.target(&peer) else { return Ok(()) };
        let handle = if t.proto >= 1 { Some(wire) } else { file.flatten() };
        let Some(handle) = handle else { return Ok(()) };
        let target = if direction == TransferDirection::Send { ControlTarget::Receiver } else { ControlTarget::Sender };
        let action = if cancel { ControlAction::Cancel } else { ControlAction::Pause };
        let tell = async { self.open(&t).await?.control(&handle, target, action).await };
        // Best effort: an unreachable computer finds out when it reconnects.
        let _ = tokio::time::timeout(Duration::from_secs(3), tell).await;
        Ok(())
    }

    /// Resume or retry on the same card, whichever computer drives the transfer.
    pub async fn resume(self: &Arc<Self>, id: &str) -> Result<()> {
        let gone = || WireLinkError::Protocol("That transfer is no longer in the list.".into());
        let (local, peer, wire, view) = self
            .store
            .get(id, |b| (b.local, b.peer_id.clone(), b.wire_id.clone(), b.state))
            .ok_or_else(gone)?;
        if local {
            return self.restart(id, true).await;
        }
        let t = self.target(&peer)?;
        if t.proto < 1 {
            // It has one job per file: continue the one that was stopped, and let the files in that
            // are waiting for this batch to go on.
            let first = self.store.get(id, |b| {
                let f = b.files.iter().find(|f| !matches!(f.state, FileState::Done | FileState::Skipped)).map(|f| f.id.clone());
                f
            });
            if let Some(job) = first.flatten() {
                let mut c = self.open(&t).await?;
                match c.control(&job, ControlTarget::Sender, ControlAction::Resume).await {
                    Err(e) if e.is_link() => return Err(e),
                    Err(e) => log::info!("The other computer did not resume that file: {e}"),
                    Ok(()) => {}
                }
            }
            self.store.unpause_old(id);
            return Ok(());
        }
        self.open(&t).await?.control(&wire, ControlTarget::Sender, ControlAction::Resume).await?;
        log::info!("Asked the other computer to resume (was {view:?})");
        Ok(())
    }

    /// Carry on with what was running when WireLink was closed.
    pub async fn continue_after_start(self: &Arc<Self>, ids: Vec<String>) {
        for id in ids {
            // Closing WireLink in the middle is an interruption too.
            let started = self.store.get(&id, |b| b.files.iter().any(|f| f.done_bytes > 0)).unwrap_or(false);
            if started {
                if self.store.get(&id, |b| b.direction) == Some(TransferDirection::Receive) && !lock(&self.cfg).auto_resume {
                    // It stays paused, with a note. The other computer has to hear that, or it
                    // would wait for us and offer no Resume.
                    let e = self.clone();
                    tokio::spawn(async move {
                        while e.store.get(&id, |b| b.state) == Some(BatchState::Paused) {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            let Some(peer) = e.store.get(&id, |b| b.peer_id.clone()) else { return };
                            if e.target(&peer).is_ok_and(|t| t.proven && !e.barred(t.shared)) {
                                return e.tell_paused(&id, &peer).await;
                            }
                        }
                    });
                    continue;
                }
                self.store.count_interruption(&id);
            }
            if let Err(e) = self.restart(&id, false).await {
                log::warn!("Could not continue a transfer: {e}");
            }
        }
    }

    async fn restart(self: &Arc<Self>, id: &str, asked: bool) -> Result<()> {
        // The old task may still be closing its connection; give it a moment.
        for _ in 0..50 {
            if self.store.rearm(id, asked) {
                self.start(id);
                return Ok(());
            }
            let over = self.store.get(id, |b| !(b.state.is_finished() || b.state == BatchState::Paused)).unwrap_or(true);
            if over {
                return Ok(()); // already running again
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(WireLinkError::Protocol("This transfer is still stopping. Try again in a moment.".into()))
    }

    /// The other computer asks us to continue a transfer that we drive.
    pub async fn resume_from_peer(self: &Arc<Self>, id: &str) -> Result<()> {
        let allowed = self.store.get(id, |b| {
            b.local
                && match b.state {
                    BatchState::Paused | BatchState::Failed | BatchState::Partial => true,
                    // What the person here cancelled stays cancelled.
                    BatchState::Cancelled | BatchState::Declined => b.stopped_by_peer || b.state == BatchState::Declined,
                    _ => true,
                }
        });
        if allowed != Some(true) {
            return Err(WireLinkError::Protocol("This transfer was cancelled there. Start it again from that computer.".into()));
        }
        self.restart(id, true).await
    }

    /// A batch that another computer drives has ended.
    pub fn finished(&self, id: &str) {
        self.store.finish(id, None);
    }

    /// Remember where "Show in folder" should go.
    pub fn saved(&self, id: &str, root: &Path, saved: &Path) {
        let (count, label) = self.store.get(id, |b| (b.file_count, b.label.clone())).unwrap_or((1, String::new()));
        let p = if count <= 1 { saved.to_path_buf() } else { crate::protocol::server::top_folder(root, &label) };
        self.store.set_saved(id, p.to_string_lossy().into());
    }

    // ---- driving a batch -----------------------------------------------------------------

    async fn run(self: &Arc<Self>, id: &str) {
        let Some(run) = self.store.begin_run(id) else { return };
        let run = Arc::new(run);
        let Some((peer, direction)) = self.store.get(id, |b| (b.peer_id.clone(), b.direction)) else { return };
        let mut interrupted = false;
        loop {
            let before = self.store.carried(id);
            let end = self.pass(&run, &peer, direction).await;
            if run.stopped() {
                if let End::Paused(note) = end {
                    // Another file stopped the batch first, without knowing why.
                    self.store.stop(id, false, true, Some(note));
                }
                self.store.requeue_active(id);
                if direction == TransferDirection::Receive && self.store.get(id, |b| b.state == BatchState::Cancelled) == Some(true) {
                    self.drop_partials(id);
                }
                return;
            }
            match end {
                End::AllDone => {
                    self.tell_done(id, &peer).await;
                    self.store.finish(id, None);
                    return;
                }
                End::Stopped => {
                    self.store.requeue_active(id);
                    return;
                }
                End::Final(state, note) => {
                    self.store.requeue_active(id);
                    self.store.end(id, state, note);
                    return;
                }
                End::Paused(note) => {
                    self.store.requeue_active(id);
                    self.store.stop(id, false, true, Some(note));
                    self.tell_paused(id, &peer).await;
                    return;
                }
                End::Lost(why) => {
                    self.store.requeue_active(id);
                    self.store.set_state(id, BatchState::WaitingForPeer, Some(why));
                    if self.store.carried(id) != before {
                        interrupted = true;
                        self.store.count_interruption(id);
                    }
                    let back = self.wait_for_peer(&run, &peer).await;
                    // For a send, the receiver decides this when the next file is announced.
                    if back && interrupted && direction == TransferDirection::Receive && !lock(&self.cfg).auto_resume {
                        self.store.stop(id, false, false, Some(INTERRUPTED.into()));
                        self.tell_paused(id, &peer).await;
                        return;
                    }
                }
            }
        }
    }

    /// Wait until the other computer answers again. False if there is another reason to go on.
    async fn wait_for_peer(&self, run: &Run, peer: &str) -> bool {
        let start = Instant::now();
        while !run.stopped() {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if start.elapsed() < RETRY_EVERY {
                continue;
            }
            match self.target(peer) {
                Ok(t) if self.barred(t.shared) => {}
                Ok(t) => {
                    if self.answers(peer, &t.ip, t.port).await {
                        return !run.stopped();
                    }
                }
                Err(WireLinkError::PeerNotFound(_)) => {}
                Err(_) => return false,
            }
        }
        false
    }

    /// Try a connection and remember the result, so that an address that stopped working makes room
    /// for another one at once.
    async fn answers(&self, peer: &str, ip: &str, port: u16) -> bool {
        let r = probe(ip, port).await;
        let changed = match lock(&self.peers).get_mut(peer).filter(|p| p.ip == ip && p.port == port) {
            Some(p) => std::mem::replace(&mut p.reachability, r) != r,
            None => false,
        };
        if changed {
            self.emit(AppEvent::Devices);
        }
        r == Reachability::Reachable
    }

    /// Ends when nothing moves any more and the other computer does not answer either.
    async fn watch(&self, peer: &str, shared: &Shared) {
        let traffic = || shared.traffic.load(Ordering::Relaxed);
        let (mut seen, mut since, mut silent) = (traffic(), Instant::now(), 0);
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let now = traffic();
            if now != seen {
                (seen, since, silent) = (now, Instant::now(), 0);
            }
            if since.elapsed() < STALLED {
                continue;
            }
            let used: HashSet<(String, u16)> = lock(&shared.via).values().cloned().collect();
            let mut alive = used.is_empty();
            for (ip, port) in used {
                alive = alive || self.answers(peer, &ip, port).await;
            }
            if alive {
                // Busy with something else, such as checking what it has. Look again later.
                (since, silent) = (Instant::now(), 0);
            } else {
                silent += 1;
            }
            // Once can be a hiccup of the Wi-Fi.
            if silent >= 2 && traffic() == seen {
                return;
            }
        }
    }

    /// This computer paused by itself; without this the other one would wait for a lost connection.
    async fn tell_paused(&self, id: &str, peer: &str) {
        let Ok(t) = self.target(peer) else { return };
        let Some((wire, dir)) = self.store.get(id, |b| (b.wire_id.clone(), b.direction)).filter(|_| t.proto >= 1) else { return };
        let to = if dir == TransferDirection::Send { ControlTarget::Receiver } else { ControlTarget::Sender };
        let tell = async { self.open(&t).await?.control(&wire, to, ControlAction::Pause).await };
        let _ = tokio::time::timeout(Duration::from_secs(3), tell).await;
    }

    /// Let the other side know nothing more is coming, so its card can close too.
    async fn tell_done(&self, id: &str, peer: &str) {
        let Ok(t) = self.target(peer) else { return };
        if t.proto < 1 {
            return;
        }
        let open = |b: &Batch| b.files.iter().filter(|f| !matches!(f.state, FileState::Done | FileState::Skipped)).count() as u32;
        let Some((wire, missing)) = self.store.get(id, |b| (b.wire_id.clone(), open(b))) else { return };
        let tell = async { self.open(&t).await?.batch_done(&wire, missing).await };
        let _ = tokio::time::timeout(Duration::from_secs(5), tell).await;
    }

    async fn pass(self: &Arc<Self>, run: &Arc<Run>, peer: &str, direction: TransferDirection) -> End {
        let id = run.id.clone();
        // Wait for a free slot, but let Pause and Cancel through.
        let _slot = loop {
            tokio::select! {
                p = self.batches.acquire() => break p,
                _ = tokio::time::sleep(Duration::from_millis(250)) => if run.stopped() { return End::Stopped },
            }
        };
        if self.store.get(&id, |b| b.planned) != Some(true) {
            self.store.set_state(&id, BatchState::Preparing, None);
            if let Err(e) = self.make_plan(run, peer, direction).await {
                return self.explain(e);
            }
            if run.stopped() {
                return End::Stopped;
            }
        }
        let t = match self.target(peer) {
            Ok(t) => t,
            Err(e) => return self.explain(e),
        };
        let open = self.store.get(&id, |b| b.files.iter().filter(|f| f.state == FileState::Queued).count()).unwrap_or(0);
        // This one has its own place already.
        let most = if self.batches.available_permits() == MAX_BATCHES - 1 { WORKERS_ALONE } else { WORKERS };
        let workers = if t.proto >= 1 { most.min(open) } else { 1.min(open) };
        let shared = Arc::new(Shared { big: Default::default(), halt: AtomicBool::new(false), via: Default::default(), traffic: t.traffic.clone() });
        let mut set = tokio::task::JoinSet::new();
        for nr in 0..workers {
            let (e, run, t, shared) = (self.clone(), run.clone(), t.clone(), shared.clone());
            set.spawn(async move {
                let end = e.work(&run, &t, direction, &shared, nr).await;
                lock(&shared.via).remove(&nr);
                if !matches!(end, End::AllDone) {
                    shared.halt.store(true, Ordering::Relaxed);
                }
                end
            });
        }
        let mut end = End::AllDone;
        let watch = self.watch(peer, &shared);
        tokio::pin!(watch);
        let mut gone = false;
        loop {
            let r = tokio::select! {
                r = set.join_next() => r,
                _ = &mut watch, if !gone => {
                    gone = true;
                    shared.halt.store(true, Ordering::Relaxed);
                    continue;
                }
            };
            let Some(r) = r else { break };
            match r {
                // The first real reason counts; the others only stopped because of it.
                Ok(e) if matches!(end, End::AllDone | End::Stopped) && !matches!(e, End::AllDone) => end = e,
                Ok(_) => {}
                Err(e) => end = End::Final(BatchState::Failed, format!("Something went wrong inside WireLink: {e}")),
            }
        }
        if gone && matches!(end, End::Stopped) && !run.stopped() {
            return End::Lost(format!("{} did not answer.", t.name));
        }
        end
    }

    fn explain(&self, e: WireLinkError) -> End {
        match e {
            WireLinkError::Cancelled => End::Stopped,
            e if e.is_link() => End::Lost(e.to_string()),
            WireLinkError::StoppedByPeer { cancel: true } => End::Final(BatchState::Cancelled, "Cancelled on the other computer.".into()),
            WireLinkError::StoppedByPeer { cancel: false } => End::Paused("Paused on the other computer.".into()),
            WireLinkError::OnHold(why) => End::Paused(why),
            WireLinkError::Declined(m) => End::Final(BatchState::Declined, m),
            e => End::Final(BatchState::Failed, e.friendly()),
        }
    }

    /// One worker: takes files off the list until it is empty, over one connection.
    async fn work(&self, run: &Arc<Run>, t: &Target, dir: TransferDirection, pass: &Shared, nr: usize) -> End {
        let id = run.id.as_str();
        let mut conn: Option<Conn> = None;
        let mut t = t.clone();
        let ended = || run.stopped() || pass.halt.load(Ordering::Relaxed);
        let no_cable = || End::Lost("Set to Wired. Waiting for a cable.".into());
        loop {
            if ended() {
                return End::Stopped;
            }
            lock(&pass.via).remove(&nr); // may wait for a turn now
            let (mut file, _turn) = match self.next(id, &pass.big).await {
                Some(n) => n,
                None => return End::AllDone,
            };
            // A cable was plugged in, or the address changed: this file goes the new way. Looked up
            // here because waiting for a turn can take long.
            if let Ok(mut now) = self.target(&t.device_id) {
                if now.proven && (&now.ip, now.port) != (&t.ip, t.port) {
                    now.traffic = t.traffic.clone();
                    (conn, t) = (None, now);
                }
            }
            let shared = t.shared;
            if self.barred(shared) {
                return no_cable();
            }
            lock(&pass.via).insert(nr, (t.ip.clone(), t.port));
            let stop = || ended() || self.barred(shared);
            let (mut fresh_try, mut changes) = (false, 0);
            let result = loop {
                let mut c = match conn.take() {
                    Some(c) => c,
                    None => {
                        match guarded(self.open(&t), &stop, Duration::MAX).await {
                            Ok(c) => c,
                            Err(_) if self.barred(shared) && !run.stopped() => return no_cable(),
                            Err(e) => return self.explain(e),
                        }
                    }
                };
                let reused = c.used > 0;
                let r = match dir {
                    TransferDirection::Send => self.push_one(&mut c, id, &file, &stop).await,
                    TransferDirection::Receive => self.pull_one(&mut c, id, &file, &stop).await,
                };
                match r {
                    Ok(p) => {
                        // Releases before 0.3 close after every request.
                        if c.proto >= 1 {
                            conn = Some(c);
                        }
                        break Ok(p);
                    }
                    // The other side may close a connection that sat idle; that is not a lost cable.
                    // Once bytes of this file moved, it was not idle.
                    Err(e) if e.is_link() && reused && !fresh_try && !stop()
                        && self.store.file(id, &file.id).is_some_and(|f| f.done_bytes <= file.done_bytes) => fresh_try = true,
                    // Saved again during the copy: start over with the new contents. Many programs
                    // empty the file first, so give them a moment to finish.
                    Err(WireLinkError::Changed) if changes < 5 && !stop() => {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        changes += 1;
                        file = self.store.file(id, &file.id).unwrap_or(file);
                    }
                    Err(e) => break Err(e),
                }
            };
            match result {
                Err(_) if self.barred(shared) && !run.stopped() => return no_cable(),
                Ok(Pushed::Done) => {}
                Ok(Pushed::Skipped) => self.store.edit_file(id, &file.id, |f| f.state = FileState::Skipped),
                Ok(Pushed::NoAnswer) => return End::Paused(format!("Nobody answered on {}. Resume to ask again.", t.name)),
                Err(e) if e.is_link() => {
                    let mut hopeless = false;
                    let before = file.done_bytes;
                    self.store.edit_file(id, &file.id, |f| {
                        f.tries = if f.done_bytes > before { 0 } else { f.tries + 1 };
                        hopeless = f.tries >= MAX_TRIES;
                    });
                    // Only blame the file if the other computer can still be reached.
                    if hopeless && self.open(&t).await.is_ok() {
                        self.store.file_failed(id, &file.id, e.to_string());
                        continue;
                    }
                    return self.explain(e);
                }
                Err(e @ (WireLinkError::Cancelled | WireLinkError::StoppedByPeer { .. } | WireLinkError::Declined(_) | WireLinkError::Tls(_))) => {
                    return match e {
                        WireLinkError::StoppedByPeer { cancel } => {
                            self.store.stop(id, cancel, true, None);
                            End::Stopped
                        }
                        WireLinkError::Declined(_) => End::Final(BatchState::Declined, format!("{} did not accept this.", t.name)),
                        e => self.explain(e),
                    }
                }
                Err(WireLinkError::OnHold(why)) => return End::Paused(why),
                Err(e) if e.is_disk_full() && dir == TransferDirection::Receive => {
                    return End::Paused("The disk is full. Free some space, then resume.".into());
                }
                Err(_) if self.drive_is_gone(id, &file, dir) => {
                    return End::Paused("The drive with these files is not connected. Connect it, then resume.".into());
                }
                // A problem with this one file: note it and carry on with the rest.
                Err(e) => self.store.file_failed(id, &file.id, e.friendly()),
            }
        }
    }

    /// The next file, and the turn that a big one needs. While somebody else has the turn, this takes
    /// a small file, so those do not wait behind the big ones.
    async fn next<'a>(&self, id: &str, big: &'a tokio::sync::Mutex<()>) -> Option<(FileItem, Option<tokio::sync::MutexGuard<'a, ()>>)> {
        let turn = match big.try_lock() {
            Ok(t) => t,
            Err(_) => match self.store.next_file(id, Some(BIG_FILE)) {
                Some(f) => return Some((f, None)),
                None => big.lock().await,
            },
        };
        let file = self.store.next_file(id, None)?;
        let turn = (file.size >= BIG_FILE).then_some(turn);
        Some((file, turn))
    }

    /// Not just one file missing, but everything around it.
    fn drive_is_gone(&self, id: &str, file: &FileItem, dir: TransferDirection) -> bool {
        if dir == TransferDirection::Receive {
            return !Path::new(&lock(&self.cfg).download_dir).is_dir();
        }
        let root = self.store.get(id, |b| b.roots.iter().map(|r| PathBuf::from(&r.path)).find(|r| Path::new(&file.source).starts_with(r)));
        root.flatten().is_some_and(|r| !r.parent().unwrap_or(&r).exists())
    }

    async fn push_one(&self, c: &mut Conn, id: &str, file: &FileItem, stop: &impl Fn() -> bool) -> Result<Pushed> {
        // Once it was accepted, silence rather means a lost connection. `watch` finds that out first.
        let asking = |waited: Duration| {
            let ask = waited > Duration::from_secs(12) || !self.store.under_way(id);
            if ask {
                self.store.set_state(id, BatchState::AwaitingApproval, None);
            }
            ask
        };
        let info = self.store.get(id, Batch::info).ok_or(WireLinkError::Cancelled)?;
        if file.is_dir {
            if c.proto < 1 {
                return Err(WireLinkError::Protocol("Empty folders need WireLink 0.3 or newer on the other computer.".into()));
            }
            let r = c.push_dir(&file.rel, &file.id, info, stop, asking).await?;
            if r == Pushed::Done {
                self.store.set_state(id, BatchState::Active, None);
                self.store.file_done(id, &file.id, None);
            }
            return Ok(r);
        }
        // Look again: the file may have changed since the folder was read.
        let path = Path::new(&file.source);
        let m = std::fs::File::open(path).and_then(|f| f.metadata())?;
        let (size, meta) = (m.len(), read_meta(&m));
        self.store.edit_file(id, &file.id, |f| {
            f.size = size;
            f.modified_ms = meta.modified_ms;
        });
        let mut last = 0;
        let progress = |n: u64, moved: bool| {
            if last == 0 {
                self.store.set_state(id, BatchState::Active, None);
            }
            self.store.progress(id, &file.id, n, if moved { n - last } else { 0 });
            last = n;
        };
        let req = PushRequest { path, rel: &file.rel, file_id: &file.id, size, meta, batch: info };
        let r = c.push(req, progress, stop, asking).await?;
        if r == Pushed::Done {
            self.store.file_done(id, &file.id, None);
        }
        Ok(r)
    }

    async fn pull_one(&self, c: &mut Conn, id: &str, file: &FileItem, stop: &impl Fn() -> bool) -> Result<Pushed> {
        self.store.set_state(id, BatchState::Active, None);
        let info = self.store.get(id, Batch::info).ok_or(WireLinkError::Cancelled)?;
        let (peer_id, fp) = self.store.get(id, |b| (b.peer_id.clone(), b.peer_fp.clone())).ok_or(WireLinkError::Cancelled)?;
        let (root, policy, mark) = {
            let c = lock(&self.cfg);
            (PathBuf::from(&c.download_dir), c.duplicate_policy, c.device(&peer_id).mark_downloads)
        };
        make_dir(&root).map_err(|_| WireLinkError::OnHold("Your download folder is not available. Connect its drive, then resume.".into()))?;
        let final_path = resolve_safe_path(&root, &file.rel)?;
        if file.is_dir {
            std::fs::create_dir_all(&final_path)?;
            self.store.file_done(id, &file.id, Some(final_path.to_string_lossy().into()));
            return Ok(Pushed::Done);
        }
        if let Some(parent) = final_path.parent() {
            make_dir(parent)?;
        }
        let seconds = whole_seconds;
        let (size, date) = (file.size, seconds(file.modified_ms));
        let part = part_path_for(&final_path, &fp, size, date);
        let _writing = self.locks.acquire(&part, Duration::from_secs(5)).await?;
        if policy == DuplicatePolicy::Skip && final_path.exists() && !part.exists() {
            return Ok(Pushed::Skipped);
        }
        let have = std::fs::metadata(&part).map(|m| m.len()).ok().filter(|&n| n <= size).unwrap_or(0);
        let s = c.pull_start(&file.source, have, info, &file.id, stop).await?;
        let now = seconds(s.meta.modified_ms).or(date);
        if s.total != size || now != date || s.start != have {
            // It changed since it was listed: start over with the new size and date.
            let _ = std::fs::remove_file(&part);
            self.store.edit_file(id, &file.id, |f| {
                f.size = s.total;
                f.modified_ms = now;
                f.done_bytes = 0;
            });
            // The next try uses the partial file that belongs to the new size and date.
            return Err(WireLinkError::Changed);
        }
        if let Some(need) = lacks_space(&root, s.total - s.start) {
            return Err(WireLinkError::OnHold(format!("Not enough free space: {need}. Free some space, then resume.")));
        }
        let saved = if have == 0 && size <= SMALL_FILE {
            let data = c.pull_small(&s, stop).await?;
            self.store.progress(id, &file.id, size, size);
            store_small(data, part.clone(), final_path, policy, s.meta, mark, self.saving.clone()).await?
        } else {
            let mut last = s.start;
            let progress = |n: u64, moved: bool| {
                self.store.progress(id, &file.id, n, if moved { n - last } else { 0 });
                last = n;
            };
            c.pull_data(&part, &s, progress, stop).await?;
            store_received(part.clone(), final_path, policy, s.meta, mark).await?
        };
        let Some(saved) = saved else {
            let _ = std::fs::remove_file(&part);
            return Ok(Pushed::Skipped);
        };
        self.saved(id, &root, &saved);
        self.store.file_done(id, &file.id, Some(saved.to_string_lossy().into()));
        Ok(Pushed::Done)
    }

    async fn make_plan(self: &Arc<Self>, run: &Arc<Run>, peer: &str, direction: TransferDirection) -> Result<()> {
        let id = run.id.clone();
        let (roots, dest) = self.store.get(&id, |b| (b.roots.clone(), b.dest.clone())).ok_or(WireLinkError::Cancelled)?;
        let (files, problems) = match direction {
            TransferDirection::Send => {
                let (e, r, id2) = (self.clone(), run.clone(), id.clone());
                let p = tokio::task::spawn_blocking(move || {
                    plan::plan_send(&roots, &dest, |n, b| e.store.plan_progress(&id2, n, b), || r.stopped())
                })
                .await
                .map_err(|e| WireLinkError::Protocol(format!("Could not read the folder: {e}")))?;
                (p.files, p.problems)
            }
            TransferDirection::Receive => self.plan_download(run, peer, roots).await?,
        };
        if run.stopped() {
            return Err(WireLinkError::Cancelled);
        }
        if files.is_empty() && self.store.get(&id, |b| b.files.is_empty()) != Some(false) {
            return Err(WireLinkError::Protocol(problems.first().cloned().unwrap_or_else(|| "There is nothing to copy.".into())));
        }
        self.store.set_plan(&id, files, problems);
        Ok(())
    }

    /// Walk the chosen remote folders. Paths are built here from plain names, so the other side
    /// cannot point anywhere else or send us in circles.
    async fn plan_download(&self, run: &Arc<Run>, peer: &str, roots: Vec<Root>) -> Result<(Vec<FileItem>, Vec<String>)> {
        let (mut files, mut problems) = (Vec::new(), Vec::new());
        let (mut used, mut bytes) = (HashSet::new(), 0u64);
        let mut conn: Option<Conn> = None;
        // (remote path, local path, depth)
        let mut stack: Vec<(String, String, usize)> = Vec::new();
        for r in roots.into_iter().rev() {
            let name = r.path.rsplit('/').next().unwrap_or(&r.path).to_string();
            // Made safe first: names that differ on Linux can be the same file here.
            let rel = plan::unique(&mut used, sanitize_component(&name));
            if r.is_dir {
                stack.push((r.path, rel, 0));
            } else {
                let mut f = FileItem::new(rel, r.path, r.size);
                f.modified_ms = r.modified_ms;
                bytes += r.size;
                files.push(f);
            }
        }
        while let Some((remote, local, depth)) = stack.pop() {
            if run.stopped() {
                return Err(WireLinkError::Cancelled);
            }
            let mut c = match conn.take() {
                Some(c) => c,
                None => self.connect(peer).await?,
            };
            let entries = match c.browse(&remote).await {
                Ok(v) => v,
                Err(e) if e.is_link() && c.used > 1 => {
                    stack.push((remote, local, depth));
                    continue;
                }
                Err(e) if e.is_link() => return Err(e),
                Err(e) => {
                    problems.push(format!("{remote}: {}", e.friendly()));
                    continue;
                }
            };
            if c.proto >= 1 {
                conn = Some(c);
            }
            if entries.is_empty() {
                let mut d = FileItem::new(local, remote, 0);
                d.is_dir = true;
                files.push(d);
                continue;
            }
            for x in entries {
                if x.name.is_empty() || x.name == "." || x.name == ".." || x.name.contains('/') {
                    continue;
                }
                let (from, to) = (plan::join(&remote, &x.name), plan::join(&local, &sanitize_component(&x.name)));
                if x.is_dir {
                    if depth >= 64 {
                        problems.push(format!("{from}: too many nested folders"));
                    } else {
                        stack.push((from, to, depth + 1));
                    }
                } else {
                    let mut f = FileItem::new(plan::unique(&mut used, to), from, x.size);
                    f.modified_ms = (x.modified_epoch > 0).then_some(x.modified_epoch as i64 * 1000);
                    bytes = bytes.saturating_add(x.size);
                    files.push(f);
                }
            }
            if files.len() + stack.len() > MAX_REMOTE_ITEMS {
                return Err(WireLinkError::Protocol("This folder has too many items. Download its subfolders one by one.".into()));
            }
            self.store.plan_progress(&run.id, files.len() as u32, bytes);
        }
        Ok((files, problems))
    }
}
