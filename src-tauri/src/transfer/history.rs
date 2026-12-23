//! Persistent log of finished transfers (`history.json` next to the config).

use crate::config::{lock, write_atomic};
use crate::network::discovery::now_epoch;
use crate::transfer::store::{BatchState, BatchView, TransferDirection};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_ENTRIES: usize = 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub direction: TransferDirection,
    pub peer_name: String,
    pub file_name: String,
    pub total_bytes: u64,
    /// A `BatchState` name; entries from 0.2 may also say "skipped".
    pub status: String,
    pub error: Option<String>,
    pub saved_path: Option<String>,
    pub finished_epoch: u64,
    #[serde(default)]
    pub file_count: u32,
    #[serde(default)]
    pub files_failed: u32,
    /// Set for a text message.
    #[serde(default)]
    pub text: Option<String>,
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
    pub fn load_from(path: PathBuf, enabled: bool) -> Self {
        let entries = match std::fs::read_to_string(&path).map(|t| serde_json::from_str::<Vec<HistoryEntry>>(&t)) {
            Ok(Ok(e)) => e,
            Ok(Err(_)) => {
                // Keep a damaged history aside instead of overwriting it.
                let _ = std::fs::rename(&path, path.with_extension("damaged.json"));
                Vec::new()
            }
            Err(_) => Vec::new(),
        };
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

    pub fn record_batch(&self, b: &BatchView) {
        let status = match b.state {
            BatchState::Completed => "completed",
            BatchState::Partial => "partial",
            BatchState::Cancelled => "cancelled",
            BatchState::Declined => "declined",
            _ => "failed",
        };
        self.push(HistoryEntry {
            id: b.id.clone(),
            direction: b.direction,
            peer_name: b.peer_name.clone(),
            file_name: b.label.clone(),
            total_bytes: b.total_bytes,
            status: status.into(),
            error: b.note.clone(),
            saved_path: b.saved_path.clone(),
            finished_epoch: now_epoch(),
            file_count: b.file_count,
            files_failed: b.files_failed + b.problem_count,
            text: None,
        });
    }

    pub fn record_text(&self, id: String, direction: TransferDirection, peer_name: String, text: String) {
        self.push(HistoryEntry {
            id,
            direction,
            peer_name,
            file_name: text.chars().take(80).collect(),
            total_bytes: text.len() as u64,
            status: "completed".into(),
            error: None,
            saved_path: None,
            finished_epoch: now_epoch(),
            file_count: 0,
            files_failed: 0,
            text: Some(text),
        });
    }

    fn push(&self, entry: HistoryEntry) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        let mut g = lock(&self.inner);
        g.entries.retain(|e| e.id != entry.id);
        g.entries.push(entry);
        let extra = g.entries.len().saturating_sub(MAX_ENTRIES);
        g.entries.drain(..extra);
        g.dirty = true;
    }

    pub fn get(&self, id: &str) -> Option<HistoryEntry> {
        lock(&self.inner).entries.iter().find(|e| e.id == id).cloned()
    }

    /// Newest first.
    pub fn list(&self) -> Vec<HistoryEntry> {
        lock(&self.inner).entries.iter().rev().cloned().collect()
    }

    pub fn clear(&self) {
        let mut g = lock(&self.inner);
        g.entries.clear();
        g.dirty = true;
        drop(g);
        self.flush();
    }

    pub fn flush(&self) {
        // Held across the write so a background flush cannot bring back cleared entries.
        let mut g = lock(&self.inner);
        if !g.dirty {
            return;
        }
        if let Ok(json) = serde_json::to_vec(&g.entries) {
            match write_atomic(&self.path, &json) {
                Ok(()) => g.dirty = false,
                Err(e) => log::warn!("Could not save the history: {e}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_entries_load_and_new_ones_persist_newest_first() {
        let path = std::env::temp_dir().join(format!("wirelink_hist_{}.json", std::process::id()));
        std::fs::write(&path, r#"[{"id":"a","direction":"send","peer_name":"pc","file_name":"a.bin","total_bytes":1,"status":"skipped","error":null,"saved_path":null,"finished_epoch":5}]"#).unwrap();
        let h = History::load_from(path.clone(), true);
        h.record_text("b".into(), TransferDirection::Receive, "pc".into(), "hello".into());
        h.set_enabled(false);
        h.record_text("c".into(), TransferDirection::Receive, "pc".into(), "private".into());
        h.flush();
        let r = History::load_from(path.clone(), true);
        assert_eq!(r.list().iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        r.clear();
        assert!(History::load_from(path.clone(), true).list().is_empty());
        let _ = std::fs::remove_file(path);
    }
}
