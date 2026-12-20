use crate::config::AppConfig;
use crate::network::interface::{scan_cable_interfaces, CableInterface, CableKind};
use crate::privilege::is_elevated;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticStatus {
    Ready,
    WaitingForIp,
    NoCableDetected,
    PossibleChargeOnlyOrNonUsb4,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticReport {
    pub has_cable_link: bool,
    pub active_interfaces: Vec<CableInterface>,
    pub status: DiagnosticStatus,
    pub headline: String,
    pub recommendations: Vec<String>,
    pub is_elevated: bool,
    pub elevated_mode_enabled: bool,
    pub privilege_notes: Vec<String>,
}

pub fn build_diagnostics(cfg: &AppConfig) -> DiagnosticReport {
    let ifaces = scan_cable_interfaces();
    let eligible: Vec<&CableInterface> = ifaces.iter().filter(|i| i.eligible_for_binding).collect();
    let elevated = is_elevated();

    let (status, headline, mut recs) = if let Some(best) = eligible.first() {
        let label = match best.kind {
            CableKind::Usb4Thunderbolt => "USB4 / Thunderbolt",
            CableKind::DirectEthernet => "Direct Ethernet",
            CableKind::UsbEthernetAdapter => "USB–RJ45 Adapter",
            CableKind::UnknownWired => "Wired Link",
        };
        let mut r = Vec::new();
        if best.kind == CableKind::Usb4Thunderbolt {
            if let Some(mtu) = best.mtu {
                if mtu < 9000 {
                    r.push(format!(
                        "MTU is {mtu} on {}. Match both sides to 9000 (click Auto-Tune) to avoid Mac↔Windows asymmetric speed.",
                        best.name
                    ));
                }
            }
        }
        (
            DiagnosticStatus::Ready,
            format!("Cable ready: {label} ({})", best.ip),
            r,
        )
    } else if !ifaces.is_empty() {
        (
            DiagnosticStatus::WaitingForIp,
            "Cable detected — negotiating link-local IP".to_string(),
            vec!["Wait 5–15 seconds for 169.254.x.x (APIPA) assignment with no router.".into()],
        )
    } else {
        (
            DiagnosticStatus::NoCableDetected,
            "No USB4/Thunderbolt or Ethernet cable link detected".to_string(),
            vec![
                "If using USB-C to USB-C: verify BOTH laptops support USB4/Thunderbolt and your cable is rated 40 Gbps+ (not charging-only).".into(),
                "If either laptop lacks USB4/TB: plug in a Cat6 Ethernet cable directly or use USB-A/C to RJ45 adapters.".into(),
                "On Linux with Thunderbolt/USB4, ensure `sudo modprobe thunderbolt-net` is loaded.".into(),
            ],
        )
    };

    let mut privilege_notes = Vec::new();
    if cfg.elevated_mode && !elevated {
        privilege_notes.push("Running without Admin/root — auto-MTU and firewall helper paused.".into());
    } else if !cfg.elevated_mode {
        privilege_notes.push("Commercial unelevated mode enabled.".into());
    }

    if cfg!(target_os = "macos") {
        recs.push("macOS 15+: ensure WireLink is enabled in System Settings → Privacy & Security → Local Network.".into());
    }

    DiagnosticReport {
        has_cable_link: !eligible.is_empty(),
        active_interfaces: ifaces,
        status,
        headline,
        recommendations: recs,
        is_elevated: elevated,
        elevated_mode_enabled: cfg.elevated_mode,
        privilege_notes,
    }
}
