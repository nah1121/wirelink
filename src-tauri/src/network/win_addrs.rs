//! Direct `GetAdaptersAddresses` enumeration for Windows.
//!
//! The `if-addrs` crate omitted some adapters (a USB Ethernet adapter holding a
//! `169.254.x.x` address) that Windows itself reports as Up and Preferred, so the
//! cable link never appeared. This lists every Up adapter with its Preferred IPv4
//! addresses, its IPv6 link-local address, its interface index and whether it has a
//! default gateway (i.e. faces a router rather than a direct cable).

use crate::network::interface::RawAdapter;
use std::net::{Ipv4Addr, Ipv6Addr};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST,
    GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
};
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
                let mut len = 0usize;
                while *a.FriendlyName.add(len) != 0 {
                    len += 1;
                }
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(a.FriendlyName, len));

                let mut adapter = RawAdapter {
                    name,
                    index: a.Ipv6IfIndex,
                    v4: Vec::new(),
                    v6_link_local: None,
                    has_gateway: !a.FirstGatewayAddress.is_null(),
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
                            if is_v6_link_local(&ip) && adapter.v6_link_local.is_none() {
                                adapter.v6_link_local = Some(ip);
                            }
                        }
                    }
                    u = ua.Next;
                }
                out.push(adapter);
            }
            cur = a.Next;
        }
    }
    out
}
