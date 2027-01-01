#[cfg(not(target_os = "windows"))]
use if_addrs::IfAddr;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CableKind {
    Usb4Thunderbolt,
    DirectEthernet,
    UsbEthernetAdapter,
    UnknownWired,
    /// A phone on a USB cable with USB tethering turned on, seen from either end.
    PhoneUsb,
    /// Ethernet to a router or switch, shared with other computers. Wireless mode only.
    HomeNetwork,
    /// Wi-Fi, including a hotspot of this computer. Wireless mode only.
    Wifi,
}

impl CableKind {
    /// Other people's computers can be on it too. Not used in Wired mode.
    pub fn is_shared(self) -> bool {
        matches!(self, Self::HomeNetwork | Self::Wifi)
    }

    /// When a computer can be reached in two ways, the lower one is used: a cable beats Wi-Fi.
    pub fn rank(self) -> u8 {
        match self {
            Self::HomeNetwork => 1,
            Self::Wifi => 2,
            _ => 0,
        }
    }
}

/// Wired mode uses only cables between two computers. Wireless mode adds the local network, and
/// still uses such a cable when there is one.
static WIRELESS: AtomicBool = AtomicBool::new(false);

pub fn set_wireless(on: bool) {
    if WIRELESS.swap(on, Ordering::SeqCst) != on {
        // Waits for a scan that may still be using the old mode, then forgets it.
        let _scanning = SCANNING.lock().unwrap_or_else(|e| e.into_inner());
        *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        #[cfg(target_os = "windows")]
        crate::network::gateway::forget();
    }
}

pub fn is_wireless() -> bool {
    WIRELESS.load(Ordering::SeqCst)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CableInterface {
    pub name: String,
    /// What the hardware calls itself, e.g. `USB2.0 Ethernet Adapter`. May be empty.
    #[serde(default)]
    pub description: String,
    pub ip: String,
    pub netmask: String,
    /// Zero-config IPv6 link-local address with zone, e.g. `fe80::1%12`.
    pub ipv6_link_local: Option<String>,
    /// OS interface index; used as the IPv6 zone / scope id.
    pub if_index: u32,
    pub kind: CableKind,
    pub has_default_gateway: bool,
    pub is_link_local: bool,
    /// The IPv4 address was typed in, so computers on automatic addresses may not find this one
    /// (known on Windows only).
    #[serde(default)]
    pub fixed_address: bool,
    pub mtu: Option<u32>,
    pub speed_hint_mbps: Option<u32>,
    pub eligible_for_binding: bool,
    pub note: String,
}

/// Classify a network interface name across Windows 11, macOS, and Linux.
/// Returns `None` for loopback, Wi-Fi, VPN/tunnel, Docker, or virtual machine bridges.
fn classify_interface_name(name: &str) -> Option<CableKind> {
    let lower = name.to_lowercase();

    // "lo" must match exactly (or as "loopback"); as a substring it wrongly
    // excluded names like "Local Area Connection".
    if lower == "lo" || lower.starts_with("lo:") || lower.contains("loopback") {
        return None;
    }

    // What Android calls its end of a USB cable with tethering on. The names depend on the phone.
    if cfg!(target_os = "android") && ["rndis", "ncm", "usb"].iter().any(|p| lower.starts_with(p)) {
        return Some(CableKind::PhoneUsb);
    }

    let excluded = [
        "wlan", "wi-fi", "wifi", "wlp", "wlx", "awdl", "llw", "tun", "tap", "wg",
        "tailscale", "zerotier", "utun", "docker", "br-", "veth", "virbr", "vmnet", "vbox",
        "hyper-v", "wsl", "bluetooth", "bnep", "anpi", "awdl0", "ap1",
    ];
    if excluded.iter().any(|p| lower.contains(p)) {
        return None;
    }

    if lower.contains("thunderbolt")
        || lower.contains("usb4")
        || lower.starts_with("tb")
        || (cfg!(target_os = "macos") && lower.starts_with("bridge0"))
    {
        return Some(CableKind::Usb4Thunderbolt);
    }

    if lower.starts_with("enx")
        || lower.contains("usb")
        || lower.contains("asix")
        || lower.contains("realtek")
        || lower.contains("ax88179")
        || lower.contains("rtl815")
    {
        return Some(CableKind::UsbEthernetAdapter);
    }

    if lower.starts_with("eth")
        || lower.starts_with("enp")
        || lower.starts_with("eno")
        || lower.starts_with("ens")
        || lower.contains("ethernet")
        || (cfg!(target_os = "macos") && lower.starts_with("en"))
    {
        return Some(CableKind::DirectEthernet);
    }

    None
}

/// Driver descriptions of adapters that are not a cable socket: VPN clients, virtual
/// machines, radios, phone tethering and Windows' own software adapters.
const NOT_A_CABLE: &[&str] = &[
    // Virtual machines, containers and bridges
    "virtual", "hyper-v", "vmware", "vswitch", "multiplexor", "mac bridge",
    // VPN and overlay networks (most also say "virtual"; these are the ones that may not)
    "vpn", "tap-", "wintun", "wireguard", "wiresock", "tailscale", "zerotier", "hamachi",
    "anyconnect", "cisco secure client", "fortinet", "pangp", "globalprotect", "juniper",
    "pulse secure", "check point", "sonicwall", "netextender", "nordlynx", "mullvad",
    "zscaler", "netskope", "cloudflare", "tunnel", "teredo", "isatap", "6to4", "ip-https",
    // Radios and phones
    "wi-fi", "wifi", "wireless", "wlan", "802.11", "bluetooth", "mobile broadband", "wwan",
    "cellular", "apple mobile device", "internet sharing",
    // Built-in software adapters
    "wan miniport", "loopback", "npcap", "kernel debug",
];

/// Everything Windows tells us about an adapter that matters for "is this a cable?".
pub struct WindowsAdapterFacts<'a> {
    pub name: &'a str,
    pub description: &'a str,
    /// IANA interface type (`IfType`).
    pub if_type: u32,
    pub is_tunnel: bool,
    /// `None` when Windows could not say.
    pub is_hardware: Option<bool>,
}

/// Classify a Windows adapter by type and driver description. The display name can be
/// changed or localized, so it is used only when the driver gives no description.
pub fn classify_windows_adapter(a: &WindowsAdapterFacts) -> Option<CableKind> {
    // Ethernet, plus the retired Fast/Gigabit Ethernet types some old drivers still report.
    const ETHERNET_TYPES: [u32; 4] = [6, 62, 69, 117];

    if a.is_tunnel {
        return None;
    }
    let desc = a.description.trim().to_lowercase();
    if desc.is_empty() {
        // Wi-Fi (71), PPP (23), loopback (24), virtual (53) and tunnels (131) are never cables.
        if matches!(a.if_type, 23 | 24 | 53 | 71 | 131 | 243 | 244) || a.is_hardware == Some(false) {
            return None;
        }
        return classify_interface_name(a.name);
    }
    // Before the list below, which has "internet sharing" in it: Windows calls phones
    // "Remote NDIS based Internet Sharing Device".
    if ETHERNET_TYPES.contains(&a.if_type) && ["remote ndis", "rndis", "usbncm"].iter().any(|p| desc.contains(p)) {
        return Some(CableKind::PhoneUsb);
    }
    if NOT_A_CABLE.iter().any(|p| desc.contains(p)) {
        return None;
    }
    if !ETHERNET_TYPES.contains(&a.if_type) {
        return None;
    }
    // PC-to-PC networking over USB4 / Thunderbolt. There is no network card behind it, so
    // the hardware flag is not required here.
    if desc.contains("thunderbolt") || desc.contains("usb4") {
        return Some(CableKind::Usb4Thunderbolt);
    }
    if a.is_hardware == Some(false) {
        return None;
    }
    let usb = ["usb", "asix", "ax88", "rtl815", "lan95", "lan78", "displaylink", "surface ethernet"];
    if usb.iter().any(|p| desc.contains(p)) {
        return Some(CableKind::UsbEthernetAdapter);
    }
    Some(CableKind::DirectEthernet)
}

