//! Background reachability probe.
//!
//! Discovery only proves that beacons arrive from a peer. It says nothing about whether
//! we can open a connection back. This probe tries a plain TCP connect to every discovered
//! peer and records why it failed, so the UI can show a specific fix instead of a generic
//! "send failed" error.

use crate::network::discovery::{peer_list, PeerInfo, Reachability};
use crate::network::interface::peer_socket_addr;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::sync::{Arc, Mutex};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::{interval, timeout, Duration, MissedTickBehavior};

/// Connections tried at the same time. One silent computer must not delay the others.
const MAX_PARALLEL_PROBES: usize = 8;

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
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tick.tick().await;

        let targets: Vec<(String, String, u16)> = match peers.lock() {
            // Paired computers come first in the list, so they are also checked first.
            Ok(map) => peer_list(&map).into_iter().map(|p| (p.device_id, p.ip, p.port)).collect(),
            Err(_) => continue,
        };

        if probe_all(targets, &peers).await {
            let list = peers.lock().map(|m| peer_list(&m)).ok();
            if let Some(list) = list {
                on_update(list);
            }
        }
    }
}

/// Probe every target and store the results. Returns whether any peer's state changed.
async fn probe_all(
    targets: Vec<(String, String, u16)>,
    peers: &Mutex<HashMap<String, PeerInfo>>,
) -> bool {
    let limit = Arc::new(Semaphore::new(MAX_PARALLEL_PROBES));
    let mut running = JoinSet::new();
    for (id, ip, port) in targets {
        let limit = limit.clone();
        running.spawn(async move {
            let _slot = limit.acquire_owned().await;
            let result = probe(&ip, port).await;
            (id, ip, port, result)
        });
    }

    let mut changed = false;
    while let Some(done) = running.join_next().await {
        let Ok((id, ip, port, result)) = done else { continue };
        if let Ok(mut map) = peers.lock() {
            if let Some(p) = map.get_mut(&id) {
                // Ignore results for a peer whose address changed while we were probing.
                if p.ip == ip && p.port == port && p.reachability != result {
                    p.reachability = result;
                    changed = true;
                }
            }
        }
    }
    changed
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

    #[tokio::test]
    async fn silent_peers_do_not_delay_the_others() {
        use crate::network::interface::CableKind;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut map = HashMap::new();
        for n in 0..8 {
            let id = format!("p{n}");
            let ip = if n == 0 { "127.0.0.1".into() } else { format!("10.255.255.{n}") };
            map.insert(id.clone(), PeerInfo {
                device_id: id.clone(),
                device_name: id,
                os: "linux".into(),
                ip,
                port,
                interface_name: "Ethernet 5".into(),
                cable_kind: CableKind::DirectEthernet,
                fingerprint_sha256: String::new(),
                trusted: false,
                last_seen_epoch: 0,
                reachability: Reachability::Unknown,
                proto: 0,
                identity_changed: false,
            });
        }
        let targets = map.values().map(|p| (p.device_id.clone(), p.ip.clone(), p.port)).collect();
        let peers = Mutex::new(map);
        let started = std::time::Instant::now();
        assert!(probe_all(targets, &peers).await);
        // One after another this would take up to 17 s.
        assert!(started.elapsed() < Duration::from_secs(6), "{:?}", started.elapsed());
        let map = peers.lock().unwrap();
        assert_eq!(map["p0"].reachability, Reachability::Reachable);
        assert!(map.values().all(|p| p.reachability != Reachability::Unknown));
    }
}
