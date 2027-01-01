//! Streaming file transfer pipeline.
//!
//! Disk I/O and BLAKE3 hashing run on a blocking thread while the async task moves bytes
//! over TLS, connected by a bounded channel. Disk, hash, TLS and network therefore overlap
//! instead of running one after another, and no whole-file hash is needed before the first
//! byte is sent: both ends hash as the data flows and compare digests at the end.

use crate::error::{Result, WireLinkError};
use crate::transfer::files::CHUNK_SIZE;
use crate::transfer::lanes::{Chunk, Lanes, Span};
use blake3::Hasher;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

/// Chunks buffered between the disk thread and the network task (8 MiB at 1 MiB chunks).
const PIPELINE_DEPTH: usize = 8;
/// Progress callbacks are rate-limited so a fast link does not flood the UI.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const POLL: Duration = Duration::from_millis(200);
/// Before the first byte the other side may be hashing the part it already has.
const FIRST_BYTE_LIMIT: Duration = Duration::from_secs(30 * 60);
pub const IDLE_LIMIT: Duration = Duration::from_secs(60);
/// Files at least this big are flushed to the disk itself before they are reported as saved.
const SYNC_FROM: u64 = 8 * 1024 * 1024;
const OWN_HASH_THREAD_FROM: u64 = 16 * 1024 * 1024;

fn join_err(e: tokio::task::JoinError) -> WireLinkError {
    WireLinkError::Protocol(format!("Transfer worker failed: {e}"))
}

/// Run `fut`, but give up as soon as the user stops the transfer or nothing happens for `limit`.
pub async fn guarded<T>(
    fut: impl std::future::Future<Output = Result<T>>,
    stop: &impl Fn() -> bool,
    limit: Duration,
) -> Result<T> {
    tokio::pin!(fut);
    let start = Instant::now();
    loop {
        tokio::select! {
            r = &mut fut => return r,
            _ = tokio::time::sleep(POLL) => {
                if stop() {
                    return Err(WireLinkError::Cancelled);
                }
                if start.elapsed() > limit {
                    return Err(WireLinkError::Link("The other computer stopped responding.".into()));
                }
            }
        }
    }
}

/// Tell Windows that the file is read from front to back, so it reads further ahead.
fn open_to_read(path: &Path) -> std::io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_SEQUENTIAL_SCAN);
    }
    o.open(path)
}

fn hash_prefix(path: &Path, len: u64, halt: &AtomicBool) -> Result<Hasher> {
    let mut hasher = Hasher::new();
    if len == 0 {
        return Ok(hasher);
    }
    let mut file = open_to_read(path)?;
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut left = len;
    while left > 0 {
        if halt.load(Ordering::Relaxed) {
            return Err(WireLinkError::Cancelled);
        }
        let n = file.read(&mut buf[..left.min(CHUNK_SIZE as u64) as usize])?;
        if n == 0 {
            return Err(WireLinkError::Changed);
        }
        hasher.update(&buf[..n]);
        left -= n as u64;
    }
    Ok(hasher)
}

/// Hash the first `len` bytes of `path`. Used to resume: the part that is already across is
/// hashed once so the final digest still covers the whole file.
pub async fn hash_prefix_async(path: PathBuf, len: u64, stop: &impl Fn() -> bool) -> Result<Hasher> {
    if len == 0 {
        return Ok(Hasher::new());
    }
    let halt = Arc::new(AtomicBool::new(false));
    let h = halt.clone();
    let task = tokio::task::spawn_blocking(move || hash_prefix(&path, len, &h));
    let r = guarded(async { task.await.map_err(join_err)? }, stop, Duration::MAX).await;
    halt.store(true, Ordering::Relaxed);
    r
}

/// Rate limiter for progress callbacks.
struct Throttle {
    last: Instant,
}

impl Throttle {
    fn new() -> Self {
        Self { last: Instant::now() - PROGRESS_INTERVAL }
    }
    fn ready(&mut self) -> bool {
        if self.last.elapsed() >= PROGRESS_INTERVAL {
            self.last = Instant::now();
            true
        } else {
            false
        }
    }
}

/// Hashing a big file gets its own thread, so it does not take turns with the disk.
enum Hashing {
    Here(Hasher),
    Thread(std::sync::mpsc::SyncSender<Chunk>, std::thread::JoinHandle<Hasher>),
}

impl Hashing {
    fn new(mut hasher: Hasher, bytes: u64) -> Self {
        if bytes < OWN_HASH_THREAD_FROM {
            return Self::Here(hasher);
        }
        let (tx, rx) = std::sync::mpsc::sync_channel::<Chunk>(PIPELINE_DEPTH);
        Self::Thread(tx, std::thread::spawn(move || {
            for c in rx {
                hasher.update(&c);
            }
            hasher
        }))
    }

