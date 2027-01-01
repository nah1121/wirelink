pub mod client;
pub mod frames;
pub mod pairing;
pub mod server;

use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

/// What this version speaks. 0 is every release before 0.3, which stays compatible for
/// computers that are already paired. 1 adds safe pairing, connection reuse, dates and folders.
pub const PROTO_VERSION: u32 = 1;

/// The encryption layer reads a few KB at a time. Reading ahead for it nearly doubles the speed of
/// one connection on this machine (`stage_speeds`), and 256 KB did better than 1 MB.
pub type Wire = tokio::io::BufReader<Counted>;

/// `traffic` goes up with everything that passes, so a slow connection is not taken for a dead one.
pub fn wire(tcp: TcpStream, traffic: Arc<AtomicU64>) -> Wire {
    tune_socket(&tcp);
    tokio::io::BufReader::with_capacity(256 * 1024, Counted { tcp, traffic })
}

pub struct Counted {
    tcp: TcpStream,
    traffic: Arc<AtomicU64>,
}

impl Counted {
    fn wrote(&self, r: Poll<std::io::Result<usize>>) -> Poll<std::io::Result<usize>> {
        if let Poll::Ready(Ok(n)) = r {
            self.traffic.fetch_add(n as u64, Ordering::Relaxed);
        }
        r
    }
}

impl AsyncRead for Counted {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let r = Pin::new(&mut self.tcp).poll_read(cx, buf);
        self.traffic.fetch_add((buf.filled().len() - before) as u64, Ordering::Relaxed);
        r
    }
}

impl AsyncWrite for Counted {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        let r = Pin::new(&mut self.tcp).poll_write(cx, buf);
        self.wrote(r)
    }
    fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &[std::io::IoSlice<'_>]) -> Poll<std::io::Result<usize>> {
        let r = Pin::new(&mut self.tcp).poll_write_vectored(cx, bufs);
        self.wrote(r)
    }
    fn is_write_vectored(&self) -> bool {
        self.tcp.is_write_vectored()
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.tcp).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.tcp).poll_shutdown(cx)
    }
}

/// Larger buffers keep fast links full; keepalive notices a computer that lost power or its cable.
pub fn tune_socket(tcp: &tokio::net::TcpStream) {
    use std::time::Duration;
    let _ = tcp.set_nodelay(true);
    let sock = socket2::SockRef::from(tcp);
    let _ = sock.set_send_buffer_size(4 * 1024 * 1024);
    let _ = sock.set_recv_buffer_size(4 * 1024 * 1024);
    let ka = socket2::TcpKeepalive::new().with_time(Duration::from_secs(8)).with_interval(Duration::from_secs(3));
    let _ = sock.set_tcp_keepalive(&ka);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let _ = sock.set_tcp_user_timeout(Some(Duration::from_secs(20)));
}
