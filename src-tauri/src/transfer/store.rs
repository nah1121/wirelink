//! The list of transfers. One send or download is one *batch*, however many files it holds, so
//! the interface shows one card and people pause, resume or cancel the whole thing at once.

use crate::config::{lock, write_atomic};
use crate::error::{Result, WireLinkError};
use crate::network::discovery::now_epoch;
use crate::protocol::frames::BatchInfo;
use crate::transfer::eta::{Costs, Eta};
use crate::transfer::history::History;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferDirection {
    Send,
    Receive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchState {
    /// Reading the folder contents.
    Preparing,
    /// Waiting for its turn.
    Queued,
    /// Waiting for the user on the other PC to accept.
    AwaitingApproval,
    Active,
    /// The cable or the other PC is gone; continues by itself.
    WaitingForPeer,
    Paused,
    Completed,
    /// Finished, but some files could not be copied.
    Partial,
    Failed,
    Cancelled,
    Declined,
}

impl BatchState {
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Completed | Self::Partial | Self::Failed | Self::Cancelled | Self::Declined)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileState {
    Queued,
    Active,
    Done,
    Failed,
    /// Already there, and the setting is to skip files that exist.
    Skipped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileItem {
    pub id: String,
    /// Destination path below the receiving folder, with `/`.
    pub rel: String,
    /// Where it is read from: a local path for sends, a path in the shared folder for downloads.
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub is_dir: bool,
    pub size: u64,
    #[serde(default)]
    pub modified_ms: Option<i64>,
    pub state: FileState,
    #[serde(default)]
    pub done_bytes: u64,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub saved_path: Option<String>,
    /// Connection losses in a row without progress on this file.
    #[serde(skip)]
    pub tries: u8,
}

impl FileItem {
    pub fn new(rel: String, source: String, size: u64) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            rel,
            source,
            is_dir: false,
            size,
            modified_ms: None,
            state: FileState::Queued,
            done_bytes: 0,
            error: None,
            saved_path: None,
            tries: 0,
        }
    }
}

/// Something the user picked to send or download.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Root {
    pub path: String,
    #[serde(default)]
    pub is_dir: bool,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub modified_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Batch {
    pub id: String,
    /// The id both computers use for this batch.
    pub wire_id: String,
    /// True when this computer drives the transfer.
    pub local: bool,
    pub direction: TransferDirection,
    pub peer_id: String,
    pub peer_fp: String,
    pub peer_name: String,
    pub label: String,
    pub roots: Vec<Root>,
    /// Folder on the receiving side that everything goes into.
    #[serde(default)]
    pub dest: String,
    /// False until the folder contents were read completely.
    pub planned: bool,
    pub files: Vec<FileItem>,
    pub file_count: u32,
    pub total_bytes: u64,
    pub attempt: u32,
    /// See `BatchInfo`.
    #[serde(default)]
    pub interruptions: u32,
    pub state: BatchState,
    #[serde(default)]
    pub note: Option<String>,
    /// The last pause or cancel came from the other computer.
    #[serde(default)]
    pub stopped_by_peer: bool,
    /// Items that could not be read when the folder was scanned.
    #[serde(default)]
    pub problems: Vec<String>,
    #[serde(default)]
    pub saved_path: Option<String>,
    pub created_epoch: u64,
    #[serde(default)]
    pub finished_epoch: u64,
    /// Sent by a release before 0.3, which does not say when it is done.
    #[serde(default)]
    pub old_sender: bool,
    #[serde(skip)]
    rt: Runtime,
}

#[derive(Debug, Clone, Default)]
struct Runtime {
    index: HashMap<String, usize>,
    next: usize,
    /// The same, but for a worker that leaves big files alone.
    next_small: usize,
    done: u32,
    failed: u32,
    skipped: u32,
    bytes: u64,
    /// Sum of all file sizes on the list.
    listed: u64,
    moved: u64,
    /// Like `moved`, but never set back while the batch runs.
    carried: u64,
    speed: f64,
    eta: Eta,
    /// Seconds left, and how many files were settled when that was worked out.
    left: Option<u64>,
    counted: u32,
    current: String,
    /// Live tasks working on this batch.
    active: u32,
    stop: Arc<AtomicBool>,
    last_activity: Option<Instant>,
    /// Incoming connections by file id, each with its own stop signal (`FILE_*`).
    sessions: HashMap<String, Arc<AtomicU8>>,
    /// The question whose yes was applied last.
    answered: Option<String>,
    save_due: bool,
    save_now: bool,
    last_save: Option<Instant>,
}

/// What the interface needs to draw one card.
#[derive(Debug, Clone, Serialize)]
pub struct BatchView {
    pub id: String,
    pub direction: TransferDirection,
    pub local: bool,
    pub peer_id: String,
    pub peer_name: String,
    pub label: String,
    pub state: BatchState,
    pub note: Option<String>,
    pub stopped_by_peer: bool,
    pub file_count: u32,
    pub files_done: u32,
    pub files_failed: u32,
    pub files_skipped: u32,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub speed: u64,
    pub eta_secs: Option<u64>,
    pub current_file: String,
    pub problems: Vec<String>,
    pub problem_count: u32,
    pub saved_path: Option<String>,
    pub created_epoch: u64,
    pub finished_epoch: u64,
    pub can_pause: bool,
    pub can_resume: bool,
    pub can_retry: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FilesPage {
    pub total: usize,
    pub files: Vec<FileItem>,
}

/// Finished cards kept on screen; the full log lives in the history.
const KEEP_FINISHED: usize = 50;
/// How much a batch may grow past what was accepted (files change while they wait).
pub const SIZE_SLACK: u64 = 64 * 1024 * 1024;
/// Open downloads by one computer that nothing is moving on; older ones leave the list.
const MAX_IDLE_SERVED: usize = 20;
/// When a release before 0.3 has sent nothing for this long, the rest was stopped over there.
const OLD_SENDER_QUIET: Duration = Duration::from_secs(5 * 60);

/// Why a single incoming file stops while its batch goes on.
/// The sender opened a new connection for it.
pub const FILE_REPLACED: u8 = 1;
/// A release before 0.3 paused or cancelled just this file.
pub const FILE_PAUSED: u8 = 2;
pub const FILE_CANCELLED: u8 = 3;

impl Batch {
    pub fn new(direction: TransferDirection, peer: (String, String, String), label: String, roots: Vec<Root>, dest: String) -> Self {
        let id = uuid::Uuid::new_v4().to_string();
        Self {
            wire_id: id.clone(),
            id,
            local: true,
            direction,
            peer_id: peer.0,
            peer_fp: peer.1,
            peer_name: peer.2,
            label,
            roots,
            dest,
            planned: false,
            files: Vec::new(),
            file_count: 0,
            total_bytes: 0,
            attempt: 0,
            interruptions: 0,
            state: BatchState::Preparing,
            note: None,
            stopped_by_peer: false,
            problems: Vec::new(),
            saved_path: None,
            created_epoch: now_epoch(),
            finished_epoch: 0,
            old_sender: false,
            rt: Runtime::default(),
        }
    }

