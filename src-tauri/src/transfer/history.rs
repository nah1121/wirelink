//! Persistent log of finished transfers (`history.json` next to the config).

use crate::config::AppConfig;
use crate::transfer::manager::{TransferDirection, TransferJob, TransferStatus};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_ENTRIES: usize = 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub direction: TransferDirection,
    pub peer_name: String,
    pub file_name: String,
    pub total_bytes: u64,
    pub status: TransferStatus,
    pub error: Option<String>,
    pub saved_path: Option<String>,
    pub finished_epoch: u64,
}

struct Inner {
    entries: Vec<HistoryEntry>,
    dirty: bool,
}

#[derive(Clone)]
pub struct History {
    path: PathBuf,
    inner: Arc<Mutex<Inner>>,
    enabled: Arc<AtomicBool>,
}

impl History {
    pub fn load(enabled: bool) -> Self {
        let path = AppConfig::config_dir().join("history.json");
        Self::load_from(path, enabled)
    }

    pub fn load_from(path: PathBuf, enabled: bool) -> Self {
        let entries = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<Vec<HistoryEntry>>(&t).ok())
            .unwrap_or_default();
        let h = Self {
            path,
            inner: Arc::new(Mutex::new(Inner { entries, dirty: false })),
            enabled: Arc::new(AtomicBool::new(enabled)),
        };
        // Writing the file after every finished file would be slow for big folders,
        // so a small background thread flushes changes every couple of seconds.
        let bg = h.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(2));
            bg.flush();
        });
        h
    }

    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    pub fn record(&self, job: &TransferJob) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        let entry = HistoryEntry {
            id: job.id.clone(),
            direction: job.direction,
            peer_name: job.peer_name.clone(),
            file_name: job.file_name.clone(),
            total_bytes: job.total_bytes,
            status: job.status,
            error: job.error.clone(),
            saved_path: job.saved_path.clone(),
            finished_epoch: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        };
        if let Ok(mut g) = self.inner.lock() {
            g.entries.retain(|e| e.id != entry.id);
            g.entries.push(entry);
            let len = g.entries.len();
            if len > MAX_ENTRIES {
                g.entries.drain(0..len - MAX_ENTRIES);
            }
            g.dirty = true;
        }
    }

    /// Newest first.
    pub fn list(&self) -> Vec<HistoryEntry> {
        self.inner
            .lock()
            .map(|g| g.entries.iter().rev().cloned().collect())
            .unwrap_or_default()
    }

    pub fn clear(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.entries.clear();
            g.dirty = true;
        }
        self.flush();
    }

    pub fn flush(&self) {
        let snapshot = {
            let Ok(mut g) = self.inner.lock() else { return };
            if !g.dirty {
                return;
            }
            g.dirty = false;
            g.entries.clone()
        };
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string(&snapshot) {
            let _ = std::fs::write(&self.path, json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: &str, status: TransferStatus) -> TransferJob {
        TransferJob {
            id: id.into(),
            direction: TransferDirection::Receive,
            peer_name: "pc".into(),
            file_name: format!("{id}.bin"),
            relative_path: format!("{id}.bin"),
            total_bytes: 10,
            transferred_bytes: 10,
            speed_bytes_per_sec: 0,
            blake3_hex: None,
            status,
            error: None,
            resumed_from_byte: 0,
            saved_path: None,
            can_resume: false,
            remote_id: None,
        }
    }

    #[test]
    fn records_newest_first_persists_and_respects_the_switch() {
        let path = std::env::temp_dir().join(format!("wirelink_hist_{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let h = History::load_from(path.clone(), true);
        h.record(&job("a", TransferStatus::Completed));
        h.record(&job("b", TransferStatus::Failed));
        h.set_enabled(false);
        h.record(&job("c", TransferStatus::Completed));
        let ids: Vec<_> = h.list().into_iter().map(|e| e.id).collect();
        assert_eq!(ids, vec!["b", "a"]);

        h.flush();
        let reloaded = History::load_from(path.clone(), true);
        assert_eq!(reloaded.list().len(), 2);
        reloaded.clear();
        assert!(History::load_from(path.clone(), true).list().is_empty());
        let _ = std::fs::remove_file(path);
    }
}