pub fn is_ipv4_link_local(ip: &Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 169 && o[1] == 254
}

pub fn is_ipv4_private_direct(ip: &Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 10 || (o[0] == 192 && o[1] == 168) || (o[0] == 172 && (16..=31).contains(&o[1]))
}

pub fn same_subnet_v4(a: Ipv4Addr, b: Ipv4Addr, mask: Ipv4Addr) -> bool {
    let au = u32::from(a);
    let bu = u32::from(b);
    let mu = u32::from(mask);
    (au & mu) == (bu & mu)
}

/// The addresses of one eligible cable adapter.
#[derive(Debug, Clone)]
struct CableLink {
    if_index: u32,
    shared: bool,
    v4: Vec<(Ipv4Addr, Ipv4Addr)>,
    v6_link_local: Vec<Ipv6Addr>,
}

impl CableLink {
    /// Whether an IPv4 host is directly reachable on this link. Link-local hosts count only
    /// if this adapter itself has a link-local address.
    fn reaches_v4(&self, peer: Ipv4Addr) -> bool {
        self.v4.iter().any(|(ip, mask)| {
            (!mask.is_unspecified() && same_subnet_v4(*ip, peer, *mask))
                || (is_ipv4_link_local(ip) && is_ipv4_link_local(&peer))
        })
    }
}

/// One look at the adapters. Shared so that connections, discovery and diagnostics do not
/// each query the system.
struct Snapshot {
    taken: Instant,
    interfaces: Vec<CableInterface>,
    links: Vec<CableLink>,
}

/// Oldest snapshot the connection check may rely on.
const GATE_MAX_AGE: Duration = Duration::from_secs(3);
/// An unknown address triggers a new scan, but no more often than this, so a stream of
/// unwanted connections cannot keep the PC busy scanning.
const GATE_MIN_RESCAN: Duration = Duration::from_millis(250);

static CURRENT: Mutex<Option<Arc<Snapshot>>> = Mutex::new(None);
/// Held during a scan so simultaneous callers share it. Readers happy with the current
/// snapshot only touch CURRENT and never wait for a scan.
static SCANNING: Mutex<()> = Mutex::new(());

fn snapshot(max_age: Duration) -> Arc<Snapshot> {
    let current = || {
        CURRENT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .filter(|s| s.taken.elapsed() <= max_age)
    };
    if let Some(s) = current() {
        return s;
    }
    let _scanning = SCANNING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = current() {
        return s;
    }
    let taken = Instant::now();
    let wireless = is_wireless();
    #[allow(unused_mut)]
    let mut adapters = list_raw_adapters();
    // Only wired mode turns a cable away because of a router.
    #[cfg(target_os = "windows")]
    if !wireless {
        adapters.retain(|a| classify_adapter(a).is_some());
        crate::network::gateway::drop_silent_routers(&mut adapters);
    }
    let (interfaces, links) = scan_adapters(adapters, wireless);
    let fresh = Arc::new(Snapshot { taken, interfaces, links });
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(fresh.clone());
    fresh
}

/// Run a check against the shared snapshot, looking again if it fails on an old one: the
/// cable may have been plugged in a moment ago.
fn check_links(check: impl Fn(&[CableLink]) -> bool) -> bool {
    let snap = snapshot(GATE_MAX_AGE);
    if check(&snap.links) {
        return true;
    }
    if snap.taken.elapsed() < GATE_MIN_RESCAN {
        return false;
    }
    check(&snapshot(GATE_MIN_RESCAN).links)
}

fn is_ipv6_link_local(ip: &Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xffc0) == 0xfe80
}

/// Undo IPv4-mapped IPv6 (`::ffff:a.b.c.d`), which dual-stack sockets report.
fn unmapped(addr: SocketAddr) -> SocketAddr {
    match addr {
        SocketAddr::V6(a) => match a.ip().to_ipv4_mapped() {
            Some(v4) => SocketAddr::new(IpAddr::V4(v4), a.port()),
            None => addr,
        },
        v4 => v4,
    }
}

fn peer_on_links(links: &[CableLink], peer: SocketAddr) -> bool {
    match unmapped(peer) {
        SocketAddr::V4(p) => links.iter().any(|l| l.reaches_v4(*p.ip())),
        SocketAddr::V6(p) => {
            is_ipv6_link_local(p.ip())
                && p.scope_id() != 0
                && links
                    .iter()
                    .any(|l| l.if_index == p.scope_id() && !l.v6_link_local.is_empty())
        }
    }
}

fn connection_on_links(links: &[CableLink], local: SocketAddr, peer: SocketAddr) -> bool {
    match (unmapped(local), unmapped(peer)) {
        (SocketAddr::V4(l), SocketAddr::V4(p)) => links
            .iter()
            .any(|c| c.v4.iter().any(|(ip, _)| ip == l.ip()) && c.reaches_v4(*p.ip())),
        (SocketAddr::V6(l), SocketAddr::V6(p)) => {
            let local_ip = clean_link_local(*l.ip());
            if !is_ipv6_link_local(&local_ip) || !is_ipv6_link_local(p.ip()) {
                return false;
            }
            // The zone names the adapter. Some systems fill it in on only one of the two.
            let zone = match (l.scope_id(), p.scope_id()) {
                (0, 0) => return false,
                (0, z) | (z, 0) => z,
                (a, b) if a == b => a,
                _ => return false,
            };
            links
                .iter()
                .any(|c| c.if_index == zone && c.v6_link_local.contains(&local_ip))
        }
        _ => false,
    }
}

/// Cable-only check when only the other side's address is known. IPv4 must be on the
/// subnet of an eligible cable adapter; IPv6 must be link-local (never routable) with the
/// zone of one. For an accepted connection use [`is_connection_on_cable`], which is stricter.
pub fn is_peer_on_cable(addr: SocketAddr) -> bool {
    check_links(|links| peer_on_links(links, addr))
}

/// The adapter and own address to use for reaching this computer. Left to itself, the system
/// goes by the address alone and takes Wi-Fi or a VPN if that uses the same range as the cable.
/// `None` if no adapter or more than one leads there: then the system decides.
fn way_to(links: &[CableLink], peer: SocketAddr) -> Option<(u32, Option<Ipv4Addr>)> {
    match unmapped(peer) {
        SocketAddr::V4(p) => {
            let mut ways = links.iter().filter(|l| l.reaches_v4(*p.ip()));
            let (link, None) = (ways.next()?, ways.next()) else { return None };
            let own = link.v4.iter().find(|(ip, mask)| !mask.is_unspecified() && same_subnet_v4(*ip, *p.ip(), *mask));
            let own = own.or_else(|| link.v4.iter().find(|(ip, _)| is_ipv4_link_local(ip)))?;
            Some((link.if_index, Some(own.0)))
        }
        SocketAddr::V6(p) => links.iter().find(|l| l.if_index == p.scope_id()).map(|l| (l.if_index, None)),
    }
}

