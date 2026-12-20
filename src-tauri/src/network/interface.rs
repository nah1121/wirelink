#[cfg(not(target_os = "windows"))]
use if_addrs::IfAddr;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CableKind {
    Usb4Thunderbolt,
    DirectEthernet,
    UsbEthernetAdapter,
    UnknownWired,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CableInterface {
    pub name: String,
    pub ip: String,
    pub netmask: String,
    /// Zero-config IPv6 link-local address with zone, e.g. `fe80::1%12`.
    pub ipv6_link_local: Option<String>,
    /// OS interface index; used as the IPv6 zone / scope id.
    pub if_index: u32,
    pub kind: CableKind,
    pub has_default_gateway: bool,
    pub is_link_local: bool,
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

/// Check if an incoming peer IPv4 belongs to any active eligible cable interface subnet.
/// Enforces the strict "cable-only, not on Wi-Fi/internet" boundary on inbound connections.
pub fn is_ip_on_cable_interface(peer_ip: IpAddr) -> bool {
    let IpAddr::V4(peer_v4) = peer_ip else {
        return false;
    };
    if is_ipv4_link_local(&peer_v4) {
        return true;
    }
    for iface in scan_cable_interfaces() {
        if !iface.eligible_for_binding {
            continue;
        }
        if let (Ok(local_v4), Ok(mask_v4)) = (
            iface.ip.parse::<Ipv4Addr>(),
            iface.netmask.parse::<Ipv4Addr>(),
        ) {
            if same_subnet_v4(local_v4, peer_v4, mask_v4) {
                return true;
            }
        }
    }
    false
}

/// Cable-only gate for an inbound connection or datagram source.
/// IPv4 uses the subnet check above. IPv6 is accepted only if it is link-local
/// (never routable) and its zone is one of our eligible cable interfaces.
pub fn is_peer_on_cable(addr: SocketAddr) -> bool {
    match addr {
        SocketAddr::V4(a) => is_ip_on_cable_interface(IpAddr::V4(*a.ip())),
        SocketAddr::V6(a) => {
            if let Some(v4) = a.ip().to_ipv4_mapped() {
                return is_ip_on_cable_interface(IpAddr::V4(v4));
            }
            if (a.ip().segments()[0] & 0xffc0) != 0xfe80 || a.scope_id() == 0 {
                return false;
            }
            scan_cable_interfaces()
                .iter()
                .any(|i| i.eligible_for_binding && i.if_index == a.scope_id())
        }
    }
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

#[cfg(target_os = "macos")]
fn read_interface_mtu(name: &str) -> Option<u32> {
    let out = quiet_command("ifconfig").arg(name).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let marker = "mtu ";
    let idx = text.find(marker)?;
    text[idx + marker.len()..]
        .split_whitespace()
        .next()?
        .parse()
        .ok()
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

/// `netsh` output is cached for 30 s so periodic scans don't spawn a process each time.
#[cfg(target_os = "windows")]
fn netsh_subinterfaces_cached() -> String {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static CACHE: Mutex<Option<(Instant, String)>> = Mutex::new(None);

    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, text)) = guard.as_ref() {
        if at.elapsed() < Duration::from_secs(30) {
            return text.clone();
        }
    }
    let text = quiet_command("netsh")
        .args(["interface", "ipv4", "show", "subinterfaces"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    *guard = Some((Instant::now(), text.clone()));
    text
}

#[cfg(target_os = "windows")]
fn read_interface_mtu(name: &str) -> Option<u32> {
    let text = netsh_subinterfaces_cached();
    let target = name.to_lowercase();
    for line in text.lines() {
        // The interface name is the last column; match the whole name so
        // "Ethernet" does not pick up the "Ethernet 2" row.
        if line.trim_end().to_lowercase().ends_with(&target) {
            if let Some(tok) = line.split_whitespace().next() {
                if let Ok(mtu) = tok.parse::<u32>() {
                    return Some(mtu);
                }
            }
        }
    }
    None
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn read_interface_mtu(_name: &str) -> Option<u32> {
    None
}

/// One wired adapter as reported by the OS.
pub struct RawAdapter {
    pub name: String,
    pub index: u32,
    pub v4: Vec<(Ipv4Addr, Ipv4Addr)>,
    pub v6_link_local: Option<Ipv6Addr>,
    pub has_gateway: bool,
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

/// Output of `route -n get default`: the line `interface: en0`.
pub fn parse_macos_route_interface(text: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.trim().strip_prefix("interface:"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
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
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static CACHE: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, v)) = guard.as_ref() {
        if at.elapsed() < Duration::from_secs(5) {
            return v.clone();
        }
    }
    let mut v = Vec::new();
    for args in [["-n", "get", "default"], ["-n", "get", "-inet6"]] {
        let mut cmd = quiet_command("route");
        cmd.args(args);
        if args[2] == "-inet6" {
            cmd.arg("default");
        }
        if let Ok(o) = cmd.output() {
            if let Some(i) = parse_macos_route_interface(&String::from_utf8_lossy(&o.stdout)) {
                v.push(i);
            }
        }
    }
    *guard = Some((Instant::now(), v.clone()));
    v
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn default_route_interfaces() -> Vec<String> {
    Vec::new()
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
    if kind == CableKind::DirectEthernet {
        if let Ok(link) = std::fs::read_link(format!("{base}/device/subsystem")) {
            if link.ends_with("usb") {
                return Some(CableKind::UsbEthernetAdapter);
            }
        }
    }
    Some(kind)
}

#[cfg(target_os = "macos")]
fn refine_kind_for_os(name: &str, kind: CableKind) -> Option<CableKind> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static CACHE: Mutex<Option<(Instant, Vec<(String, String)>)>> = Mutex::new(None);
    let ports = {
        let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some((at, v)) if at.elapsed() < Duration::from_secs(60) => v.clone(),
            _ => {
                let v = quiet_command("networksetup")
                    .arg("-listallhardwareports")
                    .output()
                    .map(|o| parse_macos_hardware_ports(&String::from_utf8_lossy(&o.stdout)))
                    .unwrap_or_default();
                *guard = Some((Instant::now(), v.clone()));
                v
            }
        }
    };
    let Some((port, _)) = ports.iter().find(|(_, d)| d == name) else {
        return Some(kind);
    };
    let p = port.to_lowercase();
    if p.contains("wi-fi") || p.contains("airport") || p.contains("iphone") || p.contains("ipad") || p.contains("bluetooth") {
        None
    } else if p.contains("thunderbolt bridge") {
        Some(CableKind::Usb4Thunderbolt)
    } else if p.contains("usb") {
        Some(CableKind::UsbEthernetAdapter)
    } else {
        Some(kind)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn refine_kind_for_os(_name: &str, kind: CableKind) -> Option<CableKind> {
    Some(kind)
}

fn classify_adapter(name: &str) -> Option<CableKind> {
    classify_interface_name(name).and_then(|k| refine_kind_for_os(name, k))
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
                out.push(RawAdapter {
                    name: i.name.clone(),
                    index: i.index.unwrap_or(0),
                    v4: Vec::new(),
                    v6_link_local: None,
                    has_gateway: routed.contains(&i.name),
                });
                out.len() - 1
            }
        };
        match i.addr {
            IfAddr::V4(v4) => out[pos].v4.push((v4.ip, v4.netmask)),
            IfAddr::V6(v6) => {
                if (v6.ip.segments()[0] & 0xffc0) == 0xfe80 && out[pos].v6_link_local.is_none() {
                    out[pos].v6_link_local = Some(clean_link_local(v6.ip));
                }
            }
        }
    }
    out
}

/// Enumerate all physical wired interfaces that could carry a direct PC-to-PC cable.
/// An adapter is eligible as soon as it has an IPv6 link-local address (automatic on
/// every wired link) or a usable IPv4 address, and it does not face a router.
pub fn scan_cable_interfaces() -> Vec<CableInterface> {
    let mut results = Vec::new();

    for ad in list_raw_adapters() {
        let Some(kind) = classify_adapter(&ad.name) else {
            continue;
        };
        let v4s: Vec<(Ipv4Addr, Ipv4Addr)> =
            ad.v4.iter().copied().filter(|(ip, _)| !ip.is_loopback()).collect();
        let v6_ok = ad.v6_link_local.is_some() && ad.index != 0;
        if v4s.is_empty() && !v6_ok {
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

        let eligible = !ad.has_gateway && (v4_ok || v6_ok);
        let note = if ad.has_gateway {
            "Faces a router (default gateway present): not a direct cable, skipped".to_string()
        } else if v6_ok && !v4_ok {
            "Zero-config IPv6 link-local (fe80::): no IP setup needed".to_string()
        } else if v4_link_local {
            "Direct link-local cable (APIPA 169.254.x.x, zero router)".to_string()
        } else if v4_ok {
            "Private wired subnet (cable-only check enforced per connection)".to_string()
        } else {
            "Waiting for a usable address".to_string()
        };

        let (ip, netmask) = match best_v4 {
            Some((ip, mask)) => (IpAddr::V4(ip).to_string(), IpAddr::V4(mask).to_string()),
            None => (
                ad.v6_link_local.map(|a| a.to_string()).unwrap_or_default(),
                "/64".to_string(),
            ),
        };

        results.push(CableInterface {
            name: ad.name.clone(),
            ip,
            netmask,
            ipv6_link_local: ad
                .v6_link_local
                .filter(|_| v6_ok)
                .map(|a| format!("{a}%{}", ad.index)),
            if_index: ad.index,
            kind,
            has_default_gateway: ad.has_gateway,
            is_link_local: v4_link_local || (!v4_ok && v6_ok),
            mtu: read_interface_mtu(&ad.name),
            speed_hint_mbps: match kind {
                CableKind::Usb4Thunderbolt => Some(20_000),
                CableKind::DirectEthernet => Some(1_000),
                CableKind::UsbEthernetAdapter => Some(2_500),
                CableKind::UnknownWired => None,
            },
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
                _ => 4,
            },
        )
    });
    results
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
        let r = "   route to: default\ndestination: default\n       mask: default\n    gateway: 192.168.1.1\n  interface: en0\n";
        assert_eq!(parse_macos_route_interface(r).as_deref(), Some("en0"));
        assert_eq!(parse_macos_route_interface("route: writing to routing socket: not in table"), None);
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
                "{:<28} idx={:<3} {:<22} v6={:<34} gw={} eligible={}  [{}]",
                i.name,
                i.if_index,
                i.ip,
                i.ipv6_link_local.clone().unwrap_or_default(),
                i.has_default_gateway,
                i.eligible_for_binding,
                i.note
            );
        }
    }
}
