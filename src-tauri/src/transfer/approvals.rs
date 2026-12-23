//! Questions to the user about incoming files and text.
//!
//! One question per send: files of the same batch that arrive while it is open share the answer.
//! Questions for different sends do not hold each other up.

use crate::config::lock;
use crate::transfer::store::SIZE_SLACK;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// How long an unanswered question stays open.
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(120);
/// Files of a batch that was just declined are turned away without asking again.
const DECLINE_MEMORY: Duration = Duration::from_secs(10);
/// Files that were on their way while the question was answered must not open it again.
const ACCEPT_MEMORY: Duration = Duration::from_secs(10);
/// One computer cannot stack up more questions than this.
const MAX_PER_PEER: usize = 3;

#[derive(Debug, Clone, Serialize)]
pub struct IncomingRequest {
    pub request_id: String,
    pub peer_id: String,
    pub peer_name: String,
    /// "files" or "text".
    pub kind: String,
    /// File name, folder name or "N items"; for text, a short preview.
    pub label: String,
    pub file_count: u32,
    pub total_bytes: u64,
}

impl IncomingRequest {
    /// Would a yes to this question also be a yes to `other`?
    fn covers(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.label == other.label
            && other.file_count <= self.file_count
            && other.total_bytes <= self.total_bytes.saturating_add(SIZE_SLACK)
    }
}

pub enum ApprovalEvent {
    Open(IncomingRequest),
    Closed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Accepted,
    Declined,
    NoAnswer,
}

struct Pending {
    request: IncomingRequest,
    tx: watch::Sender<Option<Answer>>,
}

#[derive(Default)]
struct Inner {
    /// Open questions by batch key.
    open: HashMap<String, Pending>,
    declined: HashMap<String, Instant>,
    accepted: HashMap<String, (Instant, IncomingRequest)>,
}

#[derive(Clone, Default)]
pub struct Approvals {
    inner: Arc<Mutex<Inner>>,
}

/// Closes the question when its last waiter leaves, e.g. because the sender cancelled.
struct Waiter<'a, F: Fn(ApprovalEvent)> {
    owner: &'a Approvals,
    key: String,
    rx: Option<watch::Receiver<Option<Answer>>>,
    notify: F,
}

impl<F: Fn(ApprovalEvent)> Drop for Waiter<'_, F> {
    fn drop(&mut self) {
        self.rx = None;
        let mut g = lock(&self.owner.inner);
        if g.open.get(&self.key).is_some_and(|p| p.tx.receiver_count() == 0) {
            let p = g.open.remove(&self.key).expect("checked above");
            drop(g);
            (self.notify)(ApprovalEvent::Closed(p.request.request_id));
        }
    }
}

impl Approvals {
    pub fn open(&self) -> Vec<IncomingRequest> {
        lock(&self.inner).open.values().map(|p| p.request.clone()).collect()
    }

    /// The user's answer. False if the question already closed.
    pub fn respond(&self, request_id: &str, accept: bool) -> bool {
        let mut g = lock(&self.inner);
        let Some(key) = g.open.iter().find(|(_, p)| p.request.request_id == request_id).map(|(k, _)| k.clone()) else {
            return false;
        };
        if accept {
            let request = g.open[&key].request.clone();
            g.accepted.insert(key.clone(), (Instant::now(), request));
        } else {
            g.declined.insert(key.clone(), Instant::now());
        }
        g.open[&key].tx.send(Some(if accept { Answer::Accepted } else { Answer::Declined })).is_ok()
    }

    /// Answer every open question of a computer that was just removed.
    pub fn close_peer(&self, peer_id: &str) {
        let mut g = lock(&self.inner);
        g.accepted.retain(|_, (_, r)| r.peer_id != peer_id);
        for p in g.open.values().filter(|p| p.request.peer_id == peer_id) {
            let _ = p.tx.send(Some(Answer::Declined));
        }
    }