    fn add(&mut self, c: &Chunk) {
        match self {
            Self::Here(h) => {
                h.update(c);
            }
            // Fails only if the thread panicked, which `finish` reports.
            Self::Thread(tx, _) => drop(tx.send(c.clone())),
        }
    }

    fn finish(self) -> Result<Hasher> {
        match self {
            Self::Here(h) => Ok(h),
            Self::Thread(tx, t) => {
                drop(tx);
                t.join().map_err(|_| WireLinkError::Protocol("Transfer worker failed.".into()))
            }
        }
    }
}

/// Read `path` from `start` to `total` and write it to `w`, hashing on the way. With extra
/// connections, `w` carries every n-th block and `lanes` the others.
/// `hasher` must already contain the hash of bytes `0..start`. Returns the whole-file digest.
/// Errors if the file does not contain exactly `total` bytes.
#[allow(clippy::too_many_arguments)]
pub async fn send_file<W>(
    w: &mut W,
    mut lanes: Lanes<mpsc::Sender<Chunk>>,
    path: &Path,
    start: u64,
    total: u64,
    hasher: Hasher,
    mut on_progress: impl FnMut(u64),
    cancelled: impl Fn() -> bool,
) -> Result<String>
where
    W: AsyncWrite + Unpin,
{
    let (tx, mut rx) = mpsc::channel::<Chunk>(PIPELINE_DEPTH);
    let mut txs = vec![tx];
    txs.append(&mut lanes.ends);
    let path = path.to_path_buf();
    let (sent, pool) = (lanes.sent.clone(), lanes.pool.clone());
    sent.store(start, Ordering::Relaxed);
    // Returns the hash, or `None` if a connection ended before everything was handed over.
    let reader = tokio::task::spawn_blocking(move || -> Result<Option<Hasher>> {
        let span = Span { start, total }; // never more than announced, even if the file is growing
        let mut hashing = Hashing::new(hasher, total.saturating_sub(start));
        let mut file = open_to_read(&path)?;
        file.seek(SeekFrom::Start(start))?;
        for n in 0.. {
            let Some(want) = span.block(n) else { break };
            let mut buf = pool.take(want);
            let mut filled = 0;
            while filled < want {
                let n = file.read(&mut buf[filled..])?;
                if n == 0 {
                    break;
                }
                filled += n;
            }
            if filled < want {
                return Err(WireLinkError::Changed); // it is shorter now
            }
            let chunk = pool.block(buf);
            hashing.add(&chunk);
            if txs[n as usize % txs.len()].blocking_send(chunk).is_err() {
                return Ok(None);
            }
        }
        Ok(Some(hashing.finish()?))
    });

    let mut throttle = Throttle::new();
    let mut first = true;
    while let Some(chunk) = guarded(async { Ok(rx.recv().await) }, &cancelled, Duration::MAX).await? {
        if cancelled() {
            return Err(WireLinkError::Cancelled);
        }
        // A stalled connection must not keep Pause and Cancel from working.
        let limit = if std::mem::take(&mut first) { FIRST_BYTE_LIMIT } else { IDLE_LIMIT * 5 };
        guarded(async { w.write_all(&chunk).await.map_err(WireLinkError::net) }, &cancelled, limit).await?;
        let all = sent.fetch_add(chunk.len() as u64, Ordering::Relaxed) + chunk.len() as u64;
        if throttle.ready() {
            on_progress(all);
        }
    }
    // The last piece can still be stuck in this connection.
    guarded(async { w.flush().await.map_err(WireLinkError::net) }, &cancelled, IDLE_LIMIT * 5).await?;
    let Some(hasher) = reader.await.map_err(join_err)?? else {
        return Err(WireLinkError::Link("The connection was interrupted.".into()));
    };
    lanes.finished();
    on_progress(total);
    Ok(hasher.finalize().to_hex().to_string())
}

