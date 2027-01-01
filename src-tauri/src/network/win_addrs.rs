//! Direct `GetAdaptersAddresses` enumeration for Windows.
//!
//! The `if-addrs` crate omitted some adapters (a USB Ethernet adapter holding a
//! `169.254.x.x` address) that Windows itself reports as Up and Preferred, so the
//! cable link never appeared. This lists every Up adapter with its Preferred IPv4
//! addresses, its IPv6 link-local address, its interface index and whether it has a
//! default gateway (i.e. faces a router rather than a direct cable). It also passes on
//! what the driver says about itself (interface type, description, hardware flags), which
//! is what decides whether an adapter can be a cable; the display name can be anything.

use crate::network::interface::RawAdapter;
use std::net::{Ipv4Addr, Ipv6Addr};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GetIfEntry2, GetIpInterfaceEntry, InitializeIpInterfaceEntry,
    GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
    GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_DHCP_ENABLED,
    IP_ADAPTER_IPV4_ENABLED, IP_ADAPTER_IPV6_ENABLED, MIB_IF_ROW2, MIB_IPINTERFACE_ROW, SendARP,
};
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, SOCKADDR_IN, SOCKADDR_IN6};

const ERROR_BUFFER_OVERFLOW: u32 = 111;
const IF_OPER_STATUS_UP: i32 = 1;
const DAD_STATE_PREFERRED: i32 = 4;

fn prefix_to_mask(prefix: u8) -> Ipv4Addr {
    let bits: u32 = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix.min(32) as u32) };
    Ipv4Addr::from(bits)
}

fn is_v6_link_local(a: &Ipv6Addr) -> bool {
    (a.segments()[0] & 0xffc0) == 0xfe80
}