    /// Ask the user, or join the question that is already open for `key` if it covers this one too.
    /// Also returns the question the user really saw, because only that was accepted. Dropping the
    /// returned future (the sender went away) closes the question.
    pub async fn ask(&self, key: &str, request: IncomingRequest, notify: impl Fn(ApprovalEvent), timeout: Duration) -> (Answer, IncomingRequest) {
        let mut key = key.to_string();
        let mut opened = None;
        let (rx, shown) = {
            let mut g = lock(&self.inner);
            g.declined.retain(|_, t| t.elapsed() < DECLINE_MEMORY);
            if g.declined.contains_key(&key) {
                return (Answer::Declined, request);
            }
            g.accepted.retain(|_, (t, _)| t.elapsed() < ACCEPT_MEMORY);
            if let Some((_, shown)) = g.accepted.get(&key).filter(|(_, r)| r.covers(&request)) {
                return (Answer::Accepted, shown.clone());
            }
            // More than what the open question shows needs a question of its own.
            while g.open.get(&key).is_some_and(|p| !p.request.covers(&request)) {
                key.push('+');
            }
            match g.open.get(&key) {
                Some(p) => (p.tx.subscribe(), p.request.clone()),
                None => {
                    if g.open.values().filter(|p| p.request.peer_id == request.peer_id).count() >= MAX_PER_PEER {
                        return (Answer::Declined, request);
                    }
                    let (tx, rx) = watch::channel(None);
                    g.open.insert(key.clone(), Pending { request: request.clone(), tx });
                    opened = Some(request.clone());
                    (rx, request)
                }
            }
        };
        // `w` comes first, so it is dropped last and sees whether anybody else is still waiting.
        let w = Waiter { owner: self, key, rx: Some(rx), notify };
        let mut rx = w.rx.clone().expect("just set");
        if let Some(r) = opened {
            (w.notify)(ApprovalEvent::Open(r));
        }
        let answer = match tokio::time::timeout(timeout, rx.wait_for(|a| a.is_some())).await {
            Ok(Ok(a)) => (*a).unwrap_or(Answer::NoAnswer),
            _ => Answer::NoAnswer,
        };
        drop(rx);
        (answer, shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(id: &str) -> IncomingRequest {
        IncomingRequest {
            request_id: id.into(),
            peer_id: "p".into(),
            peer_name: "pc".into(),
            kind: "files".into(),
            label: "a.txt".into(),
            file_count: 1,
            total_bytes: 1,
        }
    }
    const S: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn files_of_one_batch_share_one_question() {
        let a = Approvals::default();
        let opened = Arc::new(Mutex::new(0));
        let tasks: Vec<_> = (0..4)
            .map(|i| {
                let (a, o) = (a.clone(), opened.clone());
                tokio::spawn(async move {
                    a.ask("b", req(&format!("r{i}")), |e| if let ApprovalEvent::Open(_) = e { *lock(&o) += 1 }, S).await.0
                })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(*lock(&opened), 1);
        assert!(a.respond(&a.open()[0].request_id, true));
        for t in tasks {
            assert_eq!(t.await.unwrap(), Answer::Accepted);
        }
        assert!(a.open().is_empty());
        let late = a.ask("b", req("late"), |_| panic!("must not ask again"), S).await;
        assert_eq!((late.0, late.1.request_id == "late"), (Answer::Accepted, false));
    }

    #[tokio::test]
    async fn a_bigger_offer_cannot_hide_behind_an_open_question() {
        let a = Approvals::default();
        let b = a.clone();
        let small = tokio::spawn(async move { b.ask("x", req("small"), |_| {}, S).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let b = a.clone();
        let mut big = req("big");
        big.file_count = 1000;
        let big = tokio::spawn(async move { b.ask("x", big, |_| {}, S).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(a.open().len(), 2, "both are shown");
        let b = a.clone();
        let mut renamed = req("renamed");
        renamed.label = "b.exe".into();
        let renamed = tokio::spawn(async move { b.ask("x", renamed, |_| {}, S).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(a.open().len(), 3, "another name is another question");
        a.respond("renamed", false);
        assert_eq!(renamed.await.unwrap().0, Answer::Declined);
        a.respond("small", true);
        a.respond("big", false);
        assert_eq!(small.await.unwrap().0, Answer::Accepted);
        assert_eq!(big.await.unwrap().0, Answer::Declined);
    }

    #[tokio::test]
    async fn decline_is_remembered_briefly_and_silence_is_not_a_decline() {
        let a = Approvals::default();
        let b = a.clone();
        let t = tokio::spawn(async move { b.ask("x", req("r"), |_| {}, S).await.0 });
        tokio::time::sleep(Duration::from_millis(50)).await;
        a.respond("r", false);
        assert_eq!(t.await.unwrap(), Answer::Declined);
        assert_eq!(a.ask("x", req("r2"), |_| panic!("must not ask"), S).await.0, Answer::Declined);
        assert_eq!(a.ask("y", req("r3"), |_| {}, Duration::from_millis(30)).await.0, Answer::NoAnswer);
    }

    #[tokio::test]
    async fn a_sender_that_leaves_closes_its_question_and_others_are_not_blocked() {
        let a = Approvals::default();
        let closed = Arc::new(Mutex::new(false));
        let (b, c) = (a.clone(), closed.clone());
        let t = tokio::spawn(async move {
            b.ask("one", req("r1"), move |e| if let ApprovalEvent::Closed(_) = e { *lock(&c) = true }, S).await.0
        });
        let b = a.clone();
        let t2 = tokio::spawn(async move { b.ask("two", req("r2"), |_| {}, S).await.0 });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(a.open().len(), 2);
        a.respond("r2", true);
        assert_eq!(t2.await.unwrap(), Answer::Accepted);
        t.abort();
        let _ = t.await;
        assert!(*lock(&closed));
        assert!(a.open().is_empty());
    }
}