/// Fill `buf` with the next block. If that fails, returns what did arrive and the reason.
pub async fn read_block<R: AsyncRead + Unpin>(r: &mut R, mut buf: Vec<u8>, seen: &mut bool, cancelled: &impl Fn() -> bool) -> (Vec<u8>, Option<WireLinkError>) {
    let want = buf.len();
    let (mut filled, mut last) = (0, Instant::now());
    let failure = loop {
        if filled == want {
            return (buf, None);
        }
        // Checked here too: a slow link can spend a long time on one block.
        if cancelled() {
            break WireLinkError::Cancelled;
        }
        match tokio::time::timeout(POLL, r.read(&mut buf[filled..])).await {
            Ok(Ok(0)) => break WireLinkError::Link("The connection was interrupted.".into()),
            Ok(Ok(n)) => {
                filled += n;
                last = Instant::now();
                *seen = true;
            }
            Ok(Err(e)) => break WireLinkError::net(e),
            Err(_) => {
                if last.elapsed() > if *seen { IDLE_LIMIT } else { FIRST_BYTE_LIMIT } {
                    break WireLinkError::Link("The other computer stopped responding.".into());
                }
            }
        }
    };
    buf.truncate(filled);
    (buf, Some(failure))
}

/// Receive a whole small file into memory. Returns it with its digest.
pub async fn recv_small<R: AsyncRead + Unpin>(r: &mut R, total: u64, cancelled: &impl Fn() -> bool) -> Result<(Vec<u8>, String)> {
    let (data, failure) = read_block(r, vec![0; total as usize], &mut false, cancelled).await;
    match failure {
        Some(e) => Err(e),
        None => {
            let digest = blake3::hash(&data).to_hex().to_string();
            Ok((data, digest))
        }
    }
}

