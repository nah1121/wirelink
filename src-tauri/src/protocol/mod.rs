pub mod client;
pub mod frames;
pub mod server;

/// Larger socket buffers keep fast links (2.5 GbE, USB4) full; harmless on slow ones.
pub fn tune_socket(tcp: &tokio::net::TcpStream) {
    let sock = socket2::SockRef::from(tcp);
    let _ = sock.set_send_buffer_size(4 * 1024 * 1024);
    let _ = sock.set_recv_buffer_size(4 * 1024 * 1024);
}