    /// Did a person on the other side press Resume or Retry since this batch was stopped?
    /// Releases before 0.3 announce a retry as a new batch.
    fn restarted_by(&self, info: &BatchInfo) -> bool {
        info.attempt > self.attempt || info.id != self.wire_id
    }

    /// The other side started a new attempt: files that failed before are expected again.
    fn follow_attempt(&mut self, info: &BatchInfo) {
        if info.attempt <= self.attempt {
            return;
        }
        self.attempt = info.attempt;
        // Releases before 0.3 retry single files, always under a new batch id.
        if info.id == self.wire_id {
            for i in 0..self.files.len() {
                if self.files[i].state == FileState::Failed {
                    self.edit(i, |f| f.state = FileState::Queued);
                }
            }
        }
    }

    pub fn info(&self) -> BatchInfo {
        BatchInfo {
            id: self.wire_id.clone(),
            label: self.label.clone(),
            file_count: self.file_count,
            total_bytes: self.total_bytes,
            attempt: self.attempt,
            interruptions: self.interruptions,
        }
    }

    /// Rebuild counters and the id index, e.g. after loading from disk.
    fn reindex(&mut self) {
        let (stop, active, carried) = (self.rt.stop.clone(), self.rt.active, self.rt.carried);
        self.rt = Runtime { stop, active, carried, ..Runtime::default() };
        for i in 0..self.files.len() {
            self.rt.index.insert(self.files[i].id.clone(), i);
            self.count(i, true);
        }
    }

    fn count(&mut self, i: usize, add: bool) {
        let f = &self.files[i];
        let slot = match f.state {
            FileState::Done => Some(&mut self.rt.done),
            FileState::Failed => Some(&mut self.rt.failed),
            FileState::Skipped => Some(&mut self.rt.skipped),
            _ => None,
        };
        if let Some(s) = slot {
            *s = if add { *s + 1 } else { *s - 1 };
        }
        let b = if matches!(f.state, FileState::Done | FileState::Skipped) { f.size } else { f.done_bytes.min(f.size) };
        let size = f.size;
        self.rt.bytes = if add { self.rt.bytes.saturating_add(b) } else { self.rt.bytes.saturating_sub(b) };
        self.rt.listed = if add { self.rt.listed.saturating_add(size) } else { self.rt.listed.saturating_sub(size) };
    }

    fn edit(&mut self, i: usize, f: impl FnOnce(&mut FileItem)) {
        self.count(i, false);
        f(&mut self.files[i]);
        self.count(i, true);
        self.rt.save_due = true;
    }

    fn push(&mut self, item: FileItem) -> usize {
        let i = self.files.len();
        self.rt.index.insert(item.id.clone(), i);
        self.files.push(item);
        self.count(i, true);
        i
    }

    fn set_state(&mut self, s: BatchState) {
        if self.state != s {
            self.state = s;
            self.rt.save_now = true;
        }
        if s != BatchState::Active {
            self.rt.speed = 0.0;
            self.rt.moved = 0;
            self.rt.eta = Eta::default();
            self.rt.left = None;
        }
    }

    /// Is this file within what the user accepted?
    fn fits(&self, file_id: &str, rel: &str, size: u64) -> bool {
        let known = self.rt.index.get(file_id).copied();
        if known.is_some_and(|i| self.files[i].rel != rel) {
            return false;
        }
        let used = self.rt.listed.saturating_sub(known.map_or(0, |i| self.files[i].size));
        let allowed = self.total_bytes.saturating_add(self.total_bytes / 10).saturating_add(SIZE_SLACK);
        (known.is_some() || (self.files.len() as u32) < self.file_count) && used.saturating_add(size) <= allowed
    }

    fn settled(&self) -> u32 {
        self.rt.done + self.rt.skipped
    }

    fn view(&self) -> BatchView {
        use BatchState::*;
        let total = self.total_bytes.max(self.rt.bytes);
        let speed = self.rt.speed as u64;
        BatchView {
            id: self.id.clone(),
            direction: self.direction,
            local: self.local,
            peer_id: self.peer_id.clone(),
            peer_name: self.peer_name.clone(),
            label: self.label.clone(),
            state: self.state,
            note: self.note.clone(),
            stopped_by_peer: self.stopped_by_peer,
            file_count: self.file_count.max(self.files.len() as u32),
            files_done: self.rt.done,
            files_failed: self.rt.failed,
            files_skipped: self.rt.skipped,
            total_bytes: total,
            done_bytes: self.rt.bytes,
            speed,
            eta_secs: self.rt.left.filter(|_| self.state == Active),
            current_file: self.rt.current.clone(),
            problems: self.problems.iter().take(50).cloned().collect(),
            problem_count: self.problems.len() as u32,
            saved_path: self.saved_path.clone(),
            created_epoch: self.created_epoch,
            finished_epoch: self.finished_epoch,
            can_pause: matches!(self.state, Queued | AwaitingApproval | Active | WaitingForPeer),
            can_resume: self.state == Paused,
            // A batch the other side cancelled itself can only be restarted over there.
            can_retry: match self.state {
                Partial | Failed | Declined => true,
                Cancelled => self.local || !self.stopped_by_peer,
                _ => false,
            },
        }
    }
}

#[derive(Default)]
struct Inner {
    /// Oldest first.
    batches: Vec<Batch>,
    /// How long things took with each computer lately.
    costs: HashMap<String, Costs>,
}

impl Inner {
    fn get(&mut self, id: &str) -> Option<&mut Batch> {
        self.batches.iter_mut().find(|b| b.id == id)
    }

