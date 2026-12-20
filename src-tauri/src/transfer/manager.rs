use crate::transfer::history::History;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferDirection {
    Send,
    Receive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferStatus {
    Queued,
    /// Waiting for the user on the other PC to accept.
    AwaitingApproval,
    Hashing,
    Transferring,
    Verifying,
    Completed,
    Failed,
    Cancelled,
    /// Stopped by the user; the partial file is kept so it can continue from the same byte.
    Paused,
    /// The other PC's user said no.
    Declined,
    /// The file already existed there and the policy is to skip duplicates.
    Skipped,
}

impl TransferStatus {
    pub fn is_finished(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Declined | Self::Skipped
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferJob {
    pub id: String,
    pub direction: TransferDirection,
    pub peer_name: String,
    pub file_name: String,
    pub relative_path: String,
    pub total_bytes: u64,
    pub transferred_bytes: u64,
    pub speed_bytes_per_sec: u64,
    pub blake3_hex: Option<String>,
    pub status: TransferStatus,
    pub error: Option<String>,
    pub resumed_from_byte: u64,
    /// Where a received file ended up (it may differ from the requested name after a rename).
    #[serde(default)]
    pub saved_path: Option<String>,
    /// True when this PC started the transfer, so it can be paused and retried in place.
    #[serde(default)]
    pub can_resume: bool,
    /// For a file another PC is sending us: that PC's job id, used to control it remotely.
    #[serde(default)]
    pub remote_id: Option<String>,
}

/// Finished jobs kept in the live list; the full log lives in the history file.
const KEEP_FINISHED: usize = 100;

#[derive(Default)]
struct Store {
    jobs: HashMap<String, TransferJob>,
    /// Creation order, so the list is stable and newest-first.
    seq: HashMap<String, u64>,
    next_seq: u64,
}

#[derive(Clone, Default)]
pub struct TransferManager {
    store: Arc<Mutex<Store>>,
    cancelled: Arc<Mutex<HashSet<String>>>,
    paused: Arc<Mutex<HashSet<String>>>,
    /// Jobs with a live transfer task, so a retry cannot start a second writer.
    running: Arc<Mutex<HashSet<String>>>,
    history: Option<History>,
}

/// Marks a job as having a live task; dropping it frees the job for a retry.
pub struct RunGuard {
    running: Arc<Mutex<HashSet<String>>>,
    id: String,
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        if let Ok(mut r) = self.running.lock() {
            r.remove(&self.id);
        }
    }
}

impl TransferManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_history(history: History) -> Self {
        Self {
            history: Some(history),
            ..Self::default()
        }
    }

    pub fn upsert(&self, job: TransferJob) {
        if let Ok(mut s) = self.store.lock() {
            if !s.seq.contains_key(&job.id) {
                let n = s.next_seq;
                s.next_seq += 1;
                s.seq.insert(job.id.clone(), n);
            }
            s.jobs.insert(job.id.clone(), job);
            Self::prune(&mut s);
        }
    }

    /// Drop the oldest finished jobs once more than `KEEP_FINISHED` have piled up.
    fn prune(s: &mut Store) {
        let mut finished: Vec<(u64, String)> = s
            .jobs
            .values()
            .filter(|j| j.status.is_finished())
            .map(|j| (s.seq.get(&j.id).copied().unwrap_or(0), j.id.clone()))
            .collect();
        if finished.len() <= KEEP_FINISHED {
            return;
        }
        finished.sort();
        let excess = finished.len() - KEEP_FINISHED;
        for (_, id) in finished.into_iter().take(excess) {
            s.jobs.remove(&id);
            s.seq.remove(&id);
        }
    }

    pub fn update_progress(&self, id: &str, bytes: u64, speed: u64, status: TransferStatus) {
        if let Ok(mut s) = self.store.lock() {
            if let Some(j) = s.jobs.get_mut(id) {
                if matches!(j.status, TransferStatus::Cancelled | TransferStatus::Paused) {
                    return; // a late progress tick must not undo a cancel or a pause
                }
                j.transferred_bytes = bytes;
                j.speed_bytes_per_sec = speed;
                j.status = status;
            }
        }
    }

    pub fn set_status(&self, id: &str, status: TransferStatus) {
        if let Ok(mut s) = self.store.lock() {
            if let Some(j) = s.jobs.get_mut(id) {
                if !matches!(j.status, TransferStatus::Cancelled | TransferStatus::Paused) {
                    j.status = status;
                }
            }
        }
    }

    /// Mark finished and log it. `saved_path` is set for received files.
    fn finish(&self, id: &str, edit: impl FnOnce(&mut TransferJob)) {
        let snapshot = {
            let Ok(mut s) = self.store.lock() else { return };
            let Some(j) = s.jobs.get_mut(id) else { return };
            edit(j);
            j.speed_bytes_per_sec = 0;
            j.clone()
        };
        if let Some(h) = &self.history {
            h.record(&snapshot);
        }
    }

    pub fn mark_done(&self, id: &str, blake3_hex: String) {
        self.mark_done_at(id, blake3_hex, None);
    }

    pub fn mark_done_at(&self, id: &str, blake3_hex: String, saved: Option<(String, String)>) {
        self.finish(id, |j| {
            j.transferred_bytes = j.total_bytes;
            j.status = TransferStatus::Completed;
            j.blake3_hex = Some(blake3_hex);
            if let Some((name, path)) = saved {
                j.file_name = name;
                j.saved_path = Some(path);
            }
        });
    }

    pub fn mark_failed(&self, id: &str, err: String) {
        if self.get(id).map(|j| j.status == TransferStatus::Paused).unwrap_or(false) {
            return; // stopping a paused transfer is not a failure
        }
        self.finish(id, |j| {
            if j.status != TransferStatus::Cancelled {
                j.status = TransferStatus::Failed;
            }
            j.error = Some(err);
        });
    }

    pub fn mark_declined(&self, id: &str, message: String) {
        self.finish(id, |j| {
            j.status = TransferStatus::Declined;
            j.error = Some(message);
        });
    }

    pub fn mark_skipped(&self, id: &str, message: String) {
        self.finish(id, |j| {
            j.status = TransferStatus::Skipped;
            j.error = Some(message);
        });
    }

    pub fn cancel(&self, id: &str) {
        if let Ok(mut set) = self.cancelled.lock() {
            set.insert(id.to_string());
        }
        self.finish(id, |j| {
            if !j.status.is_finished() {
                j.status = TransferStatus::Cancelled;
            }
        });
    }

    /// Stop the stream but keep the partial file. Returns false if the job is already over.
    pub fn pause(&self, id: &str) -> bool {
        let Ok(mut s) = self.store.lock() else { return false };
        let Some(j) = s.jobs.get_mut(id) else { return false };
        if j.status.is_finished() || j.status == TransferStatus::Paused {
            return false;
        }
        j.status = TransferStatus::Paused;
        j.speed_bytes_per_sec = 0;
        drop(s);
        if let Ok(mut p) = self.paused.lock() {
            p.insert(id.to_string());
        }
        true
    }

    /// True once the user paused or cancelled; transfer loops stop on this.
    pub fn is_stopped(&self, id: &str) -> bool {
        self.is_cancelled(id) || self.paused.lock().map(|s| s.contains(id)).unwrap_or(false)
    }

    /// Put a failed, cancelled, declined or paused job back to Queued so the same card is reused.
    /// False if it is not in a state that can be retried or its old task has not finished stopping.
    pub fn reset_for_retry(&self, id: &str) -> bool {
        if self.running.lock().map(|r| r.contains(id)).unwrap_or(true) {
            return false;
        }
        {
            let Ok(mut s) = self.store.lock() else { return false };
            let Some(j) = s.jobs.get_mut(id) else { return false };
            if !matches!(
                j.status,
                TransferStatus::Failed
                    | TransferStatus::Cancelled
                    | TransferStatus::Declined
                    | TransferStatus::Paused
            ) {
                return false;
            }
            j.status = TransferStatus::Queued;
            j.error = None;
            j.speed_bytes_per_sec = 0;
        }
        if let Ok(mut c) = self.cancelled.lock() {
            c.remove(id);
        }
        if let Ok(mut p) = self.paused.lock() {
            p.remove(id);
        }
        true
    }

    /// Claim a queued job for a task. None if it is no longer queued or already has a task.
    pub fn try_begin(&self, id: &str) -> Option<RunGuard> {
        let queued = self.get(id).map(|j| j.status == TransferStatus::Queued).unwrap_or(false);
        if !queued {
            return None;
        }
        let mut r = self.running.lock().ok()?;
        if !r.insert(id.to_string()) {
            return None;
        }
        Some(RunGuard { running: self.running.clone(), id: id.to_string() })
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.running.lock().map(|r| r.contains(id)).unwrap_or(false)
    }

    /// Show a (re)started incoming transfer: replaces an old card with the same id in place.
    pub fn begin_incoming(&self, job: TransferJob) {
        if let Ok(mut c) = self.cancelled.lock() {
            c.remove(&job.id);
        }
        if let Ok(mut p) = self.paused.lock() {
            p.remove(&job.id);
        }
        self.upsert(job);
    }

    pub fn force_begin(&self, id: &str) -> RunGuard {
        if let Ok(mut r) = self.running.lock() {
            r.insert(id.to_string());
        }
        RunGuard { running: self.running.clone(), id: id.to_string() }
    }

    /// Is a send or pull of this file to/from this peer already in the list and not over?
    pub fn has_unfinished(&self, peer_name: &str, relative_path: &str, direction: TransferDirection, except: Option<&str>) -> bool {
        let Ok(s) = self.store.lock() else { return false };
        s.jobs.values().any(|j| {
            j.peer_name == peer_name
                && j.relative_path == relative_path
                && j.direction == direction
                && j.can_resume
                && !j.status.is_finished()
                && Some(j.id.as_str()) != except
        })
    }

    /// A pulled job being resumed: fill in what the peer reported.
    pub fn begin_receive(&self, id: &str, file_name: String, total: u64, start: u64) {
        if let Ok(mut s) = self.store.lock() {
            if let Some(j) = s.jobs.get_mut(id) {
                j.file_name = file_name;
                j.total_bytes = total;
                j.transferred_bytes = start;
                j.resumed_from_byte = start;
                j.status = TransferStatus::Transferring;
                j.error = None;
            }
        }
    }

    pub fn is_cancelled(&self, id: &str) -> bool {
        self.cancelled
            .lock()
            .map(|s| s.contains(id))
            .unwrap_or(false)
    }

    pub fn get(&self, id: &str) -> Option<TransferJob> {
        self.store.lock().ok().and_then(|s| s.jobs.get(id).cloned())
    }

    /// Newest first.
    pub fn list(&self) -> Vec<TransferJob> {
        let Ok(s) = self.store.lock() else { return Vec::new() };
        let mut v: Vec<(u64, TransferJob)> = s
            .jobs
            .values()
            .map(|j| (s.seq.get(&j.id).copied().unwrap_or(0), j.clone()))
            .collect();
        v.sort_by(|a, b| b.0.cmp(&a.0));
        v.into_iter().map(|(_, j)| j).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: &str) -> TransferJob {
        TransferJob {
            id: id.into(),
            direction: TransferDirection::Send,
            peer_name: "pc".into(),
            file_name: id.into(),
            relative_path: id.into(),
            total_bytes: 5,
            transferred_bytes: 0,
            speed_bytes_per_sec: 0,
            blake3_hex: None,
            status: TransferStatus::Transferring,
            error: None,
            resumed_from_byte: 0,
            saved_path: None,
            can_resume: true,
            remote_id: None,
        }
    }

    #[test]
    fn list_is_newest_first_and_old_finished_jobs_are_pruned() {
        let m = TransferManager::new();
        for i in 0..(KEEP_FINISHED + 20) {
            let id = format!("j{i:04}");
            m.upsert(job(&id));
            m.mark_done(&id, "h".into());
        }
        m.upsert(job("active"));
        let list = m.list();
        assert_eq!(list[0].id, "active");
        assert_eq!(list.len(), KEEP_FINISHED + 1);
        assert!(!list.iter().any(|j| j.id == "j0000"), "oldest finished job is dropped");
    }

    #[test]
    fn pause_then_retry_reuses_the_same_job() {
        let m = TransferManager::new();
        let mut j = job("x");
        j.status = TransferStatus::Queued;
        m.upsert(j);
        let guard = m.try_begin("x").expect("queued job can start");
        assert!(m.try_begin("x").is_none(), "a second task cannot claim the same job");
        m.set_status("x", TransferStatus::Transferring);
        assert!(m.pause("x"));
        m.update_progress("x", 3, 100, TransferStatus::Transferring);
        m.mark_failed("x", "connection closed".into());
        assert_eq!(m.get("x").unwrap().status, TransferStatus::Paused);
        assert!(!m.reset_for_retry("x"), "old task still stopping");
        drop(guard);
        assert!(m.reset_for_retry("x"));
        assert!(!m.is_stopped("x"));
        assert_eq!(m.list().len(), 1, "no new card is created");
        assert_eq!(m.get("x").unwrap().status, TransferStatus::Queued);
    }

    #[test]
    fn cancelled_job_can_be_retried_in_place() {
        let m = TransferManager::new();
        m.upsert(job("y"));
        m.cancel("y");
        assert!(m.reset_for_retry("y"));
        assert!(!m.is_cancelled("y"));
        assert!(!m.has_unfinished("pc", "z", TransferDirection::Send, None));
        assert!(m.has_unfinished("pc", "y", TransferDirection::Send, None));
        assert!(!m.has_unfinished("pc", "y", TransferDirection::Send, Some("y")));
    }

    #[test]
    fn cancel_sticks_even_if_a_progress_tick_arrives_late() {
        let m = TransferManager::new();
        m.upsert(job("x"));
        m.cancel("x");
        m.update_progress("x", 3, 100, TransferStatus::Transferring);
        assert_eq!(m.list()[0].status, TransferStatus::Cancelled);
        assert!(m.is_cancelled("x"));
    }
}
