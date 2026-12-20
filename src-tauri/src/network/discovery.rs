use crate::config::{DEFAULT_DISCOVERY_PORT, DISCOVERY_MULTICAST_V4};
use crate::network::interface::{
    is_ipv4_link_local, same_subnet_v4, scan_cable_interfaces, CableInterface, CableKind,
};
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::net::UdpSocket;
use tokio::time::{interval, Duration};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryBeacon {
    pub device_id: String,
    pub device_name: String,
    pub os: String,
    pub port: u16,
    pub fingerprint_sha256: String,
}

/// Result of the background TCP probe to a discovered peer.
/// `Refused` means the machine answered but WireLink is not listening;
/// `TimedOut` means packets are being dropped (firewall, filter driver or a one-way link).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reachability {
    #[default]
    Unknown,
    Reachable,
    Refused,
    TimedOut,
    Unreachable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerInfo {
    pub device_id: String,
    pub device_name: String,
    pub os: String,
    pub ip: String,
    pub port: u16,
    pub interface_name: String,
    pub cable_kind: CableKind,
    pub fingerprint_sha256: String,
    pub trusted: bool,
    pub last_seen_epoch: u64,
    #[serde(default)]
    pub reachability: Reachability,
}

pub fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// One persistent listener on 0.0.0.0:<discovery port>. Multicast membership is added per
/// cable interface by the loop below. Keeping it open means beacons are never missed
/// between scans.
fn bind_listener() -> std::io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    socket.set_broadcast(true)?;
    socket.set_nonblocking(true)?;
    let bind_addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, DEFAULT_DISCOVERY_PORT);
    socket.bind(&bind_addr.into())?;
    let std_sock: std::net::UdpSocket = socket.into();
    UdpSocket::from_std(std_sock)
}

/// Short-lived sender bound to the cable interface address so packets leave on that NIC only.
fn bind_sender(local_ip: Ipv4Addr) -> std::io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_broadcast(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&SocketAddrV4::new(local_ip, 0).into())?;
    let _ = socket.set_multicast_if_v4(&local_ip);
    let _ = socket.set_multicast_loop_v4(false);
    let _ = socket.set_multicast_ttl_v4(1);
    let std_sock: std::net::UdpSocket = socket.into();
    UdpSocket::from_std(std_sock)
}

/// Pick the cable interface a received packet belongs to, or `None` if it did not come
/// from a cable subnet (Wi-Fi, VPN, WAN). Link-local sources are always cable traffic.
fn interface_for_source<'a>(src: Ipv4Addr, ifaces: &'a [CableInterface]) -> Option<&'a CableInterface> {
    for i in ifaces {
        if let (Ok(ip), Ok(mask)) = (i.ip.parse::<Ipv4Addr>(), i.netmask.parse::<Ipv4Addr>()) {
            if ip == src {
                return None; // our own packet
            }
            if same_subnet_v4(ip, src, mask) {
                return Some(i);
            }
        }
    }
    if is_ipv4_link_local(&src) {
        return ifaces.iter().find(|i| i.is_link_local).or_else(|| ifaces.first());
    }
    None
}

/// Link-local multicast group for IPv6 beacons (`ff02::77:76`, TTL/hops 1).
const DISCOVERY_MULTICAST_V6: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0x77, 0x76);

/// Persistent IPv6 listener; zone-specific multicast membership is added per cable interface.
fn bind_listener_v6() -> std::io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_only_v6(true)?;
    socket.set_reuse_address(true)?;
    socket.set_nonblocking(true)?;
    let bind_addr = SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, DEFAULT_DISCOVERY_PORT, 0, 0);
    socket.bind(&bind_addr.into())?;
    let std_sock: std::net::UdpSocket = socket.into();
    UdpSocket::from_std(std_sock)
}

/// Sender bound to the interface's link-local address and zone so beacons leave on that NIC only.
fn bind_sender_v6(local: Ipv6Addr, if_index: u32) -> std::io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_only_v6(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&SocketAddrV6::new(local, 0, 0, if_index).into())?;
    let _ = socket.set_multicast_if_v6(if_index);
    let _ = socket.set_multicast_hops_v6(1);
    let _ = socket.set_multicast_loop_v6(false);
    let std_sock: std::net::UdpSocket = socket.into();
    UdpSocket::from_std(std_sock)
}

