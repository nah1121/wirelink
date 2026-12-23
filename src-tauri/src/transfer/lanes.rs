//! Extra connections for big files. One encrypted connection keeps one processor core busy, which
//! is slower than a 10 Gbit or USB4 cable. The blocks of a file are dealt out in turn over several
//! connections and put back in order on arrival, so checksums and partial files work as with one.

use crate::config::lock;
use crate::error::{Result, WireLinkError};
use crate::transfer::files::CHUNK_SIZE;
use crate::transfer::pipeline::{guarded, read_block, IDLE_LIMIT};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

/// Connections besides the one that carries the messages.
pub const EXTRA: usize = 3;
/// Opening connections takes a moment, so only files with this much to go get them.
/// Lower in tests, so most of them cover this too.
pub const LANES_FROM: u64 = if cfg!(test) && cfg!(debug_assertions) { 8 } else { 16 } * 1024 * 1024;
/// Blocks waiting in each extra connection.
const DEPTH: usize = 4;

/// One block of a file. Its memory goes back to the pool for the next one.
pub struct Block {
    data: Vec<u8>,
    pool: Pool,
}

pub type Chunk = Arc<Block>;

impl std::ops::Deref for Block {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.data
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        if self.data.capacity() >= CHUNK_SIZE {
            lock(&self.pool.0).push(std::mem::take(&mut self.data));
        }
    }
}

/// Memory of one transfer. Asking the system for a fresh megabyte for every block costs more time
/// than encrypting it. The channels limit how many blocks exist, and all go when the transfer ends.
#[derive(Clone, Default)]
pub struct Pool(Arc<Mutex<Vec<Vec<u8>>>>);

impl Pool {
    /// `len` bytes with old contents, to be overwritten.
    pub fn take(&self, len: usize) -> Vec<u8> {
        let mut b = if len > CHUNK_SIZE / 2 { lock(&self.0).pop() } else { None }.unwrap_or_default();
        b.resize(len, 0);
        b
    }

    pub fn block(&self, data: Vec<u8>) -> Chunk {
        Arc::new(Block { data, pool: self.clone() })
    }
}

/// The bytes `start..total` of a file, in blocks of `CHUNK_SIZE`.
#[derive(Debug, Clone, Copy)]
pub struct Span {
    pub start: u64,
    pub total: u64,
}

impl Span {
    /// Size of block `n`, or `None` after the last one.
    pub fn block(&self, n: u64) -> Option<usize> {
        let left = self.total.saturating_sub(self.start).checked_sub(n * CHUNK_SIZE as u64)?;
        (left > 0).then(|| left.min(CHUNK_SIZE as u64) as usize)
    }
}

/// This side of the extra connections: `Sender`s to send a file, `Receiver`s to receive one.
/// Dropping it before `finished` stops them, whatever they are doing.
pub struct Lanes<T> {
    pub ends: Vec<T>,
    halt: Arc<AtomicBool>,
    /// Bytes that all connections together have sent.
    pub sent: Arc<AtomicU64>,
    pub pool: Pool,
    finished: bool,
}

impl<T> Default for Lanes<T> {
    fn default() -> Self {
        Self { ends: Vec::new(), halt: Arc::default(), sent: Arc::default(), pool: Pool::default(), finished: false }
    }
}

impl<T> Lanes<T> {
    pub fn finished(&mut self) {
        self.finished = true;
    }

    pub fn stop(&self) {
        self.halt.store(true, Ordering::Relaxed);
    }
}

impl<T> Drop for Lanes<T> {
    fn drop(&mut self) {
        if !self.finished {
            self.stop();
        }
    }
}

/// What one extra connection has to do.
pub struct Job {
    work: Work,
    halt: Arc<AtomicBool>,
}

enum Work {
    /// With the number of blocks that are due.
    Out(mpsc::Receiver<Chunk>, u64, Arc<AtomicU64>),
    In { tx: mpsc::Sender<Chunk>, pool: Pool, span: Span, lane: usize, lanes: usize },
}

/// Lane 0 is the main connection, which the pipeline drives itself.
pub fn sending(extra: usize, span: Span) -> (Lanes<mpsc::Sender<Chunk>>, Vec<Job>) {
    let mut l = Lanes::default();
    let jobs = (0..extra).map(|i| {
        let (tx, rx) = mpsc::channel(DEPTH);
        l.ends.push(tx);
        let due = (i as u64 + 1..).step_by(extra + 1).take_while(|&n| span.block(n).is_some()).count() as u64;
        Job { work: Work::Out(rx, due, l.sent.clone()), halt: l.halt.clone() }
    });
    let jobs = jobs.collect();
    (l, jobs)
}

pub fn receiving(extra: usize, span: Span) -> (Lanes<mpsc::Receiver<Chunk>>, Vec<Job>) {
    let mut l = Lanes::default();
    let jobs = (0..extra).map(|i| {
        let (tx, rx) = mpsc::channel(DEPTH);
        l.ends.push(rx);
        Job { work: Work::In { tx, pool: l.pool.clone(), span, lane: i + 1, lanes: extra + 1 }, halt: l.halt.clone() }
    });
    let jobs = jobs.collect();
    (l, jobs)
}