/// Connect to another computer over the adapter it is on.
pub async fn connect(peer: SocketAddr) -> std::io::Result<tokio::net::TcpStream> {
    let find = move || {
        let snap = snapshot(GATE_MAX_AGE);
        let (index, own) = way_to(&snap.links, peer)?;
        let name = snap.interfaces.iter().find(|i| i.if_index == index).map(|i| i.name.clone()).unwrap_or_default();
        Some((index, name, own))
    };
    let way = tokio::task::spawn_blocking(find).await.ok().flatten();
    let socket = if peer.is_ipv4() { tokio::net::TcpSocket::new_v4()? } else { tokio::net::TcpSocket::new_v6()? };
    if let Some((_index, _name, own)) = way {
        // On Linux and Macs the own address does not decide which adapter is used.
        // Linux before 5.7 does not let a normal user choose; the route decides there.
        // Without this, Android may use mobile data to look for a computer on the Wi-Fi.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        if let Err(e) = socket.bind_device(Some(_name.as_bytes())) {
            log::info!("Could not choose the adapter {_name}: {e}");
        }
        #[cfg(target_os = "macos")]
        {
            let (s, index) = (socket2::SockRef::from(&socket), std::num::NonZeroU32::new(_index));
            if peer.is_ipv4() {
                s.bind_device_by_index_v4(index)?;
            } else {
                s.bind_device_by_index_v6(index)?;
            }
        }
        if let Some(ip) = own {
            socket.bind((ip, 0).into())?;
        }
    }
    socket.connect(peer).await
}

/// Whether an accepted connection arrived over a network that others can be on.
pub fn is_connection_shared(local: SocketAddr, peer: SocketAddr) -> bool {
    let shared: Vec<CableLink> = snapshot(GATE_MAX_AGE).links.iter().filter(|l| l.shared).cloned().collect();
    connection_on_links(&shared, local, peer)
}

/// Cable-only gate for an accepted connection: it must have arrived at the exact address
/// of an eligible cable adapter, from a host on that same cable. The peer address alone is
/// not enough, because a Wi-Fi network can use the same address range as the cable.
pub fn is_connection_on_cable(local: SocketAddr, peer: SocketAddr) -> bool {
    check_links(|links| connection_on_links(links, local, peer))
}

/// Parse a peer address string, accepting scoped IPv6 such as `fe80::1%12`.
pub fn peer_socket_addr(ip: &str, port: u16) -> std::io::Result<SocketAddr> {
    use std::io::{Error, ErrorKind};
    if let Some((addr, scope)) = ip.split_once('%') {
        let v6: Ipv6Addr = addr
            .parse()
            .map_err(|_| Error::new(ErrorKind::InvalidInput, "invalid IPv6 address"))?;
        let scope: u32 = scope
            .parse()
            .map_err(|_| Error::new(ErrorKind::InvalidInput, "invalid IPv6 zone"))?;
        return Ok(SocketAddr::V6(std::net::SocketAddrV6::new(v6, port, 0, scope)));
    }
    let parsed: IpAddr = ip
        .parse()
        .map_err(|_| Error::new(ErrorKind::InvalidInput, "invalid peer IP"))?;
    Ok(SocketAddr::new(parsed, port))
}

