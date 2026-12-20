//! Streaming file transfer pipeline.
//!
//! Disk I/O and BLAKE3 hashing run on a blocking thread while the async task moves bytes
//! over TLS, connected by a bounded channel. Disk, hash, TLS and network therefore overlap
//! instead of running one after another, and no whole-file hash is needed before the first
//! byte is sent: both ends hash as the data flows and compare digests at the end.

use crate::error::{Result, WireLinkError};
use crate::transfer::hasher::CHUNK_SIZE;
use blake3::Hasher;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

/// Chunks buffered between the disk thread and the network task (8 MiB at 1 MiB chunks).
const PIPELINE_DEPTH: usize = 8;
/// Progress callbacks are rate-limited so a fast link does not flood the UI.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

fn join_err(e: tokio::task::JoinError) -> WireLinkError {
    WireLinkError::Protocol(format!("Transfer worker failed: {e}"))
}

/// Hash the first `len` bytes of `path`. Used to resume: the already-transferred prefix is
/// hashed once so the final digest still covers the whole file.
pub fn hash_prefix(path: &Path, len: u64) -> Result<Hasher> {
    let mut hasher = Hasher::new();
    if len == 0 {
        return Ok(hasher);
    }
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut left = len;
    while left > 0 {
        let want = (left as usize).min(CHUNK_SIZE);
        let n = file.read(&mut buf[..want])?;
        if n == 0 {
            return Err(WireLinkError::Protocol(
                "File is shorter than the resume offset (it changed since the transfer began)".into(),
            ));
        }
        hasher.update(&buf[..n]);
        left -= n as u64;
    }
    Ok(hasher)
}

pub async fn hash_prefix_async(path: PathBuf, len: u64) -> Result<Hasher> {
    tokio::task::spawn_blocking(move || hash_prefix(&path, len))
        .await
        .map_err(join_err)?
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

/// Read `path` from `start` to EOF and write it to `w`, hashing on the way.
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
        loop {
            let mut buf = vec![0u8; CHUNK_SIZE];
            let mut filled = 0;
            while filled < CHUNK_SIZE {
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
        tokio::select! {
            r = w.write_all(&chunk) => r?,
            _ = wait_until(&cancelled) => return Err(WireLinkError::Cancelled),
        }
        sent += chunk.len() as u64;
        if throttle.ready() {
            on_progress(sent);
        }
    }
    w.flush().await?;
    let hasher = reader.await.map_err(join_err)??;
    if sent != total {
        return Err(WireLinkError::Protocol(format!(
            "The file changed while sending: expected {total} bytes, read {sent}"
        )));
    }
    on_progress(sent);
    Ok(hasher.finalize().to_hex().to_string())
}

const POLL: std::time::Duration = std::time::Duration::from_millis(250);

/// Resolves once `stop()` turns true (checked a few times a second).
async fn wait_until(stop: &impl Fn() -> bool) {
    loop {
        tokio::time::sleep(POLL).await;
        if stop() {
            return;
        }
    }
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
        file.flush()?;
        Ok(hasher)
    });

    let mut got = start;
    let mut throttle = Throttle::new();
    let mut failure: Option<WireLinkError> = None;
    while got < total {
        if cancelled() {
            failure = Some(WireLinkError::Cancelled);
            break;
        }
        let want = (total - got).min(CHUNK_SIZE as u64) as usize;
        let mut buf = vec![0u8; want];
        let mut filled = 0;
        while filled < want {
            match tokio::time::timeout(POLL, r.read(&mut buf[filled..])).await {
                Ok(Ok(n)) if n > 0 => filled += n,
                Ok(_) => {
                    failure = Some(WireLinkError::Protocol(
                        "Connection dropped before the file finished (resumable)".into(),
                    ));
                    break;
                }
                Err(_) => {
                    if cancelled() {
                        failure = Some(WireLinkError::Cancelled);
                        break;
                    }
                }
            }
        }
        if failure.is_some() {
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

        let send_hasher = hash_prefix_async(src.clone(), resume).await.unwrap();
        let recv_hasher = hash_prefix_async(dst.clone(), resume).await.unwrap();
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

    /// Old behaviour vs the pipeline over real loopback TCP. Run with:
    /// `cargo test --release --lib bench_old_vs_pipeline -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn bench_old_vs_pipeline() {
        use tokio::net::{TcpListener, TcpStream};
        let size: usize = 1 << 30;
        let src = std::env::temp_dir().join(format!("wirelink_bench_src_{}", std::process::id()));
        {
            let mut f = File::create(&src).unwrap();
            let block = sample(CHUNK_SIZE);
            for _ in 0..size / CHUNK_SIZE {
                f.write_all(&block).unwrap();
            }
        }
        let total = size as u64;
        let dst = std::env::temp_dir().join(format!("wirelink_bench_dst_{}", std::process::id()));

        // Old: hash the whole file, then send; receiver writes, then hashes the whole file again.
        let t0 = Instant::now();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (dst_old, src_old) = (dst.clone(), src.clone());
        let rx = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut f = File::create(&dst_old).unwrap();
            let mut buf = vec![0u8; CHUNK_SIZE];
            let mut got = 0u64;
            while got < total {
                let n = s.read(&mut buf).await.unwrap();
                f.write_all(&buf[..n]).unwrap();
                got += n as u64;
            }
            drop(f);
            tokio::task::spawn_blocking(move || crate::transfer::hasher::blake3_file_hex(&dst_old))
                .await
                .unwrap()
                .unwrap();
        });
        let h = tokio::task::spawn_blocking(move || crate::transfer::hasher::blake3_file_hex(&src_old))
            .await
            .unwrap()
            .unwrap();
        let first_byte_old = t0.elapsed();
        let mut c = TcpStream::connect(addr).await.unwrap();
        let mut f = File::open(&src).unwrap();
        let mut buf = vec![0u8; CHUNK_SIZE];
        loop {
            let n = f.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            c.write_all(&buf[..n]).await.unwrap();
        }
        rx.await.unwrap();
        let old = t0.elapsed();
        let _ = h;

        // New: stream immediately while hashing on both sides.
        let t1 = Instant::now();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let dst_new = dst.clone();
        let rx = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            recv_file(&mut s, &dst_new, 0, total, Hasher::new(), |_| {}, || false).await.unwrap()
        });
        let mut c = TcpStream::connect(addr).await.unwrap();
        let hs = send_file(&mut c, &src, 0, total, Hasher::new(), |_| {}, || false).await.unwrap();
        let hr = rx.await.unwrap();
        let new = t1.elapsed();
        assert_eq!(hs, hr);

        let mb = |d: Duration| size as f64 / 1e6 / d.as_secs_f64();
        println!(
            "1 GiB loopback: old {:.2}s ({:.0} MB/s, first byte after {:.2}s) | pipeline {:.2}s ({:.0} MB/s, first byte ~0s)",
            old.as_secs_f64(), mb(old), first_byte_old.as_secs_f64(), new.as_secs_f64(), mb(new)
        );
        let _ = std::fs::remove_file(src);
        let _ = std::fs::remove_file(dst);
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
        assert_eq!(len, CHUNK_SIZE as u64, "the one complete chunk must be on disk");
        let _ = std::fs::remove_file(dst);
    }
}