impl Job {
    pub async fn run<S: AsyncRead + AsyncWrite + Unpin>(self, s: &mut S) -> Result<()> {
        let halt = self.halt;
        let stop = || halt.load(Ordering::Relaxed);
        match self.work {
            Work::Out(mut rx, mut due, sent) => {
                while let Some(c) = guarded(async { Ok(rx.recv().await) }, &stop, Duration::MAX).await? {
                    guarded(async { s.write_all(&c).await.map_err(WireLinkError::net) }, &stop, IDLE_LIMIT * 5).await?;
                    sent.fetch_add(c.len() as u64, Ordering::Relaxed);
                    due -= 1;
                }
                if due > 0 {
                    // Closing this connection is how the other side learns that nothing more comes.
                    return Err(WireLinkError::Link("The file ended early.".into()));
                }
                guarded(async { s.flush().await.map_err(WireLinkError::net) }, &stop, IDLE_LIMIT * 5).await
            }
            Work::In { tx, pool, span, lane, lanes } => {
                let mut seen = false;
                for n in (lane as u64..).step_by(lanes) {
                    let Some(want) = span.block(n) else { break };
                    let (buf, failure) = read_block(s, pool.take(want), &mut seen, &stop).await;
                    // Closed means the file has ended early; the main connection knows why. What is
                    // still coming here is file data, so this connection must not be used again.
                    if tx.send(pool.block(buf)).await.is_err() {
                        return Err(WireLinkError::Link("The file ended early.".into()));
                    }
                    if let Some(e) = failure {
                        return Err(e);
                    }
                }
                Ok(())
            }
        }
    }
}

struct Open {
    fp: String,
    waiting: HashMap<u8, oneshot::Sender<Job>>,
}

/// Where extra connections that arrive here find the file they belong to.
#[derive(Clone, Default)]
pub struct Hub(Arc<Mutex<HashMap<String, Open>>>);

/// One file that extra connections may join. Closed again when dropped.
pub struct Offer {
    hub: Hub,
    pub token: String,
}

impl Drop for Offer {
    fn drop(&mut self) {
        lock(&self.hub.0).remove(&self.token);
    }
}

impl Hub {
    pub fn offer(&self, fp: &str) -> Offer {
        let token = uuid::Uuid::new_v4().to_string();
        lock(&self.0).insert(token.clone(), Open { fp: fp.into(), waiting: HashMap::new() });
        Offer { hub: self.clone(), token }
    }

    /// Only the computer that the file belongs to can join.
    pub fn join(&self, token: &str, number: u8, fp: &str) -> Option<oneshot::Receiver<Job>> {
        let mut g = lock(&self.0);
        let o = g.get_mut(token).filter(|o| o.fp == fp && (number as usize) < EXTRA && !o.waiting.contains_key(&number))?;
        let (tx, rx) = oneshot::channel();
        o.waiting.insert(number, tx);
        Some(rx)
    }
}

impl Offer {
    /// The connections with these numbers, in this order, or `None` if one of them never came.
    pub fn joined(&self, numbers: &[u8]) -> Option<Vec<oneshot::Sender<Job>>> {
        let mut g = lock(&self.hub.0);
        let o = g.get_mut(&self.token)?;
        numbers.iter().map(|n| o.waiting.remove(n)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_cover_the_rest_of_a_file_exactly() {
        let c = CHUNK_SIZE as u64;
        let s = Span { start: 5, total: 5 + 2 * c + 7 };
        assert_eq!((0..4).map(|n| s.block(n)).collect::<Vec<_>>(), [Some(CHUNK_SIZE), Some(CHUNK_SIZE), Some(7), None]);
        assert_eq!(Span { start: 9, total: 9 }.block(0), None);
        assert_eq!(Span { start: 0, total: c }.block(1), None);
    }

    #[tokio::test]
    async fn a_connection_closes_when_reading_the_file_fails() {
        let span = Span { start: 0, total: 4 * CHUNK_SIZE as u64 };
        for (hand_over, fine) in [(1, false), (2, true)] {
            let (ends, mut jobs) = sending(1, span);
            let (mut a, _b) = tokio::io::duplex(8 * CHUNK_SIZE);
            for _ in 0..hand_over {
                ends.ends[0].send(ends.pool.block(vec![0; CHUNK_SIZE])).await.unwrap();
            }
            let mut ends = ends;
            ends.ends.clear();
            assert_eq!(jobs.remove(0).run(&mut a).await.is_ok(), fine);
        }
    }

    /// Otherwise the rest of the file would be read as requests.
    #[tokio::test]
    async fn a_connection_with_file_data_left_is_never_reused() {
        let (ends, mut jobs) = receiving(1, Span { start: 0, total: 8 * CHUNK_SIZE as u64 });
        let (mut a, mut b) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move { while a.write_all(&[0; 4096]).await.is_ok() {} });
        let mut ends = ends;
        ends.ends.clear(); // saving failed
        assert!(jobs.remove(0).run(&mut b).await.unwrap_err().is_link());
    }

    #[test]
    fn only_the_right_computer_can_join_and_only_while_the_file_is_open() {
        let hub = Hub::default();
        let o = hub.offer("aa");
        assert!(hub.join(&o.token, 0, "bb").is_none());
        for n in 0..EXTRA as u8 {
            assert!(hub.join(&o.token, n, "aa").is_some());
        }
        assert!(hub.join(&o.token, 0, "aa").is_none(), "each only once");
        assert!(hub.join(&o.token, EXTRA as u8, "aa").is_none(), "no more than offered");
        assert_eq!(o.joined(&[2, 0]).unwrap().len(), 2);
        assert!(o.joined(&[2]).is_none(), "already taken");
        let token = o.token.clone();
        drop(o);
        assert!(hub.join(&token, 1, "aa").is_none());
    }
}
