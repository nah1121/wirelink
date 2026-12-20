//! Accept / decline prompts for incoming transfers.
//!
//! The server asks the user once per send ("batch"): a folder or a multi-file send is one
//! question, not one per file. The decision is remembered for the rest of that batch.

use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// How long an unanswered prompt stays open before it counts as declined.
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a batch decision is remembered.
const DECISION_TTL: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone, Serialize)]
pub struct IncomingRequest {
    pub request_id: String,
    pub peer_name: String,
    /// "files" or "text".
    pub kind: String,
    /// File name, folder name or "N files"; for text, a short preview.
    pub label: String,
    pub file_count: u32,
    pub total_bytes: u64,
}

pub enum ApprovalEvent {
    Open(IncomingRequest),
    Closed(String),
}

#[derive(Clone, Default)]
pub struct Approvals {
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>,
    decisions: Arc<tokio::sync::Mutex<HashMap<String, (bool, Instant)>>>,
}

impl Approvals {
    pub fn new() -> Self {
        Self::default()
    }

    /// Called by the UI. Returns false if the prompt already closed.
    pub fn respond(&self, request_id: &str, accept: bool) -> bool {
        let tx = self.pending.lock().ok().and_then(|mut m| m.remove(request_id));
        match tx {
            Some(tx) => tx.send(accept).is_ok(),
            None => false,
        }
    }

    /// Decide whether to accept. Holding the decisions lock across the prompt means only one
    /// question is on screen at a time and later files of the same batch reuse the answer.
    pub async fn decide(
        &self,
        batch_key: &str,
        request: IncomingRequest,
        auto_accept: bool,
        notify: impl Fn(ApprovalEvent),
        timeout: Duration,
    ) -> bool {
        let mut decisions = self.decisions.lock().await;
        decisions.retain(|_, (_, at)| at.elapsed() < DECISION_TTL);
        if let Some((accepted, _)) = decisions.get(batch_key) {
            return *accepted;
        }
        if auto_accept {
            decisions.insert(batch_key.to_string(), (true, Instant::now()));
            return true;
        }

        let (tx, rx) = oneshot::channel();
        let id = request.request_id.clone();
        if let Ok(mut m) = self.pending.lock() {
            m.insert(id.clone(), tx);
        }
        notify(ApprovalEvent::Open(request));
        let accepted = matches!(tokio::time::timeout(timeout, rx).await, Ok(Ok(true)));
        if let Ok(mut m) = self.pending.lock() {
            m.remove(&id);
        }
        notify(ApprovalEvent::Closed(id));
        decisions.insert(batch_key.to_string(), (accepted, Instant::now()));
        accepted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(id: &str) -> IncomingRequest {
        IncomingRequest {
            request_id: id.into(),
            peer_name: "pc".into(),
            kind: "files".into(),
            label: "a.txt".into(),
            file_count: 1,
            total_bytes: 1,
        }
    }

    #[tokio::test]
    async fn accept_is_remembered_for_the_batch() {
        let a = Approvals::new();
        let a2 = a.clone();
        let t = tokio::spawn(async move {
            a2.decide("b1", req("r1"), false, |_| {}, Duration::from_secs(5)).await
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(a.respond("r1", true));
        assert!(t.await.unwrap());
        // Second file of the same batch: no prompt, same answer.
        assert!(a.decide("b1", req("r2"), false, |_| panic!("must not prompt"), Duration::from_secs(1)).await);
    }

    #[tokio::test]
    async fn decline_and_timeout_both_decline() {
        let a = Approvals::new();
        let a2 = a.clone();
        let t = tokio::spawn(async move {
            a2.decide("b2", req("r3"), false, |_| {}, Duration::from_secs(5)).await
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        a.respond("r3", false);
        assert!(!t.await.unwrap());
        assert!(!a.decide("b3", req("r4"), false, |_| {}, Duration::from_millis(50)).await);
    }

    #[tokio::test]
    async fn auto_accept_skips_the_prompt() {
        let a = Approvals::new();
        assert!(a.decide("b4", req("r5"), true, |_| panic!("must not prompt"), Duration::from_secs(1)).await);
    }
}
