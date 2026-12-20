//! One-click repair for the most common "plug-and-play" failure: this PC's cable adapter
//! holds a manual IPv4 address while the peer is on automatic (`169.254.x.x`) addressing,
//! so the two sides are on different networks.
//!
//! The fix switches only that adapter back to automatic addressing. Windows shows its own
//! administrator prompt; nothing happens unless the user approves it.

use crate::error::{Result, WireLinkError};
use crate::network::interface::scan_cable_interfaces;

/// Adapter names come back from the OS scan, but they are checked again here because the
/// value crosses the IPC boundary and ends up in a command line.
fn is_safe_adapter_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-' | '(' | ')' | '*' | '#'))
}

pub fn set_adapter_automatic(interface_name: &str) -> Result<String> {
    if !is_safe_adapter_name(interface_name) {
        return Err(WireLinkError::Security("Unsupported adapter name".into()));
    }
    // Only a direct-cable adapter we currently see may be changed, never a router-facing one.
    let known = scan_cable_interfaces()
        .into_iter()
        .any(|i| i.name == interface_name && !i.has_default_gateway);
    if !known {
        return Err(WireLinkError::Protocol(
            "That adapter is not an active direct-cable adapter.".into(),
        ));
    }

    #[cfg(target_os = "windows")]
    {
        use base64::Engine;
        use crate::network::interface::quiet_command;

        // netsh runs inside an elevated cmd.exe whose output is redirected to a temp file, so the
        // real message can be shown (a bare exit code cannot tell "already automatic" from a failure).
        let out_file = std::env::temp_dir().join(format!("wirelink_netsh_{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&out_file);
        let out_path = out_file.to_string_lossy().replace('\'', "''");
        let script = format!(
            "$ErrorActionPreference='Stop'; \
             $p = Start-Process -FilePath 'cmd.exe' -Verb RunAs -Wait -WindowStyle Hidden -PassThru \
             -ArgumentList '/c netsh interface ipv4 set address name=\"{interface_name}\" source=dhcp > \"{out_path}\" 2>&1'; \
             exit $p.ExitCode"
        );
        let utf16: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);

        let out = quiet_command("powershell")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &encoded])
            .output()?;
        let netsh_text = std::fs::read_to_string(&out_file).unwrap_or_default();
        let _ = std::fs::remove_file(&out_file);
        let netsh_line = netsh_text
            .lines()
            .map(|l| l.trim())
            .find(|l| !l.is_empty())
            .unwrap_or("")
            .to_string();

        if out.status.success() {
            Ok(format!(
                "'{interface_name}' is set to automatic IP. It can take up to 30 seconds to get an address."
            ))
        } else if netsh_line.to_lowercase().contains("already enabled") {
            Ok(format!(
                "'{interface_name}' is already on automatic IP. Unplug and re-plug the cable on both PCs to get fresh addresses."
            ))
        } else if netsh_line.is_empty() {
            Err(WireLinkError::Protocol(
                "Windows did not apply the change. The administrator prompt was probably declined.".into(),
            ))
        } else {
            Err(WireLinkError::Protocol(format!("Windows reported: {netsh_line}")))
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err(WireLinkError::Protocol(format!(
            "Automatic repair is only available on Windows. Set '{interface_name}' to automatic (DHCP / link-local) in your network settings."
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::is_safe_adapter_name;

    #[test]
    fn accepts_real_adapter_names() {
        for n in ["Ethernet", "Ethernet 5", "Local Area Connection* 10", "enp3s0", "USB4(TM) P2P Network Adapter"] {
            assert!(is_safe_adapter_name(n), "{n}");
        }
    }

    #[test]
    fn rejects_injection_attempts() {
        for n in ["", "Ethernet\"; calc", "a'b", "x;y", "a&b", "a|b", "$env:x", "`x", "a\nb", "%PATH%"] {
            assert!(!is_safe_adapter_name(n), "{n:?}");
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
mod live_tests {
    /// Manual test: triggers a real Windows administrator prompt.
    /// Run with `cargo test --lib live_fix -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_fix() {
        let name = std::env::var("WIRELINK_FIX_ADAPTER").unwrap_or_else(|_| "Ethernet".into());
        let r = super::set_adapter_automatic(&name);
        println!("result: {r:?}");
        assert!(r.is_ok());
    }
}
