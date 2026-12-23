pub mod client;
pub mod frames;
pub mod pairing;
pub mod server;

/// What this version speaks. 0 is every release before 0.3, which stays compatible for
/// computers that are already paired. 1 adds safe pairing, connection reuse, dates and folders.
pub const PROTO_VERSION: u32 = 1;

/// Larger buffers keep fast links full; keepalive notices a computer that lost power or its cable.
pub fn tune_socket(tcp: &tokio::net::TcpStream) {
    use std::time::Duration;
    let _ = tcp.set_nodelay(true);
    let sock = socket2::SockRef::from(tcp);
    let _ = sock.set_send_buffer_size(4 * 1024 * 1024);
    let _ = sock.set_recv_buffer_size(4 * 1024 * 1024);
    let ka = socket2::TcpKeepalive::new().with_time(Duration::from_secs(8)).with_interval(Duration::from_secs(3));
    let _ = sock.set_tcp_keepalive(&ka);
    #[cfg(target_os = "linux")]
    let _ = sock.set_tcp_user_timeout(Some(Duration::from_secs(20)));
}