/// Read a NUL-terminated UTF-16 string.
///
/// # Safety
/// `p` must be null or point to a NUL-terminated wide string.
unsafe fn wide_to_string(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

/// Whether Windows considers the adapter real hardware (or at least something with a
/// physical connector). `None` when Windows cannot tell.
fn is_hardware(luid: NET_LUID_LH) -> Option<bool> {
    // Bits of MIB_IF_ROW2.InterfaceAndOperStatusFlags.
    const HARDWARE_INTERFACE: u8 = 1 << 0;
    const CONNECTOR_PRESENT: u8 = 1 << 2;
    // SAFETY: the row is plain data; GetIfEntry2 only needs the LUID filled in.
    unsafe {
        let mut row: MIB_IF_ROW2 = std::mem::zeroed();
        row.InterfaceLuid = luid;
        if GetIfEntry2(&mut row) != 0 {
            return None;
        }
        let flags = row.InterfaceAndOperStatusFlags._bitfield;
        Some(flags & (HARDWARE_INTERFACE | CONNECTOR_PRESENT) != 0)
    }
}

/// Current IPv4 packet size limit of an interface.
pub fn ipv4_mtu(if_index: u32) -> Option<u32> {
    // SAFETY: the row is initialised by the API before the lookup key is set.
    unsafe {
        let mut row: MIB_IPINTERFACE_ROW = std::mem::zeroed();
        InitializeIpInterfaceEntry(&mut row);
        row.Family = AF_INET;
        row.InterfaceIndex = if_index;
        (GetIpInterfaceEntry(&mut row) == 0).then_some(row.NlMtu)
    }
}

/// Whether the adapter with this display name gets its IPv4 address automatically.
/// `None` if there is no such active adapter.
pub fn is_ipv4_automatic(name: &str) -> Option<bool> {
    list_adapters().into_iter().find(|a| a.name == name).map(|a| a.ipv4_automatic)
}

/// Whether something on the cable answers at this IPv4 address. Asks for the hardware address,
/// which every device has to give, unlike a ping. Takes about 3 seconds if nobody answers.
/// `None` if Windows could not ask.
pub fn answers_arp(own: Ipv4Addr, target: Ipv4Addr) -> Option<bool> {
    const NO_ERROR: u32 = 0;
    const ERROR_GEN_FAILURE: u32 = 31;
    const ERROR_BAD_NET_NAME: u32 = 67;
    let mut mac = [0u32; 2];
    let mut len = 8u32;
    // SAFETY: the buffer is 8 bytes and `len` says so. Addresses are in network byte order.
    let ret = unsafe {
        SendARP(
            u32::from_ne_bytes(target.octets()),
            u32::from_ne_bytes(own.octets()),
            mac.as_mut_ptr().cast(),
            &mut len,
        )
    };
    match ret {
        NO_ERROR => Some(len != 0),
        ERROR_GEN_FAILURE | ERROR_BAD_NET_NAME => Some(false),
        _ => None,
    }
}

pub fn list_adapters() -> Vec<RawAdapter> {
    let mut out = Vec::new();
    let mut size: u32 = 32 * 1024;
    // u64 backing store keeps the buffer 8-byte aligned for the adapter structs.
    let mut buf: Vec<u64>;
    loop {
        buf = vec![0u64; (size as usize + 7) / 8];
        let ret = unsafe {
            GetAdaptersAddresses(
                0, // AF_UNSPEC: IPv4 and IPv6
                GAA_FLAG_SKIP_ANYCAST
                    | GAA_FLAG_SKIP_MULTICAST
                    | GAA_FLAG_SKIP_DNS_SERVER
                    | GAA_FLAG_INCLUDE_GATEWAYS,
                std::ptr::null_mut(),
                buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut size,
            )
        };
        if ret == ERROR_BUFFER_OVERFLOW {
            continue;
        }
        if ret != 0 {
            return out;
        }
        break;
    }

    unsafe {
        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !cur.is_null() {
            let a = &*cur;
            if a.OperStatus as i32 == IF_OPER_STATUS_UP {
                let flags = a.Anonymous2.Flags;
                let v4_index = a.Anonymous1.Anonymous.IfIndex;
                let mut adapter = RawAdapter {
                    name: wide_to_string(a.FriendlyName),
                    description: wide_to_string(a.Description),
                    index: if a.Ipv6IfIndex != 0 { a.Ipv6IfIndex } else { v4_index },
                    v4: Vec::new(),
                    v6_link_local: Vec::new(),
                    has_gateway: !a.FirstGatewayAddress.is_null(),
                    manual_gateways: Vec::new(),
                    mtu: ipv4_mtu(v4_index).or(Some(a.Mtu)),
                    if_type: a.IfType,
                    is_tunnel: a.TunnelType != 0,
                    is_hardware: is_hardware(a.Luid),
                    ip_enabled: flags & (IP_ADAPTER_IPV4_ENABLED | IP_ADAPTER_IPV6_ENABLED) != 0,
                    ipv4_automatic: flags & IP_ADAPTER_DHCP_ENABLED != 0,
                    made_up_address: (a.PhysicalAddressLength > 0).then(|| a.PhysicalAddress[0] & 2 != 0),
                    speed_mbps: Some(a.TransmitLinkSpeed).filter(|&s| s != 0 && s != u64::MAX).map(|s| (s / 1_000_000) as u32),
                };

                let mut u = a.FirstUnicastAddress;
                while !u.is_null() {
                    let ua = &*u;
                    if ua.DadState as i32 == DAD_STATE_PREFERRED && !ua.Address.lpSockaddr.is_null() {
                        let family = (*ua.Address.lpSockaddr).sa_family;
                        if family == AF_INET {
                            let sa = ua.Address.lpSockaddr as *const SOCKADDR_IN;
                            let raw = (*sa).sin_addr.S_un.S_addr;
                            adapter.v4.push((
                                Ipv4Addr::from(u32::from_be(raw)),
                                prefix_to_mask(ua.OnLinkPrefixLength),
                            ));
                        } else if family == AF_INET6 {
                            let sa = ua.Address.lpSockaddr as *const SOCKADDR_IN6;
                            let ip = Ipv6Addr::from((*sa).sin6_addr.u.Byte);
                            if is_v6_link_local(&ip) {
                                adapter.v6_link_local.push(ip);
                            }
                        }
                    }
                    u = ua.Next;
                }
                if !adapter.ipv4_automatic {
                    let mut g = a.FirstGatewayAddress;
                    while !g.is_null() {
                        let sa = (*g).Address.lpSockaddr;
                        if sa.is_null() || (*sa).sa_family != AF_INET {
                            // An IPv6 router announced itself, so it is there.
                            adapter.manual_gateways.clear();
                            break;
                        }
                        let raw = (*(sa as *const SOCKADDR_IN)).sin_addr.S_un.S_addr;
                        adapter.manual_gateways.push(Ipv4Addr::from(u32::from_be(raw)));
                        g = (*g).Next;
                    }
                }
                out.push(adapter);
            }
            cur = a.Next;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read-only: every active adapter with what the driver reports, for comparison with
    /// `Get-NetAdapter`. Run with `-- --nocapture`.
    #[test]
    fn print_raw_adapters() {
        for a in list_adapters() {
            println!(
                "{:<28} [{}] type={} tunnel={} hw={:?} gw={} mtu={:?} auto={} ip_enabled={} v4={:?}",
                a.name, a.description, a.if_type, a.is_tunnel, a.is_hardware, a.has_gateway, a.mtu,
                a.ipv4_automatic, a.ip_enabled, a.v4
            );
        }
    }
}
