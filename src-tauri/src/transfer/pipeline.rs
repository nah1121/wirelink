//! Streaming file transfer pipeline.
//!
//! Disk I/O and BLAKE3 hashing run on a blocking thread while the async task moves bytes
//! over TLS, connected by a bounded channel. Disk, hash, TLS and network therefore overlap
//! instead of running one after another, and no whole-file hash is needed before the first
//! byte is sent: both ends hash as the data flows and compare digests at the end.

use crate::error::{Result, WireLinkError};
use crate::transfer::files::CHUNK_SIZE;
use blake3::Hasher;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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
const IDLE_LIMIT: Duration = Duration::from_secs(60);
/// Files at least this big are flushed to the disk itself before they are reported as saved.
const SYNC_FROM: u64 = 1024 * 1024;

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

fn hash_prefix(path: &Path, len: u64, halt: &AtomicBool) -> Result<Hasher> {
    let mut hasher = Hasher::new();
    if len == 0 {
        return Ok(hasher);
    }
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut left = len;
    while left > 0 {
        if halt.load(Ordering::Relaxed) {
            return Err(WireLinkError::Cancelled);
        }
        let n = file.read(&mut buf[..left.min(CHUNK_SIZE as u64) as usize])?;
        if n == 0 {
            return Err(WireLinkError::Protocol("The file changed since the transfer began.".into()));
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

/// Read `path` from `start` to `total` and write it to `w`, hashing on the way.
/// `hasher` must already contain the hash of bytes `0..start`. Returns the whole-file digest.
/// Errors if the file does not contain exactly `total` bytes.
pub async fn send_file<W>(
    w: &mut W,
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
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(PIPELINE_DEPTH);
    let path = path.to_path_buf();
    let reader = tokio::task::spawn_blocking(move || -> Result<Hasher> {
        let mut hasher = hasher;
        let mut file = File::open(&path)?;
        file.seek(SeekFrom::Start(start))?;
        // Never send more than announced, even if the file is growing.
        let mut left = total.saturating_sub(start);
        while left > 0 {
            let want = left.min(CHUNK_SIZE as u64) as usize;
            let mut buf = vec![0u8; want];
            let mut filled = 0;
            while filled < want {
                let n = file.read(&mut buf[filled..])?;
                if n == 0 {
                    break;
                }
                filled += n;
            }
            if filled == 0 {
                break;
            }
            buf.truncate(filled);
            left -= filled as u64;
            hasher.update(&buf);
            if tx.blocking_send(buf).is_err() {
                break; // network side gave up
            }
        }
        Ok(hasher)
    });

    let mut sent = start;
    let mut throttle = Throttle::new();
    while let Some(chunk) = rx.recv().await {
        if cancelled() {
            return Err(WireLinkError::Cancelled);
        }
        // A stalled connection must not keep Pause and Cancel from working.
        let limit = if sent == start { FIRST_BYTE_LIMIT } else { FIRST_BYTE_LIMIT.min(IDLE_LIMIT * 5) };
        guarded(async { w.write_all(&chunk).await.map_err(WireLinkError::net) }, &cancelled, limit).await?;
        sent += chunk.len() as u64;
        if throttle.ready() {
            on_progress(sent);
        }
    }
    w.flush().await.map_err(WireLinkError::net)?;
    let hasher = reader.await.map_err(join_err)??;
    if sent != total {
        return Err(WireLinkError::Protocol("The file became shorter while it was being sent.".into()));
    }
    on_progress(sent);
    Ok(hasher.finalize().to_hex().to_string())
}

/// Receive bytes `start..total` from `r` into `part`, hashing on the way.
/// `hasher` must already contain the hash of bytes `0..start`. Returns the whole-file digest.
/// On an interrupted connection everything received so far is flushed, so the transfer resumes.
pub async fn recv_file<R>(
    r: &mut R,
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
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(PIPELINE_DEPTH);
    let part = part.to_path_buf();
    let writer = tokio::task::spawn_blocking(move || -> Result<Hasher> {
        let mut hasher = hasher;
        let mut file = OpenOptions::new().create(true).write(true).open(&part)?;
        file.seek(SeekFrom::Start(start))?;
        file.set_len(start)?; // drop any stale tail beyond the resume point
        while let Some(chunk) = rx.blocking_recv() {
            file.write_all(&chunk)?;
            hasher.update(&chunk);
        }
        if total >= SYNC_FROM {
            file.sync_all()?;
        }
        Ok(hasher)
    });

    let mut got = start;
    let mut throttle = Throttle::new();
    let mut failure: Option<WireLinkError> = None;
    let (mut last, mut seen) = (Instant::now(), false);
    while got < total {
        if cancelled() {
            failure = Some(WireLinkError::Cancelled);
            break;
        }
        let want = (total - got).min(CHUNK_SIZE as u64) as usize;
        let mut buf = vec![0u8; want];
        let mut filled = 0;
        while filled < want {
            // Checked here too: a slow link can spend a long time on one chunk.
            if cancelled() {
                failure = Some(WireLinkError::Cancelled);
                break;
            }
            match tokio::time::timeout(POLL, r.read(&mut buf[filled..])).await {
                Ok(Ok(0)) => {
                    failure = Some(WireLinkError::Link("The connection was interrupted.".into()));
                    break;
                }
                Ok(Ok(n)) => {
                    filled += n;
                    last = Instant::now();
                    seen = true;
                }
                Ok(Err(e)) => {
                    failure = Some(WireLinkError::net(e));
                    break;
                }
                Err(_) => {
                    if last.elapsed() > if seen { IDLE_LIMIT } else { FIRST_BYTE_LIMIT } {
                        failure = Some(WireLinkError::Link("The other computer stopped responding.".into()));
                        break;
                    }
                }
            }
        }
        if failure.is_some() {
            // Keep what did arrive, so a slow link still makes progress between interruptions.
            buf.truncate(filled);
            if tx.send(buf).await.is_ok() {
                got += filled as u64;
            }
            break;
        }
        got += want as u64;
        if tx.send(buf).await.is_err() {
            break; // writer thread failed; its error is reported below
        }
        if throttle.ready() {
            on_progress(got);
        }
    }
    drop(tx);
    let written = writer.await.map_err(join_err)?;
    if let Some(e) = failure {
        if written.is_ok() {
            on_progress(got);
        }
        return Err(e);
    }
    let hasher = written?;
    on_progress(got);
    Ok(hasher.finalize().to_hex().to_string())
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
            send_file(&mut a, &src2, resume, total, send_hasher, |_| {}, || false).await
        });
        let dst2 = dst.clone();
        let receiver = tokio::spawn(async move {
            recv_file(&mut b, &dst2, resume, total, recv_hasher, |_| {}, || false).await
        });
        let (s, r) = (sender.await.unwrap().unwrap(), receiver.await.unwrap().unwrap());
        assert_eq!(s, expected);
        assert_eq!(r, expected);
        assert_eq!(std::fs::read(&dst).unwrap(), data);
        let _ = std::fs::remove_file(src);
        let _ = std::fs::remove_file(dst);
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
        let r = send_file(&mut a, &src, 0, 5000, Hasher::new(), |_| {}, || false).await;
        assert!(r.is_err());
        let _ = std::fs::remove_file(src);
    }

    #[tokio::test]
    async fn a_growing_file_never_sends_more_than_announced() {
        let data = sample(5000);
        let src = temp_file("grow", &data);
        let (mut a, mut b) = tokio::io::duplex(64 * 1024);
        let hex = send_file(&mut a, &src, 0, 1000, Hasher::new(), |_| {}, || false).await.unwrap();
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
        let r = recv_file(&mut b, &dst, 0, (CHUNK_SIZE + 4096) as u64, Hasher::new(), |_| {}, || false).await;
        assert!(r.is_err());
        let len = std::fs::metadata(&dst).unwrap().len();
        assert_eq!(len, CHUNK_SIZE as u64 + 100, "everything that arrived must be on disk");
        let _ = std::fs::remove_file(dst);
    }
}