#[cfg(target_os = "linux")]
fn read_interface_mtu(name: &str) -> Option<u32> {
    let path = format!("/sys/class/net/{name}/mtu");
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// 0 or -1 means the driver does not know.
#[cfg(target_os = "linux")]
fn read_speed(name: &str) -> Option<u32> {
    let text = std::fs::read_to_string(format!("/sys/class/net/{name}/speed")).ok()?;
    text.trim().parse::<i64>().ok().filter(|&s| s > 0).map(|s| s as u32)
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn read_speed(_name: &str) -> Option<u32> {
    None
}

/// `ifconfig` is cached so periodic scans don't start a process per adapter each time.
#[cfg(target_os = "macos")]
fn read_interface_mtu(name: &str) -> Option<u32> {
    static CACHE: Mutex<Vec<(String, Instant, Option<u32>)>> = Mutex::new(Vec::new());
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    guard.retain(|(_, at, _)| at.elapsed() < Duration::from_secs(30));
    if let Some((_, _, mtu)) = guard.iter().find(|(n, _, _)| n == name) {
        return *mtu;
    }
    let mtu = quiet_command("/sbin/ifconfig")
        .arg(name)
        .output()
        .ok()
        .and_then(|o| parse_ifconfig_mtu(&String::from_utf8_lossy(&o.stdout)));
    guard.push((name.to_string(), Instant::now(), mtu));
    mtu
}

/// The number after `mtu` in `ifconfig <name>` output.
pub fn parse_ifconfig_mtu(text: &str) -> Option<u32> {
    let (_, rest) = text.split_once("mtu ")?;
    rest.split_whitespace().next()?.parse().ok()
}

/// Build a `Command` that never flashes a console window on Windows.
pub fn quiet_command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn read_interface_mtu(_name: &str) -> Option<u32> {
    None
}

/// One active network adapter as reported by the OS, before deciding whether it is a cable.
pub struct RawAdapter {
    pub name: String,
    /// Driver description (Windows) or hardware port name (macOS). May be empty.
    pub description: String,
    pub index: u32,
    pub v4: Vec<(Ipv4Addr, Ipv4Addr)>,
    pub v6_link_local: Vec<Ipv6Addr>,
    pub has_gateway: bool,
    /// Routers typed into the network settings, if that is the only kind this adapter has
    /// (known on Windows only). They may not be there: see `network::gateway`.
    pub manual_gateways: Vec<Ipv4Addr>,
    pub mtu: Option<u32>,
    /// IANA interface type. 0 where the OS does not provide it.
    pub if_type: u32,
    pub is_tunnel: bool,
    /// Backed by real hardware; `None` if the OS does not say.
    pub is_hardware: Option<bool>,
    /// Whether IPv4 or IPv6 is switched on for this adapter at all.
    pub ip_enabled: bool,
    /// IPv4 address assigned automatically (known on Windows only).
    pub ipv4_automatic: bool,
    /// The hardware address is a random one and not from a maker; `None` if the OS does not say.
    pub made_up_address: Option<bool>,
    /// What the hardware says it runs at right now.
    pub speed_mbps: Option<u32>,
}

/// Windows uses a direct `GetAdaptersAddresses` call because `if-addrs` dropped USB
/// Ethernet adapters that Windows reports as Up with a Preferred address.
#[cfg(target_os = "windows")]
fn list_raw_adapters() -> Vec<RawAdapter> {
    crate::network::win_addrs::list_adapters()
}

/// Interfaces named in the kernel's IPv4 routing table that carry a default route
/// (`/proc/net/route`: Iface, Destination, Gateway, Flags, ...; RTF_GATEWAY = 0x2).
pub fn parse_proc_net_route(text: &str) -> Vec<String> {
    text.lines()
        .skip(1)
        .filter_map(|l| {
            let c: Vec<&str> = l.split_whitespace().collect();
            if c.len() >= 4 && c[1] == "00000000" {
                let flags = u32::from_str_radix(c[3], 16).ok()?;
                if flags & 0x2 != 0 {
                    return Some(c[0].to_string());
                }
            }
            None
        })
        .collect()
}

/// Same for `/proc/net/ipv6_route`: dest(32 hex) plen src splen nexthop metric refcnt use flags iface.
pub fn parse_proc_net_ipv6_route(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| {
            let c: Vec<&str> = l.split_whitespace().collect();
            if c.len() >= 10 && c[0] == "00000000000000000000000000000000" && c[1] == "00" {
                let flags = u32::from_str_radix(c[8], 16).ok()?;
                if flags & 0x2 != 0 {
                    return Some(c[9].to_string());
                }
            }
            None
        })
        .collect()
}

/// Interfaces with a default route in macOS `netstat -rn` output (IPv4 and IPv6 tables).
///
/// The primary route is not enough: with a VPN, or with Wi-Fi preferred, an office
/// Ethernet port only has a secondary, interface-scoped default route (flag `I`). Entries
/// that do not lead to a router are ignored, because macOS also adds them to plain cables:
/// a gateway of `link#N` (on-link), and `fe80::%en5` (a zone with no host).
pub fn parse_netstat_default_routes(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // Older versions have two more columns (Refs, Use) before the interface name.
    let mut netif_column = 3;
    for line in text.lines() {
        let c: Vec<&str> = line.split_whitespace().collect();
        if c.first() == Some(&"Destination") {
            netif_column = c.iter().position(|h| *h == "Netif").unwrap_or(3);
            continue;
        }
        if c.len() <= netif_column || c[0] != "default" {
            continue;
        }
        let (gateway, flags, netif) = (c[1], c[2], c[netif_column]);
        let no_router = gateway.starts_with("link#")
            || gateway.split('%').next() == Some("fe80::")
            || !flags.contains('G');
        let vpn = ["utun", "ipsec", "ppp", "tun", "tap"].iter().any(|p| netif.starts_with(p));
        if !no_router && !vpn && !out.iter().any(|n| n == netif) {
            out.push(netif.to_string());
        }
    }
    out
}

/// Output of `networksetup -listallhardwareports`: pairs of (hardware port, device).
pub fn parse_macos_hardware_ports(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut port: Option<String> = None;
    for l in text.lines() {
        let l = l.trim();
        if let Some(p) = l.strip_prefix("Hardware Port:") {
            port = Some(p.trim().to_string());
        } else if let Some(d) = l.strip_prefix("Device:") {
            if let Some(p) = port.take() {
                out.push((p, d.trim().to_string()));
            }
        }
    }
    out
}

/// BSD stacks (macOS) embed the zone in the second segment of a link-local address
/// (`fe80:4::1`). The scope id is carried separately, so strip it.
pub fn clean_link_local(ip: Ipv6Addr) -> Ipv6Addr {
    let mut s = ip.segments();
    s[1] = 0;
    Ipv6Addr::from(s)
}

/// Names of interfaces that carry a default route, i.e. face a router.
#[cfg(target_os = "linux")]
fn default_route_interfaces() -> Vec<String> {
    let mut v = std::fs::read_to_string("/proc/net/route")
        .map(|t| parse_proc_net_route(&t))
        .unwrap_or_default();
    v.extend(
        std::fs::read_to_string("/proc/net/ipv6_route")
            .map(|t| parse_proc_net_ipv6_route(&t))
            .unwrap_or_default(),
    );
    v
}

#[cfg(target_os = "macos")]
fn default_route_interfaces() -> Vec<String> {
    let mut v = Vec::new();
    for family in ["inet", "inet6"] {
        if let Ok(o) = quiet_command("/usr/sbin/netstat").args(["-rn", "-f", family]).output() {
            v.extend(parse_netstat_default_routes(&String::from_utf8_lossy(&o.stdout)));
        }
    }
    v
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn default_route_interfaces() -> Vec<String> {
    Vec::new()
}

#[cfg(target_os = "linux")]
fn made_up_address(name: &str) -> Option<bool> {
    let mac = std::fs::read_to_string(format!("/sys/class/net/{name}/address")).ok()?;
    u8::from_str_radix(mac.get(..2)?, 16).ok().map(|b| b & 2 != 0)
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn made_up_address(_name: &str) -> Option<bool> {
    None
}

/// Refine a name-based guess with what the OS knows: Wi-Fi radios, phone tethering and
/// USB-attached NICs cannot be told apart from the name alone on Linux and macOS.
#[cfg(target_os = "linux")]
fn refine_kind_for_os(name: &str, kind: CableKind) -> Option<CableKind> {
    let base = format!("/sys/class/net/{name}");
    if std::path::Path::new(&format!("{base}/wireless")).exists()
        || std::path::Path::new(&format!("{base}/phy80211")).exists()
    {
        return None;
    }
    // Phones. Real USB network adapters use the second driver too, but have a maker's address.
    if let Ok(driver) = std::fs::read_link(format!("{base}/device/driver")) {
        if driver.ends_with("rndis_host") || (driver.ends_with("cdc_ncm") && made_up_address(name) == Some(true)) {
            return Some(CableKind::PhoneUsb);
        }
    }
    if kind == CableKind::DirectEthernet {
        if let Ok(link) = std::fs::read_link(format!("{base}/device/subsystem")) {
            if link.ends_with("usb") {
                return Some(CableKind::UsbEthernetAdapter);
            }
        }
    }
    Some(kind)
}

/// The hardware port name macOS shows for a device, e.g. `USB 10/100/1000 LAN` for `en5`.
#[cfg(target_os = "macos")]
fn macos_port_name(device: &str) -> Option<String> {
    macos_port(device).0
}

/// The port name, and whether macOS named any ports at all.
#[cfg(target_os = "macos")]
fn macos_port(device: &str) -> (Option<String>, bool) {
    static CACHE: Mutex<Option<(Instant, Vec<(String, String)>)>> = Mutex::new(None);
    let find = |ports: &[(String, String)]| {
        ports.iter().find(|(_, d)| d == device).map(|(p, _)| p.clone())
    };
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, ports)) = guard.as_ref() {
        let age = at.elapsed();
        let found = find(ports);
        // Look again soon if the device is new: it may be an adapter that was just plugged in.
        if (found.is_some() && age < Duration::from_secs(60)) || age < Duration::from_secs(5) {
            return (found, !ports.is_empty());
        }
    }
    let ports = quiet_command("/usr/sbin/networksetup")
        .arg("-listallhardwareports")
        .output()
        .map(|o| parse_macos_hardware_ports(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default();
    let found = (find(&ports), !ports.is_empty());
    *guard = Some((Instant::now(), ports));
    found
}

#[cfg(target_os = "macos")]
fn refine_kind_for_os(name: &str, kind: CableKind) -> Option<CableKind> {
    let port = match macos_port(name) {
        (Some(port), _) => port,
        // Not a port: Macs with a T2 chip talk to it over an internal `en` device that is always on.
        (None, true) => return None,
        (None, false) => return Some(kind),
    };
    let p = port.to_lowercase();
    if p.contains("wi-fi") || p.contains("airport") || p.contains("iphone") || p.contains("ipad") || p.contains("bluetooth") || p.contains("ibridge") || p.contains("t2 controller") {
        None
    } else if p.contains("thunderbolt bridge") {
        Some(CableKind::Usb4Thunderbolt)
    } else if p.contains("usb") {
        Some(CableKind::UsbEthernetAdapter)
    } else {
        Some(kind)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn refine_kind_for_os(_name: &str, kind: CableKind) -> Option<CableKind> {
    Some(kind)
}

#[cfg(target_os = "windows")]
fn classify_adapter(ad: &RawAdapter) -> Option<CableKind> {
    let kind = classify_windows_adapter(&WindowsAdapterFacts {
        name: &ad.name,
        description: &ad.description,
        if_type: ad.if_type,
        is_tunnel: ad.is_tunnel,
        is_hardware: ad.is_hardware,
    })?;
    // Network adapters on USB can run on this driver of Windows too, but have a maker's address.
    if kind == CableKind::PhoneUsb && ad.made_up_address == Some(false) && ad.description.to_lowercase().contains("usbncm") {
        return Some(CableKind::UsbEthernetAdapter);
    }
    Some(kind)
}

#[cfg(not(target_os = "windows"))]
fn classify_adapter(ad: &RawAdapter) -> Option<CableKind> {
    classify_interface_name(&ad.name).and_then(|k| refine_kind_for_os(&ad.name, k))
}

#[cfg(not(target_os = "windows"))]
fn list_raw_adapters() -> Vec<RawAdapter> {
    let Ok(addrs) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let routed = default_route_interfaces();
    let mut out: Vec<RawAdapter> = Vec::new();
    for i in addrs {
        if i.is_loopback() {
            continue;
        }
        let pos = match out.iter().position(|a| a.name == i.name) {
            Some(p) => p,
            None => {
                let wired = classify_interface_name(&i.name).is_some();
                let speed_mbps = read_speed(&i.name);
                #[cfg(target_os = "macos")]
                let description = macos_port_name(&i.name).unwrap_or_default();
                #[cfg(not(target_os = "macos"))]
                let description = String::new();
                out.push(RawAdapter {
                    name: i.name.clone(),
                    description,
                    index: i.index.unwrap_or(0),
                    v4: Vec::new(),
                    v6_link_local: Vec::new(),
                    // Android does not tell, so a network cable there counts as one to a router.
                    has_gateway: routed.contains(&i.name) || (cfg!(target_os = "android") && i.name.starts_with("eth")),
                    manual_gateways: Vec::new(),
                    mtu: if wired { read_interface_mtu(&i.name) } else { None },
                    if_type: 0,
                    is_tunnel: false,
                    is_hardware: None,
                    ip_enabled: true,
                    ipv4_automatic: false,
                    made_up_address: made_up_address(&i.name),
                    speed_mbps,
                });
                out.len() - 1
            }
        };
        match i.addr {
            IfAddr::V4(v4) => out[pos].v4.push((v4.ip, v4.netmask)),
            IfAddr::V6(v6) => {
                if is_ipv6_link_local(&v6.ip) {
                    out[pos].v6_link_local.push(clean_link_local(v6.ip));
                }
            }
        }
    }
    out
}

/// Wi-Fi radios, and the adapter Windows creates for its mobile hotspot.
#[cfg(target_os = "windows")]
fn is_wifi(ad: &RawAdapter) -> bool {
    const IEEE80211: u32 = 71;
    ad.if_type == IEEE80211
        && !ad.is_tunnel
        && (ad.is_hardware != Some(false) || ad.description.to_lowercase().contains("wi-fi direct"))
}

/// What makers call the hotspot of a phone, apart from `wlan1`.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn is_phone_hotspot(name: &str) -> bool {
    let digit = |rest: &str| rest.starts_with(|c: char| c.is_ascii_digit());
    name.starts_with("swlan") || name.starts_with("softap") || name.strip_prefix("ap").is_some_and(|r| digit(r) || r.starts_with("_br"))
}

#[cfg(not(target_os = "windows"))]
fn is_wifi(ad: &RawAdapter) -> bool {
    let port = ad.description.to_lowercase();
    // Internet Sharing on a Mac. Virtual machines use such a bridge too, with other addresses.
    let sharing = ad.name.starts_with("bridge1") && ad.v4.iter().any(|(ip, _)| ip.octets() == [192, 168, 2, 1]);
    sharing
        || ad.name.starts_with("wl")
        || (cfg!(target_os = "android") && is_phone_hotspot(&ad.name))
        || port.contains("wi-fi")
        || port.contains("airport")
        || std::path::Path::new(&format!("/sys/class/net/{}/phy80211", ad.name)).exists()
}

/// With a virtual machine host, the computer's own network port is behind a virtual switch. Only
/// one that leads to a router is the real network.
fn is_switched_network(ad: &RawAdapter) -> bool {
    ad.has_gateway && ad.description.to_lowercase().starts_with("hyper-v virtual ethernet adapter")
}

/// What an adapter is used as, or `None` if it is not used in this mode at all.
fn role(ad: &RawAdapter, wireless: bool) -> Option<CableKind> {
    match classify_adapter(ad) {
        // Mobile routers on USB look the same, except that they have a maker's address. Other
        // people's devices can be behind those.
        Some(CableKind::PhoneUsb) if ad.made_up_address == Some(false) => wireless.then_some(CableKind::HomeNetwork),
        // The phone gives out the addresses, so it looks like a router.
        Some(CableKind::PhoneUsb) => Some(CableKind::PhoneUsb),
        Some(_) if wireless && ad.has_gateway => Some(CableKind::HomeNetwork),
        Some(kind) => Some(kind),
        None if wireless && is_wifi(ad) => Some(CableKind::Wifi),
        None if wireless && is_switched_network(ad) => Some(CableKind::HomeNetwork),
        None => None,
    }
}

/// Enumerate all physical wired interfaces that could carry a direct PC-to-PC cable.
/// An adapter is eligible as soon as it has an IPv6 link-local address (automatic on
/// every wired link) or a usable IPv4 address, and it does not face a router.
///
/// Results may be up to a second old: callers on different timers share one scan. This can
/// run system commands on macOS, so call it from a blocking thread.
pub fn scan_cable_interfaces() -> Vec<CableInterface> {
    snapshot(Duration::from_secs(1)).interfaces.clone()
}

fn scan_adapters(adapters: Vec<RawAdapter>, wireless: bool) -> (Vec<CableInterface>, Vec<CableLink>) {
    let mut results = Vec::new();
    let mut links = Vec::new();

    for ad in adapters {
        let Some(kind) = role(&ad, wireless) else {
            continue;
        };
        let v4s: Vec<(Ipv4Addr, Ipv4Addr)> =
            ad.v4.iter().copied().filter(|(ip, _)| !ip.is_loopback()).collect();
        let v6 = ad.v6_link_local.first().copied().filter(|_| ad.index != 0);
        let v6_ok = v6.is_some();
        // Plugged in but without an address yet is worth showing. An adapter with IP switched
        // off (for example one handed over to a virtual switch) never gets one.
        if !ad.ip_enabled {
            continue;
        }

        let best_v4 = v4s
            .iter()
            .find(|(ip, _)| is_ipv4_link_local(ip))
            .or_else(|| v4s.iter().find(|(ip, _)| is_ipv4_private_direct(ip)))
            .or_else(|| v4s.first())
            .copied();
        let v4_ok = best_v4
            .map(|(ip, _)| is_ipv4_link_local(&ip) || is_ipv4_private_direct(&ip))
            .unwrap_or(false);
        let v4_link_local = best_v4.map(|(ip, _)| is_ipv4_link_local(&ip)).unwrap_or(false);

        let eligible = (kind.is_shared() || kind == CableKind::PhoneUsb || !ad.has_gateway) && (v4_ok || v6_ok);
        let note = if kind == CableKind::PhoneUsb {
            if eligible { "USB cable, ready" } else { "Waiting for an address" }.to_string()
        } else if kind.is_shared() {
            if eligible { "Local network, ready" } else { "Waiting for an address" }.to_string()
        } else if ad.has_gateway {
            "Goes to a router, not directly to another computer".to_string()
        } else if v6_ok && !v4_ok {
            "Direct cable, ready".to_string()
        } else if v4_link_local {
            "Direct cable, automatic address".to_string()
        } else if v4_ok {
            "Direct cable, address set manually or by the other computer".to_string()
        } else {
            "Waiting for an address".to_string()
        };

        let (ip, netmask) = match best_v4 {
            Some((ip, mask)) => (IpAddr::V4(ip).to_string(), IpAddr::V4(mask).to_string()),
            None => match v6 {
                Some(a) => (a.to_string(), "/64".to_string()),
                None => (String::new(), String::new()),
            },
        };

        if eligible {
            links.push(CableLink {
                if_index: ad.index,
                shared: kind.is_shared(),
                v4: v4s.clone(),
                v6_link_local: if v6_ok { ad.v6_link_local.clone() } else { Vec::new() },
            });
        }

        results.push(CableInterface {
            name: ad.name.clone(),
            description: ad.description.clone(),
            ip,
            netmask,
            ipv6_link_local: v6.map(|a| format!("{a}%{}", ad.index)),
            if_index: ad.index,
            kind,
            has_default_gateway: ad.has_gateway,
            is_link_local: v4_link_local || (!v4_ok && v6_ok),
            fixed_address: cfg!(target_os = "windows") && kind != CableKind::PhoneUsb && !ad.ipv4_automatic && best_v4.is_some() && !v4_link_local,
            mtu: ad.mtu,
            speed_hint_mbps: ad.speed_mbps,
            eligible_for_binding: eligible,
            note,
        });
    }

    results.sort_by_key(|i| {
        (
            !i.eligible_for_binding,
            match (i.kind, i.is_link_local) {
                (CableKind::Usb4Thunderbolt, true) => 0,
                (CableKind::Usb4Thunderbolt, false) => 1,
                (CableKind::DirectEthernet, true) => 2,
                (CableKind::UsbEthernetAdapter, true) => 3,
                (CableKind::PhoneUsb, _) => 4,
                (CableKind::HomeNetwork, _) => 5,
                (CableKind::Wifi, _) => 6,
                _ => 4,
            },
        )
    });
    (results, links)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_default_route_parsing() {
        let v4 = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n\
                  eth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\n\
                  enx1\t0000FEA9\t00000000\t0001\t0\t0\t1000\t0000FFFF\n";
        assert_eq!(parse_proc_net_route(v4), vec!["eth0".to_string()]);
        let v6 = "00000000000000000000000000000000 00 00000000000000000000000000000000 00 fe800000000000000000000000000001 00000064 00000001 00000000 00000003 wlp2s0\n\
                  fe800000000000000000000000000000 40 00000000000000000000000000000000 00 00000000000000000000000000000000 00000100 00000001 00000000 00000001 enx1\n";
        assert_eq!(parse_proc_net_ipv6_route(v6), vec!["wlp2s0".to_string()]);
    }

    #[test]
    fn macos_parsing() {
        let ifc = "en5: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500\n\toptions=404<VLAN_MTU,CHANNEL_IO>\n";
        assert_eq!(parse_ifconfig_mtu(ifc), Some(1500));
        assert_eq!(parse_ifconfig_mtu("ifconfig: interface en9 does not exist"), None);
        let hw = "Hardware Port: Wi-Fi\nDevice: en0\nEthernet Address: aa\n\nHardware Port: Thunderbolt Bridge\nDevice: bridge0\nEthernet Address: N/A\n\nHardware Port: USB 10/100/1000 LAN\nDevice: en5\n";
        assert_eq!(
            parse_macos_hardware_ports(hw),
            vec![
                ("Wi-Fi".into(), "en0".into()),
                ("Thunderbolt Bridge".into(), "bridge0".into()),
                ("USB 10/100/1000 LAN".into(), "en5".into())
            ]
        );
    }

    /// Every Mac has `fe80::1` on `lo0`. If it is missing, so are the addresses of its cables,
    /// and the Mac turns away every computer that connects over one.
    #[cfg(target_os = "macos")]
    #[test]
    fn automatic_ipv6_addresses_are_listed() {
        let all = if_addrs::get_if_addrs().unwrap();
        assert!(all.iter().any(|i| matches!(&i.addr, IfAddr::V6(a) if is_ipv6_link_local(&a.ip))), "{all:?}");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn a_mobile_router_on_usb_is_a_shared_network_and_a_phone_is_not() {
        let role = |made_up_address, wireless| {
            let ad = RawAdapter { made_up_address, has_gateway: true, ..raw("Ethernet 9", "Remote NDIS based Internet Sharing Device") };
            role(&ad, wireless)
        };
        assert_eq!(role(Some(true), false), Some(CableKind::PhoneUsb));
        assert_eq!(role(None, true), Some(CableKind::PhoneUsb));
        assert_eq!(role(Some(false), false), None);
        assert_eq!(role(Some(false), true), Some(CableKind::HomeNetwork));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn a_network_adapter_on_the_driver_for_phones_is_still_a_cable() {
        let ad = |made_up_address| RawAdapter { made_up_address, ..raw("Ethernet 7", "UsbNcm Host Device") };
        assert_eq!(role(&ad(Some(false)), false), Some(CableKind::UsbEthernetAdapter));
        assert_eq!(role(&ad(Some(false)), true), Some(CableKind::UsbEthernetAdapter));
        assert_eq!(role(&ad(Some(true)), false), Some(CableKind::PhoneUsb));
    }

    #[test]
    fn hotspots_of_phones_are_recognised() {
        for name in ["swlan0", "ap0", "ap1", "ap_br_wlan0", "softap0"] {
            assert!(is_phone_hotspot(name), "{name}");
        }
        for name in ["rmnet0", "apcli", "tun0", "p2p0", "eth0"] {
            assert!(!is_phone_hotspot(name), "{name}");
        }
    }

    #[test]
    fn bsd_embedded_scope_is_stripped() {
        let embedded: Ipv6Addr = "fe80:4::1c2d:3eff:fe4f:5a6b".parse().unwrap();
        assert_eq!(clean_link_local(embedded).to_string(), "fe80::1c2d:3eff:fe4f:5a6b");
    }

    #[test]
    fn classifier_covers_unix_names() {
        assert_eq!(classify_interface_name("enp3s0"), Some(CableKind::DirectEthernet));
        assert_eq!(classify_interface_name("enx00e04c680001"), Some(CableKind::UsbEthernetAdapter));
        assert_eq!(classify_interface_name("thunderbolt0"), Some(CableKind::Usb4Thunderbolt));
        assert_eq!(classify_interface_name("wlo1"), None);
        assert_eq!(classify_interface_name("docker0"), None);
        assert_eq!(classify_interface_name("lo"), None);
    }

    #[test]
    fn print_scan() {
        for i in super::scan_cable_interfaces() {
            println!(
                "{:<28} ({}, {:?}, mtu {:?}) idx={:<3} {:<22} v6={:<34} gw={} eligible={}  [{}]",
                i.name,
                i.description,
                i.kind,
                i.mtu,
                i.if_index,
                i.ip,
                i.ipv6_link_local.clone().unwrap_or_default(),
                i.has_default_gateway,
                i.eligible_for_binding,
                i.note
            );
        }
    }

    fn win(name: &str, description: &str, if_type: u32, hardware: bool) -> Option<CableKind> {
        classify_windows_adapter(&WindowsAdapterFacts {
            name,
            description,
            if_type,
            is_tunnel: false,
            is_hardware: Some(hardware),
        })
    }

    #[test]
    fn windows_real_wired_adapters_are_found_whatever_their_name() {
        use CableKind::*;
        for (name, desc, kind) in [
            ("Ethernet 5", "USB2.0 Ethernet Adapter", UsbEthernetAdapter),
            ("Ethernet 2", "ASIX USB to Gigabit Ethernet Family Adapter", UsbEthernetAdapter),
            ("Ethernet 3", "Realtek USB GbE Family Controller #2", UsbEthernetAdapter),
            ("LAN", "ASIX AX88179A USB 3.2 Gen1 to Gigabit Ethernet Adapter", UsbEthernetAdapter),
            ("Cable to laptop", "Realtek USB 2.5GbE Family Controller", UsbEthernetAdapter),
            ("Ethernet", "Realtek PCIe GbE Family Controller", DirectEthernet),
            ("LAN", "Intel(R) Ethernet Connection (17) I219-LM", DirectEthernet),
            ("10G NIC", "Marvell AQtion 10Gbit Network Adapter", DirectEthernet),
            ("Local Area Connection", "Killer E2600 Gigabit Ethernet Controller", DirectEthernet),
            ("以太网", "Intel(R) Ethernet Controller (3) I225-V", DirectEthernet),
            // A display name that looks virtual does not disqualify real hardware.
            ("vpn cable", "Intel(R) 82579LM Gigabit Network Connection", DirectEthernet),
        ] {
            assert_eq!(win(name, desc, 6, true), Some(kind), "{name} / {desc}");
        }
        for desc in ["Remote NDIS based Internet Sharing Device #2", "SAMSUNG Mobile USB Remote NDIS Network Device", "UsbNcm Host Device"] {
            assert_eq!(win("Ethernet 9", desc, 6, true), Some(PhoneUsb), "{desc}");
        }
        // USB4 and Thunderbolt links may not count as hardware.
        for hw in [true, false] {
            assert_eq!(win("Ethernet 4", "USB4(TM) P2P Network Adapter", 6, hw), Some(Usb4Thunderbolt));
            assert_eq!(win("Ethernet 4", "Thunderbolt(TM) Networking", 6, hw), Some(Usb4Thunderbolt));
        }
    }

    #[test]
    fn windows_virtual_vpn_and_radio_adapters_are_excluded() {
        // Hardware is claimed on purpose: the description alone must be enough.
        for (name, desc, if_type) in [
            ("vEthernet (Default Switch)", "Hyper-V Virtual Ethernet Adapter", 6),
            ("vSwitch (Default Switch)", "Hyper-V Virtual Switch Extension Adapter", 6),
            ("Ethernet 2", "VirtualBox Host-Only Ethernet Adapter", 6),
            ("Ethernet 3", "VMware Virtual Ethernet Adapter for VMnet8", 6),
            ("Ethernet 3", "Cisco AnyConnect Secure Mobility Client Virtual Miniport Adapter for Windows x64", 6),
            ("Ethernet 4", "PANGP Virtual Ethernet Adapter Secure", 6),
            ("Ethernet 4", "Fortinet Virtual Ethernet Adapter (NDIS 6.30)", 6),
            ("Ethernet 6", "Juniper Networks Virtual Adapter", 6),
            ("Ethernet 7", "TAP-Windows Adapter V9", 6),
            ("Ethernet 7", "TAP-NordVPN Windows Adapter V9", 6),
            ("Ethernet 8", "VPN Client Adapter - VPN", 6),
            ("Ethernet 8", "Famatech Radmin VPN Ethernet Adapter", 6),
            ("WARP", "WireSock Virtual Adapter", 53),
            ("Ethernet 9", "WireGuard Tunnel", 53),
            ("Ethernet 9", "ZeroTier Virtual Port", 6),
            ("Bluetooth Network Connection", "Bluetooth Device (Personal Area Network)", 6),
            ("WiFi", "Intel(R) Wi-Fi 6E AX211 160MHz", 71),
            ("Ethernet", "Killer Wireless-AC 1550", 71),
            ("Local Area Connection* 6", "WAN Miniport (IP)", 6),
            ("Ethernet (Kernel Debugger)", "Microsoft Kernel Debug Network Adapter", 6),
            ("Ethernet 10", "Apple Mobile Device Ethernet", 6),
        ] {
            assert_eq!(win(name, desc, if_type, true), None, "{name} / {desc}");
        }
        // An unknown product that Windows says is not hardware.
        assert_eq!(win("Ethernet 11", "Contoso Secure Access Adapter", 6, false), None);
        // Tunnels, whatever they are called.
        assert_eq!(
            classify_windows_adapter(&WindowsAdapterFacts {
                name: "Ethernet",
                description: "Intel(R) Ethernet",
                if_type: 6,
                is_tunnel: true,
                is_hardware: Some(true),
            }),
            None
        );
    }

    #[test]
    fn windows_name_rules_are_the_fallback_without_a_description() {
        let c = |name, if_type, is_hardware| {
            classify_windows_adapter(&WindowsAdapterFacts {
                name,
                description: "",
                if_type,
                is_tunnel: false,
                is_hardware,
            })
        };
        assert_eq!(c("Ethernet 5", 6, None), Some(CableKind::DirectEthernet));
        assert_eq!(c("vEthernet (WSL)", 6, None), None);
        assert_eq!(c("Ethernet 5", 53, None), None);
        assert_eq!(c("Ethernet 5", 6, Some(false)), None);
    }

    #[test]
    fn macos_secondary_routers_are_seen_behind_a_vpn() {
        // Office Ethernet (en7) and Wi-Fi (en0) behind a full-tunnel VPN, plus a direct cable (en5).
        let v4 = "Routing tables\n\nInternet:\n\
            Destination        Gateway            Flags               Netif Expire\n\
            default            link#22            UCSg                utun4\n\
            default            192.168.1.1        UGScIg                en0\n\
            default            10.20.0.1          UGScIg                en7\n\
            default            link#14            UCSIg                 en5      !\n\
            127                127.0.0.1          UCS                   lo0\n\
            169.254            link#14            UCS                   en5      !\n";
        assert_eq!(parse_netstat_default_routes(v4), vec!["en0", "en7"]);
        let v6 = "Routing tables\n\nInternet6:\n\
            Destination                             Gateway                                 Flags               Netif Expire\n\
            default                                 fe80::%utun0                            UGcIg               utun0\n\
            default                                 fe80::1%en0                             UGcg                  en0\n\
            default                                 fe80::%en5                              UGcIg                 en5\n\
            ::1                                     ::1                                     UHL                   lo0\n";
        assert_eq!(parse_netstat_default_routes(v6), vec!["en0"]);
    }

    #[test]
    fn macos_wifi_first_direct_cable_and_old_netstat() {
        let wifi_first = "Internet:\n\
            Destination        Gateway            Flags               Netif Expire\n\
            default            192.168.1.1        UGScg                 en0\n\
            default            10.20.0.1          UGScIg                en7\n";
        assert_eq!(parse_netstat_default_routes(wifi_first), vec!["en0", "en7"]);

        let direct_cable_only = "Internet:\n\
            Destination        Gateway            Flags               Netif Expire\n\
            default            link#14            UCSg                  en5      !\n\
            169.254            link#14            UCS                   en5      !\n";
        assert!(parse_netstat_default_routes(direct_cable_only).is_empty());

        let old = "Internet:\n\
            Destination        Gateway            Flags        Refs      Use   Netif Expire\n\
            default            192.168.1.1        UGSc           61        0     en0\n";
        assert_eq!(parse_netstat_default_routes(old), vec!["en0"]);
        assert!(parse_netstat_default_routes("").is_empty());
    }

    fn cable_links() -> Vec<CableLink> {
        let slash16 = Ipv4Addr::new(255, 255, 0, 0);
        vec![
            CableLink {
                if_index: 21,
                shared: false,
                v4: vec![(Ipv4Addr::new(169, 254, 20, 30), slash16)],
                v6_link_local: vec!["fe80::a1b2:c3d4:e5f6:1".parse().unwrap()],
            },
            CableLink {
                if_index: 30,
                shared: false,
                v4: vec![(Ipv4Addr::new(192, 168, 50, 1), Ipv4Addr::new(255, 255, 255, 0))],
                v6_link_local: vec![],
            },
        ]
    }

    #[test]
    fn connections_must_arrive_at_a_cable_address() {
        let links = cable_links();
        let ok = |l: &str, p: &str| connection_on_links(&links, l.parse().unwrap(), p.parse().unwrap());

        assert!(ok("169.254.20.30:54321", "169.254.10.10:50000"));
        assert!(ok("192.168.50.1:54321", "192.168.50.2:50000"));
        // Dual-stack sockets report IPv4 as mapped IPv6.
        assert!(ok("[::ffff:169.254.20.30]:54321", "[::ffff:169.254.10.10]:50000"));
        // Link-local host arriving on Wi-Fi, whose own address is not a cable address.
        assert!(!ok("192.168.1.5:54321", "169.254.10.10:50000"));
        assert!(!ok("169.254.40.50:54321", "169.254.10.10:50000"));
        // Wi-Fi with the same range as the cable.
        assert!(!ok("192.168.50.77:54321", "192.168.50.2:50000"));
        // Right adapter, host from elsewhere, or from the other cable's network.
        assert!(!ok("192.168.50.1:54321", "8.8.8.8:50000"));
        assert!(!ok("192.168.50.1:54321", "169.254.10.10:50000"));
        assert!(!ok("169.254.20.30:54321", "192.168.50.2:50000"));
    }

    #[test]
    fn ipv6_connections_must_use_the_cable_zone() {
        let links = cable_links();
        let v6 = |ip: &str, zone| peer_socket_addr(&format!("{ip}%{zone}"), 54321).unwrap();
        let me = "fe80::a1b2:c3d4:e5f6:1";
        assert!(connection_on_links(&links, v6(me, 21), v6("fe80::1", 21)));
        assert!(connection_on_links(&links, v6(me, 0), v6("fe80::1", 21)));
        assert!(connection_on_links(&links, v6(me, 21), v6("fe80::1", 0)));
        assert!(!connection_on_links(&links, v6(me, 0), v6("fe80::1", 0)));
        assert!(!connection_on_links(&links, v6(me, 21), v6("fe80::1", 13)));
        assert!(!connection_on_links(&links, v6("fe80::9", 13), v6("fe80::1", 13)));
        assert!(!connection_on_links(&links, v6(me, 21), "[2001:db8::1]:5".parse().unwrap()));
    }

    #[test]
    fn connections_go_out_over_the_cable() {
        let link = |if_index, ip: [u8; 4]| CableLink {
            if_index,
            shared: false,
            v4: vec![(ip.into(), Ipv4Addr::new(255, 255, 255, 0))],
            v6_link_local: vec![],
        };
        let links = [link(5, [192, 168, 1, 2]), link(6, [10, 0, 0, 2])];
        assert_eq!(way_to(&links, "192.168.1.125:1".parse().unwrap()), Some((5, Some(Ipv4Addr::new(192, 168, 1, 2)))));
        assert_eq!(way_to(&links, peer_socket_addr("fe80::1%6", 1).unwrap()), Some((6, None)));
        assert_eq!(way_to(&links, "127.0.0.1:1".parse().unwrap()), None);
        // Two adapters on the same range: do not guess.
        let twins = [link(5, [192, 168, 1, 2]), link(6, [192, 168, 1, 3])];
        assert_eq!(way_to(&twins, "192.168.1.125:1".parse().unwrap()), None);
    }

    #[test]
    fn link_local_peers_need_a_link_local_cable() {
        let links = cable_links();
        assert!(peer_on_links(&links, "169.254.1.2:1".parse().unwrap()));
        assert!(peer_on_links(&links, "192.168.50.9:1".parse().unwrap()));
        assert!(!peer_on_links(&links[1..], "169.254.1.2:1".parse().unwrap()));
        assert!(!peer_on_links(&[], "169.254.1.2:1".parse().unwrap()));
        assert!(peer_on_links(&links, peer_socket_addr("fe80::1%21", 1).unwrap()));
        assert!(!peer_on_links(&links, peer_socket_addr("fe80::1%30", 1).unwrap()));
    }

    #[cfg(target_os = "windows")]
    fn raw(name: &str, description: &str) -> RawAdapter {
        RawAdapter {
            name: name.into(),
            description: description.into(),
            index: 21,
            v4: vec![],
            v6_link_local: vec![],
            has_gateway: false,
            manual_gateways: vec![],
            mtu: Some(1500),
            if_type: 6,
            is_tunnel: false,
            is_hardware: Some(true),
            ip_enabled: true,
            ipv4_automatic: true,
            made_up_address: None,
            speed_mbps: Some(1000),
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn scan_reports_waiting_routed_and_ready_adapters() {
        let mut ready = raw("Ethernet 5", "USB2.0 Ethernet Adapter");
        ready.v4 = vec![(Ipv4Addr::new(169, 254, 20, 30), Ipv4Addr::new(255, 255, 0, 0))];
        let mut routed = raw("LAN", "Realtek PCIe GbE Family Controller");
        routed.v4 = vec![(Ipv4Addr::new(192, 168, 1, 5), Ipv4Addr::new(255, 255, 255, 0))];
        routed.has_gateway = true;
        let waiting = raw("Ethernet 6", "Realtek USB GbE Family Controller");
        let mut bound_to_switch = raw("Ethernet 7", "Realtek USB GbE Family Controller");
        bound_to_switch.ip_enabled = false;
        let (ifaces, links) = scan_adapters(vec![routed, waiting, ready, bound_to_switch], false);
        assert_eq!(ifaces.len(), 3);
        assert_eq!(ifaces[0].name, "Ethernet 5");
        assert_eq!(ifaces[0].description, "USB2.0 Ethernet Adapter");
        assert!(ifaces[0].eligible_for_binding);
        assert!(ifaces[1..].iter().all(|i| !i.eligible_for_binding));
        assert!(ifaces.iter().any(|i| i.name == "Ethernet 6" && i.ip.is_empty()));
        assert!(ifaces.iter().all(|i| !i.fixed_address));
        let mut typed = raw("LAN", "Realtek PCIe GbE Family Controller");
        typed.v4 = vec![(Ipv4Addr::new(192, 168, 1, 5), Ipv4Addr::new(255, 255, 255, 0))];
        typed.ipv4_automatic = false;
        assert!(scan_adapters(vec![typed], false).0[0].fixed_address);
        assert_eq!(links.len(), 1);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn wireless_mode_adds_the_local_network_and_nothing_else() {
        let net = |name: &str, desc: &str, if_type, hw, gw, ip: [u8; 4]| RawAdapter {
            if_type,
            is_hardware: Some(hw),
            has_gateway: gw,
            index: ip[2] as u32,
            v4: vec![(ip.into(), Ipv4Addr::new(255, 255, 255, 0))],
            ..raw(name, desc)
        };
        let all = || {
            vec![
                net("WiFi", "Intel(R) Wi-Fi 6E AX211 160MHz", 71, true, true, [192, 168, 1, 20]),
                net("LAN", "Realtek PCIe GbE Family Controller", 6, true, true, [192, 168, 2, 20]),
                net("Ethernet 5", "USB2.0 Ethernet Adapter", 6, true, false, [192, 168, 3, 20]),
                net("Phone", "Remote NDIS based Internet Sharing Device", 6, true, true, [192, 168, 42, 20]),
                net("Local Area Connection* 2", "Microsoft Wi-Fi Direct Virtual Adapter #2", 71, false, false, [192, 168, 137, 1]),
                net("vEthernet (External)", "Hyper-V Virtual Ethernet Adapter", 6, false, true, [192, 168, 4, 20]),
                net("vEthernet (Default Switch)", "Hyper-V Virtual Ethernet Adapter #2", 6, false, false, [172, 20, 5, 1]),
                net("VPN", "TAP-Windows Adapter V9", 6, true, true, [10, 8, 6, 2]),
                net("wg0", "WireGuard Tunnel", 53, true, true, [10, 9, 7, 2]),
            ]
        };
        let used = |wireless| {
            let (i, links) = scan_adapters(all(), wireless);
            let mut v: Vec<_> = i.into_iter().filter(|i| i.eligible_for_binding).map(|i| (i.name, i.kind)).collect();
            assert_eq!(v.len(), links.len());
            v.sort_by_key(|x| x.0.clone());
            v
        };
        assert_eq!(
            used(false),
            [("Ethernet 5".to_string(), CableKind::UsbEthernetAdapter), ("Phone".to_string(), CableKind::PhoneUsb)]
        );
        assert_eq!(
            used(true),
            [
                ("Ethernet 5".to_string(), CableKind::UsbEthernetAdapter),
                ("LAN".to_string(), CableKind::HomeNetwork),
                ("Local Area Connection* 2".to_string(), CableKind::Wifi),
                ("Phone".to_string(), CableKind::PhoneUsb),
                ("WiFi".to_string(), CableKind::Wifi),
                ("vEthernet (External)".to_string(), CableKind::HomeNetwork),
            ]
        );
        // The connection check follows the same rule.
        let (_, links) = scan_adapters(all(), true);
        let ok = |l: &str, p: &str| connection_on_links(&links, l.parse().unwrap(), p.parse().unwrap());
        assert!(ok("192.168.1.20:54321", "192.168.1.30:5000"));
        assert!(!ok("192.168.1.20:54321", "8.8.8.8:5000"), "never from the internet");
        assert!(!ok("10.8.6.2:54321", "10.8.6.9:5000"), "never over a VPN");
    }
}
