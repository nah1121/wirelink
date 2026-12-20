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
    Hashing,
    Transferring,
    Verifying,
    Completed,
    Failed,
    Cancelled,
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
}

#[derive(Clone, Default)]
pub struct TransferManager {
    jobs: Arc<Mutex<HashMap<String, TransferJob>>>,
    cancelled: Arc<Mutex<HashSet<String>>>,
}

impl TransferManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert(&self, job: TransferJob) {
        if let Ok(mut map) = self.jobs.lock() {
            map.insert(job.id.clone(), job);
        }
    }

    pub fn update_progress(&self, id: &str, bytes: u64, speed: u64, status: TransferStatus) {
        if let Ok(mut map) = self.jobs.lock() {
            if let Some(j) = map.get_mut(id) {
                j.transferred_bytes = bytes;
                j.speed_bytes_per_sec = speed;
                j.status = status;
            }
        }
    }

    pub fn mark_done(&self, id: &str, blake3_hex: String) {
        if let Ok(mut map) = self.jobs.lock() {
            if let Some(j) = map.get_mut(id) {
                j.transferred_bytes = j.total_bytes;
                j.status = TransferStatus::Completed;
                j.blake3_hex = Some(blake3_hex);
            }
        }
    }

    pub fn mark_failed(&self, id: &str, err: String) {
        if let Ok(mut map) = self.jobs.lock() {
            if let Some(j) = map.get_mut(id) {
                j.status = TransferStatus::Failed;
                j.error = Some(err);
            }
        }
    }

    pub fn cancel(&self, id: &str) {
        if let Ok(mut set) = self.cancelled.lock() {
            set.insert(id.to_string());
        }
        if let Ok(mut map) = self.jobs.lock() {
            if let Some(j) = map.get_mut(id) {
                j.status = TransferStatus::Cancelled;
            }
        }
    }

    pub fn is_cancelled(&self, id: &str) -> bool {
        self.cancelled
            .lock()
            .map(|s| s.contains(id))
            .unwrap_or(false)
    }

    pub fn list(&self) -> Vec<TransferJob> {
        self.jobs
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }
}
