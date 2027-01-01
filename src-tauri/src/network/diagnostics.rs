//! What the app tells the user about the state of the cable. The wording is for ordinary
//! people, so it names things they can see and do, and only for the system they use.

use crate::network::interface::{is_wireless, scan_cable_interfaces, CableInterface, CableKind};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticStatus {
    Ready,
    WaitingForIp,
    NoCableDetected,
    /// Wireless mode without any network.
    NoNetwork,
    /// Every cable found leads to a router, none to another computer.
    RouterOnly,
    /// Other computers cannot send to this one because the port could not be opened.
    ListenerFailed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticReport {
    pub has_cable_link: bool,
    pub active_interfaces: Vec<CableInterface>,
    pub status: DiagnosticStatus,
    pub headline: String,
    pub recommendations: Vec<String>,
    /// The system this computer runs, as in `std::env::consts::OS`.
    pub os: String,
}

/// Look at the adapters and describe the result. `listener_error` is why incoming
/// connections cannot be accepted, if that is the case.
///
/// This may scan the adapters, so call it from a blocking thread.
pub fn build_diagnostics(listener_error: Option<String>) -> DiagnosticReport {
    report(scan_cable_interfaces(), listener_error, std::env::consts::OS, is_wireless())
}

fn report(ifaces: Vec<CableInterface>, listener_error: Option<String>, os: &str, wireless: bool) -> DiagnosticReport {
    let best = ifaces.iter().find(|i| i.eligible_for_binding);
    let has_cable_link = best.is_some();

    let (status, headline, recommendations) = if let Some(err) = listener_error {
        (
            DiagnosticStatus::ListenerFailed,
            "WireLink cannot receive files right now".to_string(),
            vec![
                "Another program may be using the connection WireLink needs. Close any other copy of WireLink, including one left open in another user account, then restart WireLink.".to_string(),
                format!("Details: {err}"),
            ],
        )
    } else if let Some(best) = best {
        let label = match best.kind {
            CableKind::Usb4Thunderbolt => "USB4 / Thunderbolt",
            CableKind::DirectEthernet => "Ethernet",
            CableKind::UsbEthernetAdapter => "USB network adapter",
            CableKind::UnknownWired => "wired connection",
            CableKind::PhoneUsb if os == "android" => "USB",
            CableKind::PhoneUsb => "phone on USB",
            CableKind::HomeNetwork => "network cable to the router",
            CableKind::Wifi => "Wi-Fi",
        };
        let mut tips = Vec::new();
        if os == "macos" {
            tips.push("If the other computer does not appear, open System Settings > Privacy & Security > Local Network and turn on WireLink.".to_string());
        }
        (DiagnosticStatus::Ready, if best.kind.is_shared() { format!("Network ready: {label}") } else { format!("Cable ready: {label}") }, tips)
    } else if os == "android" {
        let mut tips = vec!["To use a USB cable, connect it to the computer and turn on USB tethering on this phone.".to_string()];
        if wireless {
            tips.insert(0, "Connect this phone and the computer to the same Wi-Fi.".to_string());
        }
        let (status, headline) = if wireless {
            (DiagnosticStatus::NoNetwork, "This phone is not on a network")
        } else {
            (DiagnosticStatus::NoCableDetected, "No cable connection found")
        };
        (status, headline.to_string(), tips)
    } else if wireless {
        (
            DiagnosticStatus::NoNetwork,
            "This computer is not on a network".to_string(),
            vec![
                "Connect both computers to the same Wi-Fi or router.".to_string(),
                "No router? Turn on the mobile hotspot on one computer and connect the other one to it.".to_string(),
            ],
        )
    } else if ifaces.is_empty() {
        (
            DiagnosticStatus::NoCableDetected,
            "No cable connection found".to_string(),
            no_cable_tips(os),
        )
    } else if ifaces.iter().all(|i| i.has_default_gateway) {
        (
            DiagnosticStatus::RouterOnly,
            "This cable goes to a router, not to another computer".to_string(),
            vec![
                if os == "macos" {
                    "WireLink needs a cable that runs directly from this computer to the other one. For an Android phone on a USB cable, choose Wireless."
                } else {
                    "WireLink needs a cable that runs directly from this computer to the other one."
                }
                .to_string(),
                "To stay online, leave the router cable in and connect the two computers through a second port or a USB network adapter.".to_string(),
            ],
        )
    } else {
        (
            DiagnosticStatus::WaitingForIp,
            "Cable found, getting it ready".to_string(),
            vec![
                "This usually takes less than 30 seconds.".to_string(),
                "If nothing changes, check that the other computer is on and awake, then unplug the cable and plug it back in.".to_string(),
            ],
        )
    };

    DiagnosticReport {
        has_cable_link,
        active_interfaces: ifaces,
        status,
        headline,
        recommendations,
        os: os.to_string(),
    }
}

fn no_cable_tips(os: &str) -> Vec<String> {
    let mut tips = vec![
        "Connect the two computers with a network (Ethernet) cable. If a computer has no network port, use a USB network adapter.".to_string(),
        "A USB-C cable works only if both computers support USB4 or Thunderbolt and the cable does too. Charging cables do not work.".to_string(),
        "Check that the cable is pushed in fully at both ends and that both computers are awake.".to_string(),
    ];
    match os {
        "windows" => tips.push(
            "Still nothing? Open Settings > Network & internet > Advanced network settings and check that the adapter is turned on.".to_string(),
        ),
        "macos" => tips.push(
            "Still nothing? Open System Settings > Network and check that the adapter or Thunderbolt Bridge is listed and turned on.".to_string(),
        ),
        "linux" => tips.push(
            "Using a USB4 or Thunderbolt cable? Your system needs the thunderbolt-net driver, which most distributions load by themselves.".to_string(),
        ),
        _ => {}
    }
    tips
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iface(eligible: bool, gateway: bool) -> CableInterface {
        CableInterface {
            name: "Ethernet 5".into(),
            description: "USB2.0 Ethernet Adapter".into(),
            ip: "169.254.20.30".into(),
            netmask: "255.255.0.0".into(),
            ipv6_link_local: None,
            if_index: 21,
            kind: CableKind::UsbEthernetAdapter,
            has_default_gateway: gateway,
            is_link_local: true,
            fixed_address: false,
            mtu: Some(1500),
            speed_hint_mbps: None,
            eligible_for_binding: eligible,
            note: String::new(),
        }
    }

    #[test]
    fn status_matches_the_adapters() {
        let status = |l: Vec<CableInterface>| report(l, None, "windows", false).status;
        assert_eq!(status(vec![]), DiagnosticStatus::NoCableDetected);
        assert_eq!(status(vec![iface(false, true)]), DiagnosticStatus::RouterOnly);
        assert_eq!(status(vec![iface(false, true), iface(false, false)]), DiagnosticStatus::WaitingForIp);
        assert_eq!(status(vec![iface(true, false), iface(false, true)]), DiagnosticStatus::Ready);
    }

    #[test]
    fn a_closed_port_is_reported_even_with_a_working_cable() {
        let r = report(vec![iface(true, false)], Some("port 54321 is in use".into()), "windows", false);
        assert_eq!(r.status, DiagnosticStatus::ListenerFailed);
        assert!(r.has_cable_link);
        assert!(r.recommendations.iter().any(|t| t.contains("port 54321 is in use")));
        let json = serde_json::to_value(&r).unwrap();
        assert_eq!(json["status"], "listener_failed");
        assert_eq!(json["os"], "windows");
        assert_eq!(serde_json::to_value(DiagnosticStatus::RouterOnly).unwrap(), "router_only");
    }

    #[test]
    fn wording_is_plain_and_only_about_this_system() {
        let cases = || [vec![], vec![iface(false, true)], vec![iface(false, false)], vec![iface(true, false)]];
        for os in ["windows", "macos", "linux", "android"] {
            for (ifaces, wireless) in cases().into_iter().zip([true, false, false, false]).chain([(vec![], false)]) {
                let r = report(ifaces, None, os, wireless);
                let text = format!("{} {}", r.headline, r.recommendations.join(" "));
                for jargon in ["MTU", "APIPA", "169.254", "link-local", "sudo", "dministrator", "root "] {
                    assert!(!text.contains(jargon), "{os}: {jargon} in {text}");
                }
                assert!(os == "macos" || !text.contains("System Settings"), "{os}: {text}");
                assert!(os == "linux" || !text.contains("thunderbolt-net"), "{os}: {text}");
            }
        }
    }
}