    /// Old finished cards leave the screen; unfinished and partly failed ones never do.
    fn prune(&mut self) {
        let old = |b: &Batch| b.state.is_finished() && b.state != BatchState::Partial && b.rt.active == 0;
        let mut extra = self.batches.iter().filter(|b| old(b)).count().saturating_sub(KEEP_FINISHED);
        self.batches.retain(|b| {
            let drop = extra > 0 && old(b);
            extra -= usize::from(drop);
            !drop
        });
    }
}

#[derive(Clone, Default)]
pub struct Store {
    inner: Arc<Mutex<Inner>>,
    dirty: Arc<AtomicBool>,
    history: Option<History>,
    dir: Option<PathBuf>,
}

/// One task working on a batch. Dropping it frees the batch for a restart.
pub struct Run {
    store: Store,
    pub id: String,
    stop: Arc<AtomicBool>,
    file: Option<(String, Arc<AtomicU8>)>,
}

impl Run {
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed) || self.file_stop() != 0
    }

    /// One of the `FILE_*` reasons, or 0.
    pub fn file_stop(&self) -> u8 {
        self.file.as_ref().map_or(0, |(_, s)| s.load(Ordering::Relaxed))
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.store.with(&self.id, |b| {
            b.rt.active = b.rt.active.saturating_sub(1);
            if let Some((id, mine)) = &self.file {
                if b.rt.sessions.get(id).is_some_and(|s| Arc::ptr_eq(s, mine)) {
                    b.rt.sessions.remove(id);
                }
            }
            b.rt.last_activity = Some(Instant::now());
        });
    }
}

/// What to do with a file another computer wants to send.
#[derive(Debug, PartialEq, Eq)]
pub enum Admission {
    /// Accepted earlier; carry on.
    Go,
    /// New, or more than what was accepted: ask the user.
    Ask,
    /// This file already arrived; the sender only missed the reply.
    AlreadyHere,
    Stopped { cancel: bool },
    /// Reuses the id of another file.
    Refused,
}

impl Store {
    pub fn new(history: Option<History>, dir: Option<PathBuf>) -> Self {
        Self { history, dir, ..Self::default() }
    }