/// Receive bytes `start..total` from `r` and `lanes` into `part`, hashing on the way.
/// `hasher` must already contain the hash of bytes `0..start`. Returns the whole-file digest.
/// On an interrupted connection everything received without a gap is kept, so the transfer resumes.
#[allow(clippy::too_many_arguments)]
pub async fn recv_file<R>(
    r: &mut R,
    mut lanes: Lanes<mpsc::Receiver<Chunk>>,
    part: &Path,
    start: u64,
    total: u64,
    hasher: Hasher,
    mut on_progress: impl FnMut(u64),
    cancelled: impl Fn() -> bool,
) -> Result<String>
where
    R: AsyncRead + Unpin,
{
    let (tx, rx) = mpsc::channel::<Chunk>(PIPELINE_DEPTH);
    let pool = lanes.pool.clone();
    let mut rxs = vec![rx];
    rxs.append(&mut lanes.ends);
    let count = rxs.len();
    let span = Span { start, total };
    let part = part.to_path_buf();
    let written = Arc::new(AtomicU64::new(start));
    let w = written.clone();
    // Returns `None` if a block never came.
    let writer = tokio::task::spawn_blocking(move || -> Result<Option<Hasher>> {
        let mut hashing = Hashing::new(hasher, total.saturating_sub(start));
        let mut file = OpenOptions::new().create(true).truncate(false).write(true).open(&part)?;
        file.seek(SeekFrom::Start(start))?;
        file.set_len(start)?; // drop any stale tail beyond the resume point
        let mut complete = true;
        for n in 0.. {
            let Some(want) = span.block(n) else { break };
            let Some(chunk) = rxs[n as usize % count].blocking_recv() else {
                complete = false;
                break;
            };
            file.write_all(&chunk)?;
            w.fetch_add(chunk.len() as u64, Ordering::Relaxed);
            hashing.add(&chunk);
            if chunk.len() < want {
                complete = false; // anything after this block would leave a gap
                break;
            }
        }
        if total >= SYNC_FROM {
            file.sync_all()?;
        }
        Ok(complete.then_some(hashing.finish()?))
    });
    tokio::pin!(writer);

    let mut throttle = Throttle::new();
    let mut failure: Option<WireLinkError> = None;
    let mut seen = false;
    for n in (0u64..).step_by(count) {
        let Some(want) = span.block(n) else { break };
        let (buf, bad) = read_block(r, pool.take(want), &mut seen, &cancelled).await;
        // Keep what did arrive, so a slow link still makes progress between interruptions.
        let handed = guarded(async { Ok(tx.send(pool.block(buf)).await.is_ok()) }, &cancelled, Duration::MAX).await;
        failure = bad.or_else(|| handed.as_ref().err().map(|_| WireLinkError::Cancelled));
        if failure.is_some() || !matches!(handed, Ok(true)) {
            break; // if the writer ended first, it says why below
        }
        if throttle.ready() {
            on_progress(written.load(Ordering::Relaxed));
        }
    }
    drop(tx);
    // The disk and the other connections may need a moment longer.
    let result = loop {
        if failure.is_none() && cancelled() {
            failure = Some(WireLinkError::Cancelled);
        }
        if failure.is_some() {
            lanes.stop();
        }
        tokio::select! {
            r = &mut writer => break r.map_err(join_err)?,
            _ = tokio::time::sleep(POLL) => if throttle.ready() { on_progress(written.load(Ordering::Relaxed)) },
        }
    };
    let result = match (result, failure) {
        (Err(e), None) => return Err(e),
        (Ok(Some(h)), None) => h,
        (r, f) => {
            if r.is_ok() {
                on_progress(written.load(Ordering::Relaxed));
            }
            return Err(f.unwrap_or_else(|| WireLinkError::Link("The connection was interrupted.".into())));
        }
    };
    lanes.finished();
    on_progress(total.max(start));
    Ok(result.finalize().to_hex().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str, data: &[u8]) -> PathBuf {
        let p = std::env::temp_dir().join(format!("wirelink_pipe_{}_{name}", std::process::id()));
        std::fs::write(&p, data).unwrap();
        p
    }

    fn sample(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i.wrapping_mul(31) ^ (i >> 7)) as u8).collect()
    }

    /// Send over an in-memory duplex pipe and check both digests equal blake3 of the data.
    async fn roundtrip(len: usize, resume: u64) {
        let data = sample(len);
        let src = temp_file(&format!("src_{len}_{resume}"), &data);
        let dst = std::env::temp_dir().join(format!("wirelink_pipe_{}_dst_{len}_{resume}", std::process::id()));
        // Pre-seed the partial file for the resume case.
        std::fs::write(&dst, &data[..resume as usize]).unwrap();

        let expected = blake3::hash(&data).to_hex().to_string();
        let total = len as u64;
        let (mut a, mut b) = tokio::io::duplex(256 * 1024);

        let send_hasher = hash_prefix_async(src.clone(), resume, &|| false).await.unwrap();
        let recv_hasher = hash_prefix_async(dst.clone(), resume, &|| false).await.unwrap();
        let src2 = src.clone();
        let sender = tokio::spawn(async move {
            send_file(&mut a, Lanes::default(), &src2, resume, total, send_hasher, |_| {}, || false).await
        });
        let dst2 = dst.clone();
        let receiver = tokio::spawn(async move {
            recv_file(&mut b, Lanes::default(), &dst2, resume, total, recv_hasher, |_| {}, || false).await
        });
        let (s, r) = (sender.await.unwrap().unwrap(), receiver.await.unwrap().unwrap());
        assert_eq!(s, expected);
        assert_eq!(r, expected);
        assert_eq!(std::fs::read(&dst).unwrap(), data);
        let _ = std::fs::remove_file(src);
        let _ = std::fs::remove_file(dst);
    }

    /// Takes everything and never gets it out, like a connection whose cable was pulled.
    struct Stuck;
    impl AsyncWrite for Stuck {
        fn poll_write(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>, b: &[u8]) -> std::task::Poll<std::io::Result<usize>> {
            std::task::Poll::Ready(Ok(b.len()))
        }
        fn poll_flush(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Pending
        }
        fn poll_shutdown(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn a_connection_that_dies_at_the_very_end_of_a_file_can_still_be_stopped() {
        let src = temp_file("stuck", b"the last piece");
        let start = Instant::now();
        let stop = || start.elapsed() > Duration::from_millis(300);
        let mut w = Stuck;
        let sent = send_file(&mut w, Lanes::default(), &src, 0, 14, Hasher::new(), |_| {}, stop);
        let r = tokio::time::timeout(Duration::from_secs(5), sent).await.expect("it hangs");
        assert!(matches!(r, Err(WireLinkError::Cancelled)), "{r:?}");
        let _ = std::fs::remove_file(src);
    }

    #[tokio::test]
    async fn roundtrip_small_empty_and_multichunk() {
        roundtrip(0, 0).await;
        roundtrip(1, 0).await;
        roundtrip(CHUNK_SIZE, 0).await;
        roundtrip(CHUNK_SIZE * 3 + 12345, 0).await;
    }

    #[tokio::test]
    async fn resume_from_middle_still_hashes_whole_file() {
        roundtrip(CHUNK_SIZE * 3 + 777, (CHUNK_SIZE + 5) as u64).await;
        roundtrip(1000, 1000).await; // already complete
    }

    #[tokio::test]
    async fn sender_detects_file_shorter_than_announced() {
        let src = temp_file("short", &sample(1000));
        let (mut a, _b) = tokio::io::duplex(64 * 1024);
        let r = send_file(&mut a, Lanes::default(), &src, 0, 5000, Hasher::new(), |_| {}, || false).await;
        assert!(r.is_err());
        let _ = std::fs::remove_file(src);
    }

    #[tokio::test]
    async fn a_growing_file_never_sends_more_than_announced() {
        let data = sample(5000);
        let src = temp_file("grow", &data);
        let (mut a, mut b) = tokio::io::duplex(64 * 1024);
        let hex = send_file(&mut a, Lanes::default(), &src, 0, 1000, Hasher::new(), |_| {}, || false).await.unwrap();
        drop(a);
        let mut got = Vec::new();
        b.read_to_end(&mut got).await.unwrap();
        assert_eq!(got, &data[..1000]);
        assert_eq!(hex, blake3::hash(&data[..1000]).to_hex().to_string());
        let _ = std::fs::remove_file(src);
    }

    #[tokio::test]
    async fn dropped_connection_keeps_partial_data_for_resume() {
        let dst = std::env::temp_dir().join(format!("wirelink_pipe_{}_drop", std::process::id()));
        let (mut a, mut b) = tokio::io::duplex(1024 * 1024);
        let data = sample(CHUNK_SIZE + 4096);
        tokio::spawn(async move {
            a.write_all(&data[..CHUNK_SIZE + 100]).await.unwrap();
            // `a` dropped: connection closes mid-file
        });
        let r = recv_file(&mut b, Lanes::default(), &dst, 0, (CHUNK_SIZE + 4096) as u64, Hasher::new(), |_| {}, || false).await;
        assert!(r.is_err());
        let len = std::fs::metadata(&dst).unwrap().len();
        assert_eq!(len, CHUNK_SIZE as u64 + 100, "everything that arrived must be on disk");
        let _ = std::fs::remove_file(dst);
    }

    /// The file split over the main and three extra connections, one of which can be cut.
    async fn over_four(len: usize, resume: u64, cut: Option<usize>) -> (Vec<u8>, Vec<u8>, Result<String>, Result<String>) {
        use crate::transfer::lanes::{receiving, sending};
        let data = sample(len);
        let tag = format!("{len}_{resume}_{}", cut.is_some());
        let (src, dst) = (temp_file(&format!("l_src_{tag}"), &data), temp_file(&format!("l_dst_{tag}"), &data[..resume as usize]));
        let total = len as u64;
        let (out, a) = sending(3, Span { start: resume, total: len as u64 });
        let (inn, b) = receiving(3, Span { start: resume, total });
        for (i, (x, y)) in a.into_iter().zip(b).enumerate() {
            let (mut p, mut q) = tokio::io::duplex(64 * 1024);
            tokio::spawn(async move { x.run(&mut p).await });
            tokio::spawn(async move {
                match cut {
                    Some(n) if i == 1 => {
                        let mut short = q.take(n as u64);
                        let mut both = tokio::io::join(&mut short, tokio::io::sink());
                        y.run(&mut both).await
                    }
                    _ => y.run(&mut q).await,
                }
            });
        }
        let (mut p, mut q) = tokio::io::duplex(64 * 1024);
        let (h1, h2) = (hash_prefix_async(src.clone(), resume, &|| false).await.unwrap(), hash_prefix_async(dst.clone(), resume, &|| false).await.unwrap());
        let (s2, d2) = (src.clone(), dst.clone());
        let s = tokio::spawn(async move { send_file(&mut p, out, &s2, resume, total, h1, |_| {}, || false).await });
        let r = recv_file(&mut q, inn, &d2, resume, total, h2, |_| {}, || false).await;
        drop(q);
        let s = s.await.unwrap();
        let got = std::fs::read(&dst).unwrap();
        let _ = (std::fs::remove_file(src), std::fs::remove_file(dst));
        (data, got, s, r)
    }

    #[tokio::test]
    async fn blocks_over_several_connections_arrive_in_order() {
        for (len, resume) in [(CHUNK_SIZE * 21 + 99, 0), (CHUNK_SIZE * 9, CHUNK_SIZE as u64 + 5), (10, 0), (CHUNK_SIZE * 2, 0)] {
            let (data, got, s, r) = over_four(len, resume, None).await;
            assert!(got == data);
            let want = blake3::hash(&data).to_hex().to_string();
            assert_eq!((s.unwrap(), r.unwrap()), (want.clone(), want));
        }
    }

    #[tokio::test]
    async fn losing_one_connection_keeps_a_part_without_gaps() {
        let (data, got, s, r) = over_four(CHUNK_SIZE * 40, 0, Some(CHUNK_SIZE + 100)).await;
        assert!(s.unwrap_err().is_link());
        assert!(r.unwrap_err().is_link());
        // Lane 2 carries blocks 2 and 6, and block 6 stops after 100 bytes.
        assert_eq!(got.len(), CHUNK_SIZE * 6 + 100);
        assert!(got == data[..got.len()]);
    }
}