fn v6_local_addr(i: &CableInterface) -> Option<Ipv6Addr> {
    let raw = i.ipv6_link_local.as_ref()?;
    raw.split('%').next()?.parse().ok()
}

enum Event {
    Tick,
    Packet(usize, SocketAddr),
    Packet6(usize, SocketAddrV6),
    Ignore,
}

pub async fn run_discovery_loop<F>(
    beacon: DiscoveryBeacon,
    peers: Arc<Mutex<HashMap<String, PeerInfo>>>,
    is_trusted_fn: Arc<dyn Fn(&str, &str) -> bool + Send + Sync>,
    on_update: F,
) where
    F: Fn(Vec<PeerInfo>) + Send + Sync + 'static,
{
    let mcast: Ipv4Addr = DISCOVERY_MULTICAST_V4.parse().expect("valid multicast IP");
    let mcast_target = SocketAddr::V4(SocketAddrV4::new(mcast, DEFAULT_DISCOVERY_PORT));
    let apipa_bcast = SocketAddr::V4(SocketAddrV4::new(
        Ipv4Addr::new(169, 254, 255, 255),
        DEFAULT_DISCOVERY_PORT,
    ));
    let payload = serde_json::to_vec(&beacon).unwrap_or_default();

    let mut tick = interval(Duration::from_secs(2));
    let mut buf4 = [0u8; 2048];
    let mut buf6 = [0u8; 2048];
    let mut listener: Option<UdpSocket> = None;
    let mut listener6: Option<UdpSocket> = None;
    let mut joined: HashSet<Ipv4Addr> = HashSet::new();
    let mut joined6: HashSet<u32> = HashSet::new();
    let mut eligible: Vec<CableInterface> = Vec::new();

    loop {
        let event = {
            let recv4 = async {
                match &listener {
                    Some(l) => l
                        .recv_from(&mut buf4)
                        .await
                        .map(|(n, src)| Event::Packet(n, src)),
                    None => std::future::pending().await,
                }
            };
            let recv6 = async {
                match &listener6 {
                    Some(l) => l.recv_from(&mut buf6).await.map(|(n, src)| match src {
                        SocketAddr::V6(a) => Event::Packet6(n, a),
                        _ => Event::Ignore,
                    }),
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = tick.tick() => Event::Tick,
                r = recv4 => r.unwrap_or(Event::Ignore),
                r = recv6 => r.unwrap_or(Event::Ignore),
            }
        };

        match event {
            Event::Ignore => {}
            Event::Tick => {
                eligible = scan_cable_interfaces()
                    .into_iter()
                    .filter(|i| i.eligible_for_binding)
                    .collect();

                if listener.is_none() {
                    listener = bind_listener().ok();
                    joined.clear();
                }
                if listener6.is_none() {
                    listener6 = bind_listener_v6().ok();
                    joined6.clear();
                }
                if let Some(l) = &listener {
                    for i in &eligible {
                        if let Ok(ip) = i.ip.parse::<Ipv4Addr>() {
                            if joined.insert(ip) {
                                let _ = l.join_multicast_v4(mcast, ip);
                            }
                        }
                    }
                }
                if let Some(l) = &listener6 {
                    for i in &eligible {
                        if i.ipv6_link_local.is_some() && joined6.insert(i.if_index) {
                            let _ = l.join_multicast_v6(&DISCOVERY_MULTICAST_V6, i.if_index);
                        }
                    }
                }

                // Beacon out of every eligible cable interface, IPv6 and IPv4.
                for i in &eligible {
                    if let Some(local6) = v6_local_addr(i) {
                        if let Ok(sock) = bind_sender_v6(local6, i.if_index) {
                            let target = SocketAddr::V6(SocketAddrV6::new(
                                DISCOVERY_MULTICAST_V6,
                                DEFAULT_DISCOVERY_PORT,
                                0,
                                i.if_index,
                            ));
                            let _ = sock.send_to(&payload, target).await;
                        }
                    }

                    let (Ok(ip), Ok(mask)) =
                        (i.ip.parse::<Ipv4Addr>(), i.netmask.parse::<Ipv4Addr>())
                    else {
                        continue;
                    };
                    let Ok(sock) = bind_sender(ip) else { continue };
                    let _ = sock.send_to(&payload, mcast_target).await;
                    // Directed subnet broadcast: works when multicast is dropped by an adapter or firewall.
                    let bcast = Ipv4Addr::from(u32::from(ip) | !u32::from(mask));
                    let _ = sock
                        .send_to(&payload, SocketAddr::V4(SocketAddrV4::new(bcast, DEFAULT_DISCOVERY_PORT)))
                        .await;
                    if i.is_link_local {
                        let _ = sock.send_to(&payload, apipa_bcast).await;
                    }
                }

                let now = now_epoch();
                if let Ok(mut map) = peers.lock() {
                    let before = map.len();
                    map.retain(|_, p| now.saturating_sub(p.last_seen_epoch) <= 15);
                    if map.len() != before {
                        on_update(map.values().cloned().collect());
                    }
                }
            }
            Event::Packet(n, src) => {
                let SocketAddr::V4(src_v4) = src else { continue };
                // Cable-only: drop anything not arriving from a cable subnet.
                let Some(active) = interface_for_source(*src_v4.ip(), &eligible) else {
                    continue;
                };
                let Ok(peer_beacon) = serde_json::from_slice::<DiscoveryBeacon>(&buf4[..n]) else {
                    continue;
                };
                if peer_beacon.device_id == beacon.device_id {
                    continue;
                }
                let trusted =
                    is_trusted_fn(&peer_beacon.device_id, &peer_beacon.fingerprint_sha256);
                let info = PeerInfo {
                    device_id: peer_beacon.device_id.clone(),
                    device_name: peer_beacon.device_name,
                    os: peer_beacon.os,
                    ip: src_v4.ip().to_string(),
                    port: peer_beacon.port,
                    interface_name: active.name.clone(),
                    cable_kind: active.kind,
                    fingerprint_sha256: peer_beacon.fingerprint_sha256,
                    trusted,
                    last_seen_epoch: now_epoch(),
                    reachability: Reachability::Unknown,
                };
                if let Ok(mut map) = peers.lock() {
                    // Keep the zero-config IPv6 path while it is alive.
                    if let Some(existing) = map.get(&peer_beacon.device_id) {
                        if existing.ip.contains(':')
                            && now_epoch().saturating_sub(existing.last_seen_epoch) <= 6
                        {
                            continue;
                        }
                    }
                    let mut info = info;
                    let is_new = match map.get(&peer_beacon.device_id) {
                        Some(e) if e.ip == info.ip => {
                            info.reachability = e.reachability;
                            false
                        }
                        _ => true,
                    };
                    map.insert(peer_beacon.device_id, info);
                    if is_new {
                        on_update(map.values().cloned().collect());
                    }
                }
            }
            Event::Packet6(n, src) => {
                // Cable-only: the zone must be one of our eligible cable interfaces.
                let Some(active) = eligible
                    .iter()
                    .find(|i| i.if_index == src.scope_id() && i.ipv6_link_local.is_some())
                else {
                    continue;
                };
                if v6_local_addr(active) == Some(*src.ip()) {
                    continue; // our own packet
                }
                let Ok(peer_beacon) = serde_json::from_slice::<DiscoveryBeacon>(&buf6[..n]) else {
                    continue;
                };
                if peer_beacon.device_id == beacon.device_id {
                    continue;
                }
                let trusted =
                    is_trusted_fn(&peer_beacon.device_id, &peer_beacon.fingerprint_sha256);
                let info = PeerInfo {
                    device_id: peer_beacon.device_id.clone(),
                    device_name: peer_beacon.device_name,
                    os: peer_beacon.os,
                    ip: format!("{}%{}", src.ip(), src.scope_id()),
                    port: peer_beacon.port,
                    interface_name: active.name.clone(),
                    cable_kind: active.kind,
                    fingerprint_sha256: peer_beacon.fingerprint_sha256,
                    trusted,
                    last_seen_epoch: now_epoch(),
                    reachability: Reachability::Unknown,
                };
                if let Ok(mut map) = peers.lock() {
                    let mut info = info;
                    let is_new = match map.get(&peer_beacon.device_id) {
                        Some(e) if e.ip == info.ip => {
                            info.reachability = e.reachability;
                            false
                        }
                        _ => true,
                    };
                    map.insert(peer_beacon.device_id, info);
                    if is_new {
                        on_update(map.values().cloned().collect());
                    }
                }
            }
        }
    }
}