    /// Bring back unfinished transfers from the last session, paused. Returns the ones that this
    /// computer drives and nobody had paused, so they can carry on.
    pub fn restore(&self) -> Vec<String> {
        let Some(dir) = &self.dir else { return Vec::new() };
        let mut go_on = Vec::new();
        let mut found: Vec<Batch> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok())
            .collect();
        found.sort_by_key(|b| b.created_epoch);
        for b in &mut found {
            for f in &mut b.files {
                if f.state == FileState::Active {
                    f.state = FileState::Queued;
                }
            }
            b.reindex();
            if b.state != BatchState::Paused {
                if b.local {
                    go_on.push(b.id.clone());
                }
                b.stopped_by_peer = false;
                if !b.local {
                    // The computer that drives it goes on by itself, so be ready for that.
                    b.state = BatchState::WaitingForPeer;
                    b.note = None;
                    continue;
                }
                b.note = Some("WireLink was closed. Resume to continue where it stopped.".into());
            }
            b.state = BatchState::Paused;
            b.rt.stop.store(true, Ordering::Relaxed);
        }
        lock(&self.inner).batches.extend(found);
        self.touch();
        go_on
    }

    fn touch(&self) {
        self.dirty.store(true, Ordering::Relaxed);
    }

    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::Relaxed)
    }

    fn with<R>(&self, id: &str, f: impl FnOnce(&mut Batch) -> R) -> Option<R> {
        let mut g = lock(&self.inner);
        let r = g.get(id).map(f);
        self.touch();
        r
    }

    pub fn add(&self, b: Batch) {
        let mut g = lock(&self.inner);
        g.batches.push(b);
        g.prune();
        drop(g);
        self.touch();
    }

    pub fn file(&self, id: &str, file_id: &str) -> Option<FileItem> {
        self.get(id, |b| b.rt.index.get(file_id).map(|&i| b.files[i].clone())).flatten()
    }

    pub fn get<R>(&self, id: &str, f: impl FnOnce(&Batch) -> R) -> Option<R> {
        lock(&self.inner).get(id).map(|b| f(b))
    }

    /// Newest first.
    pub fn views(&self) -> Vec<BatchView> {
        lock(&self.inner).batches.iter().rev().map(Batch::view).collect()
    }

    pub fn files(&self, id: &str, only_failed: bool, offset: usize, limit: usize) -> Option<FilesPage> {
        self.get(id, |b| {
            let wanted = |f: &&FileItem| !only_failed || f.state == FileState::Failed;
            FilesPage {
                total: b.files.iter().filter(wanted).count(),
                files: b.files.iter().filter(wanted).skip(offset).take(limit.min(500)).cloned().collect(),
            }
        })
    }

    /// Any transfer that is moving or about to. One that waits for its computer goes on after a restart.
    pub fn busy(&self) -> bool {
        use BatchState::*;
        lock(&self.inner)
            .batches
            .iter()
            .any(|b| matches!(b.state, Preparing | Queued | AwaitingApproval | Active))
    }

    pub fn moving(&self) -> bool {
        lock(&self.inner).batches.iter().any(|b| b.state == BatchState::Active)
    }

    /// The same things are already on their way to or from this computer.
    pub fn is_duplicate(&self, new: &Batch) -> bool {
        lock(&self.inner).batches.iter().any(|b| {
            b.local
                && !b.state.is_finished()
                && b.direction == new.direction
                && b.peer_id == new.peer_id
                && b.dest == new.dest
                && b.roots.iter().map(|r| &r.path).eq(new.roots.iter().map(|r| &r.path))
        })
    }

    /// Claim a batch for its single driver task.
    pub fn begin_run(&self, id: &str) -> Option<Run> {
        let mut g = lock(&self.inner);
        let b = g.get(id)?;
        if b.rt.active > 0 || b.rt.stop.load(Ordering::Relaxed) {
            return None;
        }
        b.rt.active = 1;
        Some(Run { store: self.clone(), id: id.into(), stop: b.rt.stop.clone(), file: None })
    }

    /// Also used when a folder is read again for a retry: what is on the list already stays there
    /// with its state, and only new items are added.
    pub fn set_plan(&self, id: &str, files: Vec<FileItem>, problems: Vec<String>) {
        self.with(id, |b| {
            let sources: HashSet<String> = b.files.iter().map(|f| f.source.clone()).collect();
            let mut names: HashSet<String> = b.files.iter().map(|f| f.rel.to_lowercase()).collect();
            let first = b.files.is_empty();
            for mut f in files {
                if !first {
                    if sources.contains(&f.source) {
                        continue;
                    }
                    f.rel = crate::transfer::plan::unique(&mut names, f.rel);
                }
                b.files.push(f);
            }
            b.reindex();
            b.file_count = b.files.len() as u32;
            b.total_bytes = b.files.iter().map(|f| f.size).sum();
            b.problems = problems;
            b.planned = true;
            b.rt.save_now = true;
        });
    }

    pub fn plan_progress(&self, id: &str, files: u32, bytes: u64) {
        self.with(id, |b| {
            b.file_count = files;
            b.total_bytes = bytes;
        });
    }

    /// Change the state of a running batch. A pause or cancel always wins.
    pub fn set_state(&self, id: &str, s: BatchState, note: Option<String>) {
        self.with(id, |b| {
            if !b.rt.stop.load(Ordering::Relaxed) && !b.state.is_finished() {
                b.set_state(s);
                b.note = note;
            }
        });
    }

    /// The next file to work on, marked as active. `below`: only files smaller than this.
    pub fn next_file(&self, id: &str, below: Option<u64>) -> Option<FileItem> {
        self.with(id, |b| {
            loop {
                let at = if below.is_some() { &mut b.rt.next_small } else { &mut b.rt.next };
                let i = *at;
                if i >= b.files.len() {
                    break;
                }
                *at += 1;
                if b.files[i].state == FileState::Queued && below.is_none_or(|most| b.files[i].size < most) {
                    b.edit(i, |f| f.state = FileState::Active);
                    if !b.files[i].is_dir {
                        b.rt.current = b.files[i].rel.clone();
                    }
                    return Some(b.files[i].clone());
                }
            }
            None
        })
        .flatten()
    }

    /// Give back every file that was started but not finished, e.g. after a lost connection.
    pub fn requeue_active(&self, id: &str) {
        self.with(id, |b| {
            for i in 0..b.files.len() {
                if b.files[i].state == FileState::Active {
                    b.edit(i, |f| f.state = FileState::Queued);
                }
            }
            (b.rt.next, b.rt.next_small) = (0, 0);
        });
    }

    pub fn edit_file(&self, id: &str, file_id: &str, f: impl FnOnce(&mut FileItem)) {
        self.with(id, |b| {
            if let Some(&i) = b.rt.index.get(file_id) {
                let before = b.files[i].size;
                b.edit(i, f);
                b.total_bytes = (b.total_bytes + b.files[i].size).saturating_sub(before);
            }
        });
    }

    /// `bytes` of the file are across, `moved` of them since the last call.
    pub fn progress(&self, id: &str, file_id: &str, bytes: u64, moved: u64) {
        self.with(id, |b| {
            if let Some(&i) = b.rt.index.get(file_id) {
                b.edit(i, |f| f.done_bytes = bytes);
                b.rt.moved += moved;
                b.rt.carried += moved;
                b.rt.last_activity = Some(Instant::now());
            }
        });
    }

    pub fn file_done(&self, id: &str, file_id: &str, saved: Option<String>) {
        self.edit_file(id, file_id, |f| {
            f.state = FileState::Done;
            f.done_bytes = f.size;
            f.error = None;
            f.saved_path = saved;
        });
    }

    pub fn file_failed(&self, id: &str, file_id: &str, error: String) {
        self.edit_file(id, file_id, |f| {
            f.state = FileState::Failed;
            f.error = Some(error);
        });
    }

    /// The batch ended by itself (not by the user). Works out whether everything arrived.
    /// `undelivered`: how many files the computer that drives it could not deliver.
    pub fn finish(&self, id: &str, undelivered: Option<u32>) -> Option<BatchView> {
        let finished = self.with(id, |b| {
            // A pause can land when the last byte is already here. The computer that drives the
            // batch knows whether it is over.
            let paused = b.rt.stop.load(Ordering::Relaxed);
            if b.state.is_finished() || paused && (b.local || b.state != BatchState::Paused) {
                return None;
            }
            if paused {
                b.rt.stop = Arc::new(AtomicBool::new(false));
                b.stopped_by_peer = false;
            }
            if let (Some(n), false, TransferDirection::Receive) = (undelivered, b.local, b.direction) {
                // A retry can reach us after the card with the earlier files was cleared.
                b.file_count = b.settled().saturating_add(n).min(b.file_count);
                if n == 0 {
                    b.total_bytes = b.rt.listed;
                }
            }
            // Someone else's download: folders and files they skipped never came through here.
            if !b.local && b.direction == TransferDirection::Send {
                b.file_count = b.files.len() as u32;
                if undelivered == Some(0) {
                    // They can say that they have everything before the last file is ticked off here.
                    for i in 0..b.files.len() {
                        if b.files[i].state == FileState::Active {
                            b.edit(i, |f| {
                                f.state = FileState::Done;
                                f.done_bytes = f.size;
                            });
                        }
                    }
                }
            }
            let missing = (b.file_count.max(b.files.len() as u32)).saturating_sub(b.settled());
            let state = if missing == 0 && b.problems.is_empty() {
                BatchState::Completed
            } else if b.settled() == 0 && missing > 0 {
                BatchState::Failed
            } else {
                BatchState::Partial
            };
            b.note = match state {
                BatchState::Failed if b.files.len() == 1 => b.files[0].error.clone(),
                _ => None,
            };
            b.set_state(state);
            b.finished_epoch = now_epoch();
            Some(b.view())
        });
        let v = finished.flatten();
        self.log(v.clone());
        v
    }

    /// End a batch with a final state and a reason, e.g. declined or no longer paired.
    pub fn end(&self, id: &str, state: BatchState, note: String) {
        let finished = self.with(id, |b| {
            if b.state.is_finished() || b.rt.stop.load(Ordering::Relaxed) {
                return None;
            }
            b.set_state(state);
            b.note = Some(note);
            b.finished_epoch = now_epoch();
            Some(b.view())
        });
        self.log(finished.flatten());
    }

    fn log(&self, b: Option<BatchView>) {
        if let (Some(h), Some(b)) = (&self.history, b) {
            h.record_batch(&b);
        }
    }

    /// Pause or cancel. Returns false if it is already over.
    pub fn stop(&self, id: &str, cancel: bool, by_peer: bool, note: Option<String>) -> bool {
        let ended = self.with(id, |b| {
            if b.state == BatchState::Paused && !cancel && b.note.is_none() && b.stopped_by_peer && by_peer {
                b.note = note; // several files stop at once, and only one of them knows the reason
                return None;
            }
            if b.state.is_finished() || (b.state == BatchState::Paused && !cancel) {
                return None;
            }
            b.rt.stop.store(true, Ordering::Relaxed);
            b.stopped_by_peer = by_peer;
            b.note = note;
            b.set_state(if cancel { BatchState::Cancelled } else { BatchState::Paused });
            if cancel {
                b.finished_epoch = now_epoch();
            }
            Some(cancel.then(|| b.view()))
        });
        match ended.flatten() {
            Some(done) => {
                self.log(done);
                true
            }
            None => false,
        }
    }

    pub fn is_idle(&self, id: &str) -> bool {
        self.get(id, |b| b.rt.active == 0).unwrap_or(true)
    }

    /// Get a stopped or failed batch ready to run again on the same card. False while the old task
    /// is still winding down. `asked`: a person wants it, which also overrules a pause or cancel on
    /// the other computer; carrying on after a start does not.
    pub fn rearm(&self, id: &str, asked: bool) -> bool {
        self.with(id, |b| {
            if b.rt.active > 0 || !(b.state.is_finished() || b.state == BatchState::Paused) {
                return false;
            }
            b.rt.stop = Arc::new(AtomicBool::new(false));
            for i in 0..b.files.len() {
                if matches!(b.files[i].state, FileState::Failed | FileState::Active) {
                    b.edit(i, |f| {
                        f.state = FileState::Queued;
                        f.error = None;
                        f.tries = 0;
                    });
                }
            }
            // Look again at folders and files that could not be read.
            if b.local && !b.problems.is_empty() {
                b.planned = false;
            }
            (b.rt.next, b.rt.next_small) = (0, 0);
            b.attempt += u32::from(asked);
            b.note = None;
            b.stopped_by_peer = false;
            b.finished_epoch = 0;
            b.set_state(if b.planned { BatchState::Queued } else { BatchState::Preparing });
            true
        })
        .unwrap_or(false)
    }

    pub fn find_wire(&self, fp: &str, wire_id: &str) -> Option<String> {
        lock(&self.inner)
            .batches
            .iter()
            .rev()
            .find(|b| {
                b.peer_fp.eq_ignore_ascii_case(fp) && (b.wire_id == wire_id || b.rt.index.contains_key(wire_id))
            })
            .map(|b| b.id.clone())
    }

    /// Changes whenever bytes moved.
    pub fn carried(&self, id: &str) -> u64 {
        self.get(id, |b| b.rt.carried).unwrap_or(0)
    }

    /// Something of this batch is across, so it was accepted.
    pub fn under_way(&self, id: &str) -> bool {
        self.get(id, |b| b.rt.bytes > 0 || b.settled() > 0).unwrap_or(false)
    }

    pub fn count_interruption(&self, id: &str) {
        self.with(id, |b| {
            b.interruptions += 1;
            b.rt.save_now = true;
        });
    }

    /// The sender comes back after a lost connection. True if a person has to press Resume first;
    /// `auto`: nobody has to.
    pub fn must_ask_to_go_on(&self, id: &str, info: &BatchInfo, auto: bool) -> bool {
        self.with(id, |b| {
            if info.interruptions <= b.interruptions {
                return false;
            }
            if auto || b.restarted_by(info) {
                b.interruptions = info.interruptions;
                return false;
            }
            // Stopped already, or only the last answer got lost.
            !(b.state == BatchState::Paused || b.state.is_finished() || b.settled() >= b.file_count)
        })
        .unwrap_or(false)
    }

    /// Check an incoming file against what the user accepted for this batch.
    pub fn admit(&self, id: &str, info: &BatchInfo, file_id: &str, rel: &str, size: u64, modified_ms: Option<i64>) -> Admission {
        self.with(id, |b| {
            let resumed = b.restarted_by(info);
            match b.state {
                BatchState::Paused if !resumed => return Admission::Stopped { cancel: false },
                BatchState::Cancelled if !resumed => return Admission::Stopped { cancel: true },
                BatchState::Cancelled => return Admission::Ask,
                _ => {}
            }
            if let Some(&i) = b.rt.index.get(file_id) {
                let f = b.files[i].clone();
                if f.rel != rel {
                    return Admission::Refused;
                }
                if f.state == FileState::Done {
                    if f.size != size || f.modified_ms != modified_ms {
                        return Admission::Ask; // different contents under an accepted name
                    }
                    if resumed {
                        b.follow_attempt(info);
                        if b.state == BatchState::Paused {
                            b.rt.stop = Arc::new(AtomicBool::new(false));
                            b.stopped_by_peer = false;
                            b.rt.last_activity = Some(Instant::now());
                            b.set_state(BatchState::Active);
                        }
                    }
                    return Admission::AlreadyHere;
                }
            }
            if b.fits(file_id, rel, size) { Admission::Go } else { Admission::Ask }
        })
        .unwrap_or(Admission::Ask)
    }

    /// Continue a paused batch of a sender that knows nothing about batches.
    pub fn unpause_old(&self, id: &str) {
        self.with(id, |b| {
            if b.state == BatchState::Paused && !b.local {
                b.rt.stop = Arc::new(AtomicBool::new(false));
                b.stopped_by_peer = false;
                b.note = None;
                b.rt.last_activity = Some(Instant::now());
                b.set_state(BatchState::Active);
            }
        });
    }

    pub fn mark_old_sender(&self, id: &str) {
        self.with(id, |b| b.old_sender = true);
    }

    /// Record that the user accepted `files` files with `bytes` bytes, for the file that caused the
    /// question. Files that shared the question change nothing more.
    pub fn accept(&self, id: &str, question: Option<&str>, files: u32, bytes: u64, file_id: &str, size: u64) {
        self.with(id, |b| {
            if question.is_some() && b.rt.answered.as_deref() == question {
                return;
            }
            b.rt.answered = question.map(String::from);
            let known = b.rt.index.get(file_id).copied();
            let listed = b.rt.listed.saturating_sub(known.map_or(0, |i| b.files[i].size));
            b.file_count = files.max(1).max(b.files.len() as u32 + u32::from(known.is_none()));
            b.total_bytes = bytes.max(listed.saturating_add(size));
        });
    }

    /// The card of a batch another computer drives, created on its first file.
    pub fn ensure_remote(&self, info: &BatchInfo, direction: TransferDirection, peer: (String, String, String)) -> String {
        let mut g = lock(&self.inner);
        let found = g.batches.iter().rev().find(|b| {
            !b.local && b.wire_id == info.id && b.direction == direction && b.peer_fp.eq_ignore_ascii_case(&peer.1)
        });
        if let Some(b) = found {
            return b.id.clone();
        }
        if direction == TransferDirection::Send {
            let idle = |b: &Batch| {
                !b.local && b.direction == direction && b.rt.active == 0 && !b.state.is_finished() && b.peer_fp.eq_ignore_ascii_case(&peer.1)
            };
            let mut extra = (g.batches.iter().filter(|b| idle(b)).count() + 1).saturating_sub(MAX_IDLE_SERVED);
            g.batches.retain(|b| {
                let drop = extra > 0 && idle(b);
                extra -= usize::from(drop);
                !drop
            });
        }
        let mut b = Batch::new(direction, peer, info.label.clone(), Vec::new(), String::new());
        b.wire_id = info.id.clone();
        b.local = false;
        b.planned = true;
        b.attempt = info.attempt;
        b.interruptions = info.interruptions;
        b.file_count = info.file_count.max(1);
        b.total_bytes = info.total_bytes;
        b.state = BatchState::Active;
        let id = b.id.clone();
        // Pushed under the same lock: several files of one batch arrive at the same time.
        g.batches.push(b);
        g.prune();
        drop(g);
        self.touch();
        id
    }

    /// Show an incoming file on its batch card and return the task guard for it. Fails if the user
    /// stopped the batch in the meantime. `limited`: hold it to what the user accepted; checked
    /// here again because several files arrive at the same time.
    pub fn incoming_file(&self, id: &str, info: &BatchInfo, item: FileItem, limited: bool) -> Result<Run> {
        let started = self.with(id, |b| {
            if b.rt.stop.load(Ordering::Relaxed) {
                if !b.restarted_by(info) {
                    return Err(WireLinkError::StoppedByPeer { cancel: b.state == BatchState::Cancelled });
                }
                b.rt.stop = Arc::new(AtomicBool::new(false));
            }
            if limited && !b.fits(&item.id, &item.rel, item.size) {
                return Err(WireLinkError::Protocol("This is more than what was accepted.".into()));
            }
            let file = (item.id.clone(), Arc::new(AtomicU8::new(0)));
            b.rt.sessions.insert(file.0.clone(), file.1.clone());
            b.follow_attempt(info);
            b.stopped_by_peer = false;
            b.note = None;
            b.finished_epoch = 0;
            b.rt.current = item.rel.clone();
            b.set_state(BatchState::Active);
            b.rt.last_activity = Some(Instant::now());
            match b.rt.index.get(&item.id).copied() {
                Some(i) => b.edit(i, |f| {
                    let saved = f.saved_path.take();
                    *f = item;
                    f.saved_path = saved;
                }),
                None => {
                    b.push(item);
                }
            }
            b.rt.active += 1;
            Ok(Run { store: self.clone(), id: id.into(), stop: b.rt.stop.clone(), file: Some(file) })
        });
        started.unwrap_or(Err(WireLinkError::StoppedByPeer { cancel: true }))
    }

    /// Stop the connection that is delivering this file, if there is one.
    pub fn stop_file(&self, id: &str, file_id: &str, why: u8) -> bool {
        self.get(id, |b| match b.rt.sessions.get(file_id) {
            Some(s) => {
                let _ = s.compare_exchange(0, why, Ordering::Relaxed, Ordering::Relaxed);
                true
            }
            None => false,
        })
        .unwrap_or(false)
    }

    /// Nothing the other side announced is still to come.
    pub fn all_arrived(&self, id: &str) -> bool {
        self.get(id, |b| b.settled() + b.rt.failed >= b.file_count).unwrap_or(false)
    }

    pub fn set_saved(&self, id: &str, path: String) {
        self.with(id, |b| {
            if b.saved_path.is_none() {
                b.saved_path = Some(path);
            }
        });
    }

    pub fn remove(&self, id: &str) -> bool {
        let mut g = lock(&self.inner);
        let n = g.batches.len();
        g.batches.retain(|b| b.id != id || !b.state.is_finished());
        self.touch();
        g.batches.len() != n
    }

    pub fn clear_finished(&self) {
        lock(&self.inner).batches.retain(|b| !b.state.is_finished() || b.rt.active > 0);
        self.touch();
    }

    /// Stop everything that involves a computer that was just removed.
    pub fn stop_peer(&self, fp: &str) {
        let ids: Vec<String> = lock(&self.inner)
            .batches
            .iter()
            .filter(|b| b.peer_fp.eq_ignore_ascii_case(fp))
            .map(|b| b.id.clone())
            .collect();
        for id in ids {
            self.stop(&id, true, false, Some("The computer was removed.".into()));
        }
    }

    /// Called a few times a second: speeds, and incoming batches whose sender went quiet.
    pub fn tick(&self, dt: Duration) {
        let mut over = Vec::new();
        let mut g = lock(&self.inner);
        let Inner { batches, costs } = &mut *g;
        for b in batches {
            if b.old_sender
                && b.state == BatchState::WaitingForPeer
                && b.rt.active == 0
                && b.rt.last_activity.is_some_and(|t| t.elapsed() > OLD_SENDER_QUIET)
                && !b.files.iter().any(|f| matches!(f.state, FileState::Queued | FileState::Active))
            {
                over.push(b.id.clone());
            }
            if b.state != BatchState::Active {
                continue;
            }
            let now = b.rt.moved as f64 / dt.as_secs_f64().max(0.001);
            let settled = b.settled() + b.rt.failed;
            let files = settled.saturating_sub(std::mem::replace(&mut b.rt.counted, settled));
            let (bytes_left, files_left) = (b.total_bytes.saturating_sub(b.rt.bytes), b.file_count.saturating_sub(settled));
            b.rt.eta.expect(costs.get(&b.peer_id));
            b.rt.left = b.rt.eta.tick(dt.as_secs_f64(), b.rt.moved, files, bytes_left, files_left);
            if let Some(c) = b.rt.eta.learned() {
                costs.insert(b.peer_id.clone(), c);
            }
            b.rt.moved = 0;
            b.rt.speed = if b.rt.speed == 0.0 { now } else { b.rt.speed * 0.85 + now * 0.15 };
            let quiet = b.rt.last_activity.map_or(true, |t| t.elapsed() > Duration::from_secs(4));
            if !b.local && b.rt.active == 0 && quiet {
                b.set_state(BatchState::WaitingForPeer);
            }
            self.touch();
        }
        drop(g);
        for id in over {
            self.finish(&id, None);
        }
    }

    /// Write unfinished batches to disk and forget finished ones. `force` ignores the rate limit.
    pub fn persist(&self, force: bool) {
        let Some(dir) = &self.dir else { return };
        let (mut write, mut keep) = (Vec::new(), HashSet::new());
        {
            let mut g = lock(&self.inner);
            for b in &mut g.batches {
                // Downloads by the other computer are remembered over there.
                if b.state.is_finished() || !b.local && b.direction == TransferDirection::Send {
                    continue;
                }
                keep.insert(format!("{}.json", b.id));
                // Big lists are expensive to write, so they are written less often.
                let every = Duration::from_secs(3 + b.files.len() as u64 / 2000);
                let due = b.rt.save_due && b.rt.last_save.map_or(true, |t| t.elapsed() > every);
                if b.rt.save_now || due || (force && b.rt.save_due) {
                    b.rt.save_now = false;
                    b.rt.save_due = false;
                    b.rt.last_save = Some(Instant::now());
                    if let Ok(json) = serde_json::to_vec(b) {
                        write.push((dir.join(format!("{}.json", b.id)), json));
                    }
                }
            }
        }
        for (path, json) in write {
            if let Err(e) = write_atomic(&path, &json) {
                log::warn!("Could not save the transfer list: {e}");
            }
        }
        for e in std::fs::read_dir(dir).into_iter().flatten().filter_map(|e| e.ok()) {
            if !keep.contains(e.file_name().to_string_lossy().as_ref()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// Title and text of the notification for a change of state.
pub fn message(b: &BatchView) -> Option<(&'static str, String)> {
    let what = if b.file_count > 1 { format!("{} ({} files)", b.label, b.file_count) } else { b.label.clone() };
    let send = b.direction == TransferDirection::Send;
    Some(match b.state {
        BatchState::Completed if send => ("Sent", format!("{what} to {}", b.peer_name)),
        BatchState::Completed => ("Received", format!("{what} from {}", b.peer_name)),
        BatchState::Partial => ("Some files were not copied", format!("{what}. Open WireLink to see which ones.")),
        BatchState::Declined => ("Not accepted", format!("{} did not accept {what}.", b.peer_name)),
        BatchState::Failed => ("Transfer failed", format!("{what}. {}", b.note.clone().unwrap_or_default())),
        // Paused by itself, e.g. because a disk is full. A person's pause has no note.
        BatchState::Paused => ("Transfer paused", format!("{what}. {}", b.note.clone()?)),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(n: usize) -> Batch {
        let mut b = Batch::new(TransferDirection::Send, ("p".into(), "fp".into(), "PC".into()), "x".into(), vec![], "".into());
        b.files = (0..n).map(|i| FileItem::new(format!("f{i}"), format!("/s/f{i}"), 10)).collect();
        b.file_count = n as u32;
        b.total_bytes = 10 * n as u64;
        b.planned = true;
        b.state = BatchState::Queued;
        b.reindex();
        b
    }

    fn info(count: u32, bytes: u64, attempt: u32) -> BatchInfo {
        BatchInfo { id: "w".into(), label: "x".into(), file_count: count, total_bytes: bytes, attempt, interruptions: 0 }
    }

    #[test]
    fn one_card_counts_files_and_reports_partial_success() {
        let s = Store::default();
        let b = batch(3);
        let id = b.id.clone();
        s.add(b);
        let run = s.begin_run(&id).unwrap();
        assert!(s.begin_run(&id).is_none(), "only one driver");
        s.set_state(&id, BatchState::Active, None);
        let f = s.next_file(&id, None).unwrap();
        s.file_done(&id, &f.id, None);
        let f = s.next_file(&id, None).unwrap();
        s.file_failed(&id, &f.id, "no".into());
        let f = s.next_file(&id, None).unwrap();
        s.file_done(&id, &f.id, None);
        s.finish(&id, None);
        drop(run);
        let v = &s.views()[0];
        assert_eq!((v.state, v.files_done, v.files_failed, v.done_bytes), (BatchState::Partial, 2, 1, 20));
        assert!(v.can_retry);
        // Retry only does the failed file again, on the same card.
        assert!(s.rearm(&id, true));
        assert_eq!(s.next_file(&id, None).unwrap().id, s.files(&id, false, 1, 1).unwrap().files[0].id);
        assert!(s.next_file(&id, None).is_none());
        assert_eq!(s.views().len(), 1);
    }

    #[test]
    fn a_pause_wins_over_late_updates_and_resume_waits_for_the_old_task() {
        let s = Store::default();
        let b = batch(1);
        let id = b.id.clone();
        s.add(b);
        let run = s.begin_run(&id).unwrap();
        s.set_state(&id, BatchState::Active, None);
        assert!(s.stop(&id, false, false, None));
        assert!(run.stopped());
        s.set_state(&id, BatchState::Active, None);
        s.finish(&id, None);
        assert_eq!(s.views()[0].state, BatchState::Paused);
        assert!(!s.rearm(&id, true), "old task still running");
        drop(run);
        assert!(s.rearm(&id, true));
        assert!(s.begin_run(&id).is_some());
    }

    #[test]
    fn more_than_what_was_accepted_asks_again() {
        let s = Store::default();
        let mut b = batch(0);
        b.local = false;
        let i = info(1, 10, 0);
        b.wire_id = i.id.clone();
        let id = b.id.clone();
        s.add(b);
        assert_eq!(s.admit(&id, &i, "a", "a", 10, None), Admission::Ask, "nothing accepted yet");
        s.accept(&id, Some("q"), 1, 10, "a", 10);
        s.accept(&id, Some("q"), 1, 10, "z", 10);
        assert_eq!(s.admit(&id, &i, "a", "a", 10, None), Admission::Go);
        let mut f = FileItem::new("a".into(), "".into(), 10);
        f.id = "a".into();
        drop(s.incoming_file(&id, &i, f, true).unwrap());
        let mut f = FileItem::new("b".into(), "".into(), 1);
        f.id = "b".into();
        assert!(s.incoming_file(&id, &i, f, true).is_err(), "one yes is for one file");
        assert_eq!(s.admit(&id, &i, "a", "b.exe", 10, None), Admission::Refused, "an id stands for one file");
        assert_eq!(s.admit(&id, &i, "a", "a", 10, None), Admission::Go, "a resume is not a second file");
        assert_eq!(s.admit(&id, &i, "b", "b", 1, None), Admission::Ask, "second file was never announced");
        assert_eq!(s.admit(&id, &i, "a", "a", 10 << 30, None), Admission::Ask, "far bigger than announced");
        s.stop(&id, false, false, None);
        assert_eq!(s.admit(&id, &i, "a", "a", 10, None), Admission::Stopped { cancel: false });
        assert_eq!(s.admit(&id, &info(1, 10, 1), "a", "a", 10, None), Admission::Go, "the sender pressed resume");
        s.stop(&id, true, false, None);
        assert_eq!(s.admit(&id, &info(1, 10, 1), "a", "a", 10, None), Admission::Ask, "cancelled here: ask again");
    }

    #[test]
    fn the_sender_has_the_last_word_on_whether_a_batch_is_over() {
        let s = Store::default();
        let peer = || ("p".to_string(), "fp".to_string(), "PC".to_string());
        let one = |id: &str| {
            let mut f = FileItem::new(id.into(), "".into(), 10);
            f.id = id.into();
            f
        };
        // Paused when the last byte was already here.
        let i = info(1, 10, 0);
        let id = s.ensure_remote(&i, TransferDirection::Receive, peer());
        let run = s.incoming_file(&id, &i, one("a"), true).unwrap();
        s.stop(&id, false, true, None);
        s.file_done(&id, "a", None);
        drop(run);
        s.finish(&id, Some(0));
        assert_eq!(s.views()[0].state, BatchState::Completed);
        s.clear_finished();
        // A retry of one file out of 303 after the card with the others was cleared.
        let i = info(303, 3030, 1);
        let id = s.ensure_remote(&i, TransferDirection::Receive, peer());
        drop(s.incoming_file(&id, &i, one("b"), true).unwrap());
        s.file_done(&id, "b", None);
        s.finish(&id, Some(0));
        let v = &s.views()[0];
        assert_eq!((v.state, v.file_count, v.total_bytes), (BatchState::Completed, 1, 10));
    }

    /// Their "I have everything" can overtake the last file, which is ticked off here a moment later.
    #[test]
    fn a_download_from_here_is_complete_when_the_other_side_says_so() {
        for (missing, state) in [(0, BatchState::Completed), (1, BatchState::Partial)] {
            let s = Store::default();
            let i = info(2, 20, 0);
            let id = s.ensure_remote(&i, TransferDirection::Send, ("p".into(), "fp".into(), "PC".into()));
            let item = |n: &str| FileItem { id: n.into(), state: FileState::Active, ..FileItem::new(n.into(), "".into(), 10) };
            drop(s.incoming_file(&id, &i, item("a"), false).unwrap());
            s.file_done(&id, "a", None);
            let last = s.incoming_file(&id, &i, item("b"), false).unwrap();
            s.finish(&id, Some(missing));
            assert_eq!(s.views()[0].state, state);
            s.file_done(&id, "b", None);
            drop(last);
            let v = &s.views()[0];
            assert_eq!((v.state, v.files_done, v.done_bytes), (state, 2, 20));
        }
    }

    #[test]
    fn a_new_attempt_expects_the_failed_files_again() {
        let s = Store::default();
        let (i, again) = (info(2, 20, 0), info(2, 20, 1));
        let id = s.ensure_remote(&i, TransferDirection::Receive, ("p".into(), "fp".into(), "PC".into()));
        let item = |n: &str| FileItem { id: n.into(), ..FileItem::new(n.into(), "".into(), 10) };
        for n in ["a", "b"] {
            drop(s.incoming_file(&id, &i, item(n), true).unwrap());
            s.file_failed(&id, n, "disk full".into());
        }
        assert!(s.all_arrived(&id));
        s.finish(&id, None);
        drop(s.incoming_file(&id, &again, item("a"), true).unwrap());
        s.file_done(&id, "a", None);
        assert!(!s.all_arrived(&id), "the second one is still to come");
    }

    #[test]
    fn a_retry_reads_folders_again_that_could_not_be_read() {
        let s = Store::default();
        let mut b = batch(2);
        b.problems = vec!["locked folder".into()];
        let id = b.id.clone();
        s.add(b);
        let done = s.next_file(&id, None).unwrap();
        s.file_done(&id, &done.id, None);
        let f = s.next_file(&id, None).unwrap();
        s.file_done(&id, &f.id, None);
        s.finish(&id, None);
        assert_eq!(s.views()[0].state, BatchState::Partial);
        assert!(s.rearm(&id, true));
        assert_eq!(s.get(&id, |b| b.planned), Some(false));
        let found = (0..3).map(|i| FileItem::new(format!("f{i}"), format!("/s/f{i}"), 10)).collect();
        s.set_plan(&id, found, vec![]);
        assert_eq!(s.next_file(&id, None).unwrap().rel, "f2", "only what is new");
        assert!(s.next_file(&id, None).is_none());
    }

    #[test]
    fn a_computer_cannot_fill_the_list_with_open_downloads() {
        let s = Store::default();
        for n in 0..100 {
            let i = BatchInfo { id: format!("w{n}"), ..info(2, 10, 0) };
            let id = s.ensure_remote(&i, TransferDirection::Send, ("p".into(), "fp".into(), "PC".into()));
            drop(s.incoming_file(&id, &i, FileItem::new("a".into(), "".into(), 5), false).unwrap());
        }
        assert_eq!(s.views().len(), MAX_IDLE_SERVED);
    }

    #[test]
    fn unfinished_batches_survive_a_restart_as_paused() {
        let dir = std::env::temp_dir().join(format!("wirelink_store_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = Store::new(None, Some(dir.clone()));
        let (a, b) = (batch(3), batch(1));
        let (ia, ib) = (a.id.clone(), b.id.clone());
        s.add(a);
        s.add(b);
        let f = s.next_file(&ia, None).unwrap();
        s.file_done(&ia, &f.id, None);
        s.next_file(&ia, None).unwrap();
        s.persist(true);
        s.stop(&ib, true, false, None);
        s.persist(true);
        let r = Store::new(None, Some(dir.clone()));
        r.restore();
        let v = r.views();
        assert_eq!(v.len(), 1, "the cancelled one is gone");
        assert_eq!((v[0].state, v[0].files_done), (BatchState::Paused, 1));
        assert!(r.rearm(&ia, true));
        assert_eq!(r.next_file(&ia, None).unwrap().rel, "f1", "the interrupted file is done again");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn small_files_do_not_wait_behind_big_ones() {
        let s = Store::new(None, None);
        let mut b = batch(0);
        let id = b.id.clone();
        for (n, size) in [("big1", 100), ("big2", 100), ("s1", 1), ("s2", 1)] {
            b.push(FileItem::new(n.into(), n.into(), size));
        }
        s.add(b);
        let next = |below| s.next_file(&id, below).map(|f| f.rel);
        assert_eq!(next(None).as_deref(), Some("big1"));
        assert_eq!(next(Some(50)).as_deref(), Some("s1"));
        assert_eq!(next(Some(50)).as_deref(), Some("s2"));
        assert_eq!(next(Some(50)), None);
        assert_eq!(next(None).as_deref(), Some("big2"));
        assert_eq!(next(None), None, "nothing twice");
    }

    #[test]
    fn fifty_thousand_files_stay_fast() {
        let s = Store::default();
        let b = batch(50_000);
        let id = b.id.clone();
        s.add(b);
        let t = Instant::now();
        while let Some(f) = s.next_file(&id, None) {
            s.progress(&id, &f.id, 10, 10);
            s.file_done(&id, &f.id, None);
        }
        s.finish(&id, None);
        assert_eq!(s.views()[0].state, BatchState::Completed);
        assert!(t.elapsed() < Duration::from_secs(5), "took {:?}", t.elapsed());
    }
}
