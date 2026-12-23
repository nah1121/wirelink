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
use tokio::time::{interval, Duration, MissedTickBehavior};

/// Unpaired computers listed per cable adapter. Anyone on the cable can invent device ids,
/// so the list must not grow without limit.
const MAX_UNTRUSTED_PER_INTERFACE: usize = 16;
/// Unpaired computers listed per source address, so one noisy host cannot fill the list.
const MAX_UNTRUSTED_PER_ADDRESS: usize = 4;
const MAX_NAME_CHARS: usize = 64;
/// A computer not heard from for this long is removed from the list.
const PEER_EXPIRY_SECS: u64 = 15;
/// An address not heard from for this long (three beacons) may be replaced by another one.
const ADDRESS_STALE_SECS: u64 = 6;
/// How long an address that could not be reached is passed over in favour of another.
const FAILED_ADDRESS_SECS: u64 = 60;
/// Multicast membership is renewed every this many ticks (30 s): the system silently drops
/// it when an adapter is re-plugged or the computer sleeps.
const REJOIN_EVERY_TICKS: u32 = 15;
/// Receive errors in a row after which the listening socket is recreated.
const MAX_RECEIVE_ERRORS: u32 = 5;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryBeacon {
    pub device_id: String,
    pub device_name: String,
    pub os: String,
    pub port: u16,
    pub fingerprint_sha256: String,
    /// Protocol version. Older versions do not send it (0).
    #[serde(default)]
    pub proto: u32,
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
    /// Protocol version from the beacon; 0 for older versions.
    #[serde(default)]
    pub proto: u32,
    /// This device id is paired, but the computer now using it has a different identity:
    /// WireLink was reinstalled there, or someone is pretending to be that computer.
    #[serde(default)]
    pub identity_changed: bool,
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
/// from a cable subnet (Wi-Fi, VPN, WAN).
///
/// A link-local (169.254) sender whose adapter here has a manual address matches no subnet.
/// It is still listed when there is only one cable it can belong to, so the app can explain
/// the address mismatch. This only affects what is listed; connections are checked separately.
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
        if let [only] = ifaces {
            return Some(only);
        }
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

/// Make text from another computer safe to show: no control or invisible direction-changing
/// characters (which can make one name look like another), and a sensible length.
fn clean_text(raw: &str, max_chars: usize) -> String {
    let invisible = |c: char| {
        matches!(c, '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
    };
    let cleaned: String = raw.chars().filter(|c| !c.is_control() && !invisible(*c)).collect();
    cleaned.trim().chars().take(max_chars).collect::<String>().trim_end().to_string()
}

/// Parse and validate a beacon. Everything in it is unauthenticated.
fn parse_beacon(raw: &[u8]) -> Option<DiscoveryBeacon> {
    let mut b: DiscoveryBeacon = serde_json::from_slice(raw).ok()?;
    let id_ok = !b.device_id.is_empty()
        && b.device_id.len() <= 64
        && b.device_id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    let fp_ok = b.fingerprint_sha256.len() == 64
        && b.fingerprint_sha256.chars().all(|c| c.is_ascii_hexdigit());
    if !id_ok || !fp_ok || b.port == 0 {
        return None;
    }
    b.fingerprint_sha256.make_ascii_lowercase();
    b.device_name = clean_text(&b.device_name, MAX_NAME_CHARS);
    if b.device_name.is_empty() {
        b.device_name = "Unnamed computer".into();
    }
    b.os = clean_text(&b.os, 16);
    Some(b)
}

fn peer_from_beacon(b: DiscoveryBeacon, ip: String, iface: &CableInterface) -> PeerInfo {
    PeerInfo {
        device_id: b.device_id,
        device_name: b.device_name,
        os: b.os,
        ip,
        port: b.port,
        interface_name: iface.name.clone(),
        cable_kind: iface.kind,
        fingerprint_sha256: b.fingerprint_sha256,
        trusted: false,
        last_seen_epoch: now_epoch(),
        reachability: Reachability::Unknown,
        proto: b.proto,
        identity_changed: false,
    }
}

/// The peers in a stable order: paired first, then by name.
pub(crate) fn peer_list(map: &HashMap<String, PeerInfo>) -> Vec<PeerInfo> {
    let mut list: Vec<PeerInfo> = map.values().cloned().collect();
    list.sort_by(|a, b| {
        (!a.trusted, a.device_name.to_lowercase(), &a.device_id)
            .cmp(&(!b.trusted, b.device_name.to_lowercase(), &b.device_id))
    });
    list
}

/// Decides what a beacon may change in the peer list.
#[derive(Default)]
struct PeerTracker {
    /// (device id, address) pairs that could not be reached, and when that was noticed.
    failed: HashMap<(String, String), u64>,
}

impl PeerTracker {
    /// Apply one beacon. `pin` is the fingerprint this device id was paired with, if any.
    /// Returns whether anything shown to the user changed.
    fn apply(
        &mut self,
        map: &mut HashMap<String, PeerInfo>,
        mut new: PeerInfo,
        pin: Option<&str>,
    ) -> bool {
        let now = new.last_seen_epoch;
        let matches_pin = |fp: &str| pin.is_some_and(|p| p.eq_ignore_ascii_case(fp));
        new.trusted = matches_pin(&new.fingerprint_sha256);
        new.identity_changed = pin.is_some() && !new.trusted;

        if let Some(old) = map.get(&new.device_id) {
            let same_identity =
                old.fingerprint_sha256.eq_ignore_ascii_case(&new.fingerprint_sha256);
            if same_identity {
                if old.ip == new.ip {
                    new.reachability =
                        if old.port == new.port { old.reachability } else { Reachability::Unknown };
                } else if !self.may_change_address(old, &new, now) {
                    return false;
                }
            } else if !new.trusted {
                // Someone else claims this device id. The paired computer always keeps its
                // place. Between two unpaired ones the first stays until it goes quiet, so an
                // entry cannot be swapped while the user is comparing the pairing code.
                if matches_pin(&old.fingerprint_sha256)
                    || now.saturating_sub(old.last_seen_epoch) <= PEER_EXPIRY_SECS
                {
                    return false;
                }
            }
        }

        if !new.trusted {
            let others = || map.values().filter(|p| !p.trusted && p.device_id != new.device_id);
            if others().filter(|p| p.interface_name == new.interface_name).count()
                >= MAX_UNTRUSTED_PER_INTERFACE
                || others().filter(|p| p.ip == new.ip).count() >= MAX_UNTRUSTED_PER_ADDRESS
            {
                return false;
            }
        }

        let changed = match map.get(&new.device_id) {
            Some(old) => shown_fields_differ(old, &new),
            None => true,
        };
        map.insert(new.device_id.clone(), new);
        changed
    }

    /// The same computer is heard on a second address (IPv4 and IPv6, or two cables). Stay on
    /// the current one while it works, so the entry does not flip back and forth and a copied
    /// beacon cannot redirect a working connection.
    fn may_change_address(&mut self, old: &PeerInfo, new: &PeerInfo, now: u64) -> bool {
        if now.saturating_sub(old.last_seen_epoch) > ADDRESS_STALE_SECS {
            return true;
        }
        match old.reachability {
            Reachability::Reachable => false,
            // Not tried yet: prefer IPv6 link-local, which needs no address setup.
            Reachability::Unknown => new.ip.contains(':') && !old.ip.contains(':'),
            Reachability::Refused | Reachability::TimedOut | Reachability::Unreachable => {
                let key = |ip: &str| (new.device_id.clone(), ip.to_string());
                if self.recently_failed(&key(&new.ip), now) {
                    return false;
                }
                self.failed.insert(key(&old.ip), now);
                true
            }
        }
    }

    fn recently_failed(&self, key: &(String, String), now: u64) -> bool {
        self.failed
            .get(key)
            .is_some_and(|at| now.saturating_sub(*at) <= FAILED_ADDRESS_SECS)
    }

    /// Drop computers that went quiet and re-check trust, so pairing and unpairing show up
    /// without waiting for a beacon. `pins` holds the paired fingerprint per device id.
    fn refresh(
        &mut self,
        map: &mut HashMap<String, PeerInfo>,
        pins: &HashMap<String, Option<String>>,
        now: u64,
    ) -> bool {
        self.failed.retain(|_, at| now.saturating_sub(*at) <= FAILED_ADDRESS_SECS);
        let before = map.len();
        map.retain(|_, p| now.saturating_sub(p.last_seen_epoch) <= PEER_EXPIRY_SECS);
        let mut changed = map.len() != before;
        for (id, p) in map.iter_mut() {
            let Some(pin) = pins.get(id) else { continue };
            let trusted = pin
                .as_deref()
                .is_some_and(|pin| pin.eq_ignore_ascii_case(&p.fingerprint_sha256));
            let identity_changed = pin.is_some() && !trusted;
            if p.trusted != trusted || p.identity_changed != identity_changed {
                p.trusted = trusted;
                p.identity_changed = identity_changed;
                changed = true;
            }
        }
        changed
    }
}

/// Everything except the time stamp, which changes with every beacon.
fn shown_fields_differ(a: &PeerInfo, b: &PeerInfo) -> bool {
    a.device_name != b.device_name
        || a.os != b.os
        || a.ip != b.ip
        || a.port != b.port
        || a.interface_name != b.interface_name
        || a.cable_kind != b.cable_kind
        || a.fingerprint_sha256 != b.fingerprint_sha256
        || a.trusted != b.trusted
        || a.reachability != b.reachability
        || a.proto != b.proto
        || a.identity_changed != b.identity_changed
}

/// A listening socket with the multicast groups it has joined, keyed by adapter.
struct Listener<K> {
    socket: Option<UdpSocket>,
    joined: HashSet<K>,
    errors: u32,
}

impl<K: Copy + Eq + std::hash::Hash> Listener<K> {
    fn new() -> Self {
        Self { socket: None, joined: HashSet::new(), errors: 0 }
    }

    /// (Re)open the socket if needed and bring its group memberships in line with `wanted`.
    fn maintain(
        &mut self,
        open: impl Fn() -> std::io::Result<UdpSocket>,
        wanted: &HashSet<K>,
        rejoin: bool,
        join: impl Fn(&UdpSocket, K) -> std::io::Result<()>,
        leave: impl Fn(&UdpSocket, K) -> std::io::Result<()>,
    ) {
        if self.errors >= MAX_RECEIVE_ERRORS {
            self.socket = None;
        }
        self.errors = 0;
        if self.socket.is_none() {
            self.joined.clear();
            self.socket = open().map_err(|e| log::warn!("Discovery port unavailable: {e}")).ok();
        }
        let Some(socket) = &self.socket else { return };
        // An adapter that disappeared took its membership with it.
        self.joined.retain(|k| wanted.contains(k));
        for k in wanted {
            if rejoin || !self.joined.contains(k) {
                // Leaving first makes this work whether or not the system still counts us in.
                let _ = leave(socket, *k);
                match join(socket, *k) {
                    Ok(()) => self.joined.insert(*k),
                    Err(_) => self.joined.remove(k), // not ready yet: retried on the next tick
                };
            }
        }
    }

    /// Wait for a packet. Never returns while the socket is closed or keeps failing.
    async fn receive(&self, buf: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
        match &self.socket {
            Some(s) if self.errors < MAX_RECEIVE_ERRORS => s.recv_from(buf).await,
            _ => std::future::pending().await,
        }
    }

    fn note_result<T>(&mut self, r: std::io::Result<T>) -> Option<T> {
        // Windows reports a packet larger than the buffer as an error; that is the sender's
        // problem, not the socket's.
        const WSAEMSGSIZE: i32 = 10040;
        match r {
            Ok(v) => {
                self.errors = 0;
                Some(v)
            }
            Err(e) if cfg!(windows) && e.raw_os_error() == Some(WSAEMSGSIZE) => None,
            Err(_) => {
                self.errors += 1;
                None
            }
        }
    }
}

/// Send one beacon out of every cable adapter, over IPv6 and IPv4.
async fn send_beacons(payload: &[u8], eligible: &[CableInterface], mcast: Ipv4Addr) {
    let v4 = |ip| SocketAddr::V4(SocketAddrV4::new(ip, DEFAULT_DISCOVERY_PORT));
    for i in eligible {
        if let Some(local6) = v6_local_addr(i) {
            if let Ok(sock) = bind_sender_v6(local6, i.if_index) {
                let target = SocketAddr::V6(SocketAddrV6::new(
                    DISCOVERY_MULTICAST_V6,
                    DEFAULT_DISCOVERY_PORT,
                    0,
                    i.if_index,
                ));
                let _ = sock.send_to(payload, target).await;
            }
        }

        let (Ok(ip), Ok(mask)) = (i.ip.parse::<Ipv4Addr>(), i.netmask.parse::<Ipv4Addr>()) else {
            continue;
        };
        let Ok(sock) = bind_sender(ip) else { continue };
        let _ = sock.send_to(payload, v4(mcast)).await;
        // Directed subnet broadcast: works when multicast is dropped by an adapter or firewall.
        let bcast = Ipv4Addr::from(u32::from(ip) | !u32::from(mask));
        let _ = sock.send_to(payload, v4(bcast)).await;
        if i.is_link_local {
            let _ = sock.send_to(payload, v4(Ipv4Addr::new(169, 254, 255, 255))).await;
        }
    }
}

enum Event {
    Tick,
    Flush,
    Packet(std::io::Result<(usize, SocketAddr)>),
    Packet6(std::io::Result<(usize, SocketAddr)>),
}

/// Announce this computer on every cable and keep `peers` (keyed by device id) up to date.
///
/// `beacon` is called on every tick, so a new name or port is announced right away.
/// `trusted_fingerprint` returns the fingerprint a device id was paired with. It is never
/// called while `peers` is locked. `on_update` runs at most a few times per second.
pub async fn run_discovery_loop<F>(
    beacon: Arc<dyn Fn() -> DiscoveryBeacon + Send + Sync>,
    peers: Arc<Mutex<HashMap<String, PeerInfo>>>,
    trusted_fingerprint: Arc<dyn Fn(&str) -> Option<String> + Send + Sync>,
    on_update: F,
) where
    F: Fn(Vec<PeerInfo>) + Send + Sync + 'static,
{
    let mcast: Ipv4Addr = DISCOVERY_MULTICAST_V4.parse().expect("valid multicast IP");

    let mut tick = interval(Duration::from_secs(2));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // Changes are collected and reported together. The first one goes out immediately.
    let mut flush = interval(Duration::from_millis(250));
    flush.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut dirty = false;
    let mut ticks: u32 = 0;

    let mut buf4 = [0u8; 2048];
    let mut buf6 = [0u8; 2048];
    let mut listener: Listener<Ipv4Addr> = Listener::new();
    let mut listener6: Listener<u32> = Listener::new();
    let mut eligible: Vec<CableInterface> = Vec::new();
    let mut tracker = PeerTracker::default();
    let mut own_id = beacon().device_id;

    loop {
        let event = tokio::select! {
            _ = tick.tick() => Event::Tick,
            _ = flush.tick(), if dirty => Event::Flush,
            r = listener.receive(&mut buf4) => Event::Packet(r),
            r = listener6.receive(&mut buf6) => Event::Packet6(r),
        };

        // A packet that passed the cable check, ready to be applied to the list.
        let heard: Option<PeerInfo> = match event {
            Event::Flush => {
                dirty = false;
                let list = peers.lock().map(|m| peer_list(&m)).ok();
                if let Some(list) = list {
                    on_update(list);
                }
                None
            }
            Event::Tick => {
                eligible = tokio::task::spawn_blocking(scan_cable_interfaces)
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|i| i.eligible_for_binding)
                    .collect();

                let rejoin = ticks % REJOIN_EVERY_TICKS == 0;
                ticks = ticks.wrapping_add(1);
                let v4: HashSet<Ipv4Addr> = eligible.iter().filter_map(|i| i.ip.parse().ok()).collect();
                listener.maintain(
                    bind_listener,
                    &v4,
                    rejoin,
                    |s, ip| s.join_multicast_v4(mcast, ip),
                    |s, ip| s.leave_multicast_v4(mcast, ip),
                );
                let v6: HashSet<u32> = eligible
                    .iter()
                    .filter(|i| i.ipv6_link_local.is_some())
                    .map(|i| i.if_index)
                    .collect();
                listener6.maintain(
                    bind_listener_v6,
                    &v6,
                    rejoin,
                    |s, idx| s.join_multicast_v6(&DISCOVERY_MULTICAST_V6, idx),
                    |s, idx| s.leave_multicast_v6(&DISCOVERY_MULTICAST_V6, idx),
                );

                let mut mine = beacon();
                mine.device_name = clean_text(&mine.device_name, MAX_NAME_CHARS);
                own_id = mine.device_id.clone();
                let payload = serde_json::to_vec(&mine).unwrap_or_default();
                send_beacons(&payload, &eligible, mcast).await;

                let ids: Vec<String> =
                    peers.lock().map(|m| m.keys().cloned().collect()).unwrap_or_default();
                let pins = ids
                    .into_iter()
                    .map(|id| {
                        let pin = trusted_fingerprint(&id);
                        (id, pin)
                    })
                    .collect();
                if let Ok(mut map) = peers.lock() {
                    dirty |= tracker.refresh(&mut map, &pins, now_epoch());
                }
                None
            }
            Event::Packet(r) => listener.note_result(r).and_then(|(n, src)| {
                let SocketAddr::V4(src) = src else { return None };
                // Cable-only: drop anything not arriving from a cable subnet.
                let iface = interface_for_source(*src.ip(), &eligible)?;
                Some(peer_from_beacon(parse_beacon(&buf4[..n])?, src.ip().to_string(), iface))
            }),
            Event::Packet6(r) => listener6.note_result(r).and_then(|(n, src)| {
                let SocketAddr::V6(src) = src else { return None };
                // Cable-only: link-local, and the zone must be one of our cable adapters.
                if (src.ip().segments()[0] & 0xffc0) != 0xfe80 {
                    return None;
                }
                let iface = eligible
                    .iter()
                    .find(|i| i.if_index == src.scope_id() && i.ipv6_link_local.is_some())?;
                if v6_local_addr(iface) == Some(*src.ip()) {
                    return None; // our own packet
                }
                let ip = format!("{}%{}", src.ip(), src.scope_id());
                Some(peer_from_beacon(parse_beacon(&buf6[..n])?, ip, iface))
            }),
        };

        if let Some(info) = heard.filter(|p| p.device_id != own_id) {
            let pin = trusted_fingerprint(&info.device_id);
            if let Ok(mut map) = peers.lock() {
                dirty |= tracker.apply(&mut map, info, pin.as_deref());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL: &str = "aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11";
    const FAKE: &str = "bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22bb22";

    fn peer(id: &str, fp: &str, ip: &str, at: u64) -> PeerInfo {
        PeerInfo {
            device_id: id.into(),
            device_name: "Office PC".into(),
            os: "windows".into(),
            ip: ip.into(),
            port: 54321,
            interface_name: "Ethernet 5".into(),
            cable_kind: CableKind::UsbEthernetAdapter,
            fingerprint_sha256: fp.into(),
            trusted: false,
            last_seen_epoch: at,
            reachability: Reachability::Unknown,
            proto: 1,
            identity_changed: false,
        }
    }

    fn iface(name: &str, ip: &str, mask: &str) -> CableInterface {
        CableInterface {
            name: name.into(),
            description: String::new(),
            ip: ip.into(),
            netmask: mask.into(),
            ipv6_link_local: None,
            if_index: 1,
            kind: CableKind::DirectEthernet,
            has_default_gateway: false,
            is_link_local: ip.starts_with("169.254."),
            mtu: None,
            speed_hint_mbps: None,
            eligible_for_binding: true,
            note: String::new(),
        }
    }

    fn beacon_json(name: &str, id: &str, fp: &str) -> Vec<u8> {
        serde_json::json!({
            "device_id": id, "device_name": name, "os": "linux", "port": 54321,
            "fingerprint_sha256": fp
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn old_beacons_and_peer_records_still_parse() {
        let b = parse_beacon(&beacon_json("Laptop", "id-1", REAL)).unwrap();
        assert_eq!(b.proto, 0);
        let mut v = serde_json::to_value(peer("id-1", REAL, "169.254.1.1", 1)).unwrap();
        for k in ["proto", "identity_changed", "reachability"] {
            v.as_object_mut().unwrap().remove(k);
        }
        let p: PeerInfo = serde_json::from_value(v).unwrap();
        assert_eq!((p.proto, p.identity_changed), (0, false));
    }

    #[test]
    fn beacons_are_validated_and_names_cleaned() {
        let long = "x".repeat(500);
        assert_eq!(parse_beacon(&beacon_json(&long, "a", REAL)).unwrap().device_name.len(), 64);
        let b = parse_beacon(&beacon_json(" My\n\u{202E}PC\u{7}\u{200B} ", "a", &REAL.to_uppercase())).unwrap();
        assert_eq!(b.device_name, "MyPC");
        assert_eq!(b.fingerprint_sha256, REAL);
        assert_eq!(parse_beacon(&beacon_json("\u{0}", "a", REAL)).unwrap().device_name, "Unnamed computer");
        assert!(parse_beacon(&beacon_json("n", "", REAL)).is_none());
        assert!(parse_beacon(&beacon_json("n", &long, REAL)).is_none());
        assert!(parse_beacon(&beacon_json("n", "a", "abcd")).is_none());
        assert!(parse_beacon(b"not json").is_none());
    }

    #[test]
    fn spoofed_beacon_never_replaces_the_paired_computer() {
        let (mut t, mut map) = (PeerTracker::default(), HashMap::new());
        let pin = REAL.to_uppercase(); // comparison ignores case
        assert!(t.apply(&mut map, peer("pc", REAL, "169.254.1.1", 100), Some(&pin)));
        assert!(map["pc"].trusted);
        for at in [101, 112, 200] {
            assert!(!t.apply(&mut map, peer("pc", FAKE, "fe80::bad%5", at), Some(&pin)));
        }
        assert_eq!(map["pc"].ip, "169.254.1.1");
        assert_eq!(map["pc"].last_seen_epoch, 100);
        assert!(map["pc"].trusted && !map["pc"].identity_changed);
    }

    #[test]
    fn changed_identity_is_flagged_until_the_real_computer_returns() {
        let (mut t, mut map) = (PeerTracker::default(), HashMap::new());
        assert!(t.apply(&mut map, peer("pc", FAKE, "169.254.6.6", 100), Some(REAL)));
        assert!(!map["pc"].trusted && map["pc"].identity_changed);
        assert!(t.apply(&mut map, peer("pc", REAL, "169.254.1.1", 101), Some(REAL)));
        assert!(map["pc"].trusted && !map["pc"].identity_changed);
        assert_eq!(map["pc"].ip, "169.254.1.1");
    }

    #[test]
    fn an_unpaired_entry_is_not_swapped_during_pairing() {
        let (mut t, mut map) = (PeerTracker::default(), HashMap::new());
        t.apply(&mut map, peer("pc", REAL, "169.254.1.1", 100), None);
        assert!(!t.apply(&mut map, peer("pc", FAKE, "169.254.6.6", 101), None));
        assert_eq!(map["pc"].fingerprint_sha256, REAL);
        // Once the first one is gone (e.g. reinstalled), the other is accepted.
        assert!(t.apply(&mut map, peer("pc", FAKE, "169.254.6.6", 130), None));
    }

    #[test]
    fn flood_is_capped_and_does_not_affect_paired_computers() {
        let (mut t, mut map) = (PeerTracker::default(), HashMap::new());
        t.apply(&mut map, peer("friend", REAL, "169.254.1.1", 100), Some(REAL));
        for n in 0..5000 {
            let ip = format!("169.254.{}.{}", 2 + n / 250, n % 250);
            t.apply(&mut map, peer(&format!("x{n}"), FAKE, &ip, 100), None);
        }
        assert_eq!(map.len(), 1 + MAX_UNTRUSTED_PER_INTERFACE);
        assert!(map["friend"].trusted);
        // A paired computer is always added, however full the list is.
        assert!(t.apply(&mut map, peer("late", REAL, "169.254.1.2", 101), Some(REAL)));
        // Another cable has its own allowance.
        let mut other = peer("other", FAKE, "192.168.50.2", 101);
        other.interface_name = "Ethernet 6".into();
        assert!(t.apply(&mut map, other, None));
    }

    #[test]
    fn one_address_cannot_fill_the_list() {
        let (mut t, mut map) = (PeerTracker::default(), HashMap::new());
        for n in 0..50 {
            t.apply(&mut map, peer(&format!("x{n}"), FAKE, "169.254.6.6", 100), None);
        }
        assert_eq!(map.len(), MAX_UNTRUSTED_PER_ADDRESS);
        assert!(t.apply(&mut map, peer("new", REAL, "169.254.1.1", 100), None));
    }

    #[test]
    fn only_visible_changes_are_reported() {
        let (mut t, mut map) = (PeerTracker::default(), HashMap::new());
        assert!(t.apply(&mut map, peer("pc", REAL, "169.254.1.1", 100), Some(REAL)));
        map.get_mut("pc").unwrap().reachability = Reachability::Reachable;
        assert!(!t.apply(&mut map, peer("pc", REAL, "169.254.1.1", 102), Some(REAL)));
        assert_eq!(map["pc"].last_seen_epoch, 102);
        assert_eq!(map["pc"].reachability, Reachability::Reachable);
        let mut renamed = peer("pc", REAL, "169.254.1.1", 104);
        renamed.device_name = "New name".into();
        assert!(t.apply(&mut map, renamed.clone(), Some(REAL)));
        renamed.port = 54400;
        assert!(t.apply(&mut map, renamed, Some(REAL)));
        assert_eq!(map["pc"].reachability, Reachability::Unknown);
    }

    #[test]
    fn a_working_address_is_kept_and_a_failing_one_is_left() {
        let (mut t, mut map) = (PeerTracker::default(), HashMap::new());
        let v4 = |at| peer("pc", REAL, "169.254.1.1", at);
        let v6 = |at| peer("pc", REAL, "fe80::1%21", at);
        t.apply(&mut map, v4(100), Some(REAL));
        // Not tried yet: IPv6 is preferred, and not given up again for IPv4.
        assert!(t.apply(&mut map, v6(100), Some(REAL)));
        assert!(!t.apply(&mut map, v4(102), Some(REAL)));
        // IPv6 fails: try IPv4.
        map.get_mut("pc").unwrap().reachability = Reachability::TimedOut;
        assert!(t.apply(&mut map, v4(103), Some(REAL)));
        // IPv4 fails too: do not bounce back.
        map.get_mut("pc").unwrap().reachability = Reachability::TimedOut;
        assert!(!t.apply(&mut map, v6(104), Some(REAL)));
        assert_eq!(map["pc"].ip, "169.254.1.1");
        // IPv4 works: stay, even for IPv6.
        map.get_mut("pc").unwrap().reachability = Reachability::Reachable;
        assert!(!t.apply(&mut map, v6(105), Some(REAL)));
        // Cable moved: the old address goes quiet and the new one takes over.
        assert!(t.apply(&mut map, v6(110), Some(REAL)));
    }

    #[test]
    fn refresh_expires_peers_and_follows_pairing_changes() {
        let (mut t, mut map) = (PeerTracker::default(), HashMap::new());
        t.apply(&mut map, peer("pc", REAL, "169.254.1.1", 100), None);
        let pins = |p: Option<&str>| HashMap::from([("pc".to_string(), p.map(String::from))]);
        assert!(!t.refresh(&mut map, &pins(None), 101));
        assert!(t.refresh(&mut map, &pins(Some(REAL)), 101));
        assert!(map["pc"].trusted);
        assert!(t.refresh(&mut map, &pins(None), 102));
        assert!(!map["pc"].trusted);
        assert!(t.refresh(&mut map, &pins(None), 116));
        assert!(map.is_empty());
    }

    #[test]
    fn sources_are_matched_to_their_cable() {
        let a = iface("A", "169.254.20.30", "255.255.0.0");
        let b = iface("B", "192.168.50.1", "255.255.255.0");
        let both = [a.clone(), b.clone()];
        let find = |ip: &str, l: &[CableInterface]| {
            interface_for_source(ip.parse().unwrap(), l).map(|i| i.name.clone())
        };
        assert_eq!(find("169.254.1.1", &both).as_deref(), Some("A"));
        assert_eq!(find("192.168.50.2", &both).as_deref(), Some("B"));
        assert_eq!(find("192.168.1.9", &both), None);
        assert_eq!(find("192.168.50.1", &both), None); // ourselves
        // Automatic address there, manual address here: still listed so it can be explained.
        assert_eq!(find("169.254.1.1", &[b.clone()]).as_deref(), Some("B"));
        // ...unless it could belong to either of two cables.
        let c = iface("C", "10.0.0.1", "255.255.255.0");
        assert_eq!(find("169.254.1.1", &[b, c]), None);
        assert_eq!(find("169.254.1.1", &[]), None);
    }

    /// Joining is recorded only on success, and vanished adapters are forgotten.
    #[tokio::test]
    async fn multicast_membership_follows_the_adapters() {
        let open = || {
            let s = std::net::UdpSocket::bind("127.0.0.1:0")?;
            s.set_nonblocking(true)?;
            UdpSocket::from_std(s)
        };
        let joins = std::cell::Cell::new(0);
        let ok = |_: &UdpSocket, _: u32| {
            joins.set(joins.get() + 1);
            Ok(())
        };
        let fail = |_: &UdpSocket, _: u32| Err(std::io::Error::other("not ready"));
        let leave = |_: &UdpSocket, _: u32| Ok(());
        let mut l: Listener<u32> = Listener::new();
        let one = HashSet::from([7]);
        l.maintain(open, &one, false, fail, leave);
        assert!(l.joined.is_empty());
        l.maintain(open, &one, false, ok, leave);
        l.maintain(open, &one, false, ok, leave);
        assert_eq!(joins.get(), 1);
        l.maintain(open, &one, true, ok, leave);
        assert_eq!(joins.get(), 2);
        l.maintain(open, &HashSet::new(), false, ok, leave);
        assert!(l.joined.is_empty());
        l.maintain(open, &one, false, ok, leave);
        assert_eq!(joins.get(), 3);
        // Repeated receive errors reopen the socket, which joins again.
        for _ in 0..MAX_RECEIVE_ERRORS {
            l.note_result::<()>(Err(std::io::Error::other("broken")));
        }
        l.maintain(open, &one, false, ok, leave);
        assert_eq!(joins.get(), 4);
        assert_eq!(l.errors, 0);
    }
}
