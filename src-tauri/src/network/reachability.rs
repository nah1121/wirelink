//! Background reachability probe.
//!
//! Discovery only proves that beacons arrive from a peer. It says nothing about whether
//! we can open a connection back. This probe tries a plain TCP connect to every discovered
//! peer and records why it failed, so the UI can show a specific fix instead of a generic
//! "send failed" error.

use crate::network::discovery::{PeerInfo, Reachability};
use crate::network::interface::peer_socket_addr;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::sync::{Arc, Mutex};
use tokio::net::TcpStream;
use tokio::time::{interval, timeout, Duration};

async fn probe(ip: &str, port: u16) -> Reachability {
    let Ok(addr) = peer_socket_addr(ip, port) else {
        return Reachability::Unreachable;
    };
    match timeout(Duration::from_millis(2500), TcpStream::connect(addr)).await {
        Err(_) => Reachability::TimedOut,
        Ok(Ok(_)) => Reachability::Reachable,
        Ok(Err(e)) if e.kind() == ErrorKind::ConnectionRefused => Reachability::Refused,
        Ok(Err(_)) => Reachability::Unreachable,
    }
}

pub async fn run_probe_loop<F>(peers: Arc<Mutex<HashMap<String, PeerInfo>>>, on_update: F)
where
    F: Fn(Vec<PeerInfo>) + Send + Sync + 'static,
{
    let mut tick = interval(Duration::from_secs(4));
    loop {
        tick.tick().await;

        let targets: Vec<(String, String, u16)> = match peers.lock() {
            Ok(map) => map
                .values()
                .map(|p| (p.device_id.clone(), p.ip.clone(), p.port))
                .collect(),
            Err(_) => continue,
        };

        let mut changed = false;
        for (id, ip, port) in targets {
            let result = probe(&ip, port).await;
            if let Ok(mut map) = peers.lock() {
                if let Some(p) = map.get_mut(&id) {
                    // Ignore results for a peer whose address changed while we were probing.
                    if p.ip == ip && p.reachability != result {
                        p.reachability = result;
                        changed = true;
                    }
                }
            }
        }

        if changed {
            if let Ok(map) = peers.lock() {
                on_update(map.values().cloned().collect());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn classifies_reachable_refused_and_timed_out() {
        // Reachable: a real listener.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open_port = listener.local_addr().unwrap().port();
        assert_eq!(probe("127.0.0.1", open_port).await, Reachability::Reachable);

        // Refused: a port that was just released.
        drop(listener);
        assert_eq!(probe("127.0.0.1", open_port).await, Reachability::Refused);

        // Timed out: a non-routable address that never answers.
        let r = probe("10.255.255.1", 54321).await;
        assert!(
            matches!(r, Reachability::TimedOut | Reachability::Unreachable),
            "got {r:?}"
        );

        // Garbage input is never a panic.
        assert_eq!(probe("not-an-ip", 1).await, Reachability::Unreachable);
    }
}
