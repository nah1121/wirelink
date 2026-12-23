//! One-click repair for the most common "plug-and-play" failure: this PC's cable adapter
//! holds a manual IPv4 address while the peer is on automatic (`169.254.x.x`) addressing,
//! so the two sides are on different networks.
//!
//! The fix switches only that adapter back to automatic addressing. Windows shows its own
//! administrator prompt; nothing happens unless the user approves it.

use crate::error::{Result, WireLinkError};
use crate::privilege::require_cable_adapter;

/// Waits for the user to answer the administrator prompt, so call it from a blocking thread.
pub fn set_adapter_automatic(interface_name: &str) -> Result<String> {
    require_cable_adapter(interface_name)?;

    #[cfg(target_os = "windows")]
    {
        use crate::network::win_addrs::is_ipv4_automatic;
        use crate::privilege::elevated::run_netsh;

        // Checked first: no prompt for nothing, and netsh reports this case as a failure.
        if is_ipv4_automatic(interface_name) == Some(true) {
            return Ok(format!(
                "'{interface_name}' is already set to automatic. Unplug the cable and plug it back in on both computers."
            ));
        }
        let code = run_netsh(&format!(
            "interface ipv4 set address name=\"{interface_name}\" source=dhcp"
        ))?;
        // The adapter's own state decides, not only the exit code.
        if code == 0 || is_ipv4_automatic(interface_name) == Some(true) {
            Ok(format!(
                "'{interface_name}' is set to automatic. It can take up to 30 seconds to connect."
            ))
        } else {
            Err(WireLinkError::Protocol(format!(
                "Windows could not change '{interface_name}'. Open Settings > Network & internet > Ethernet and set IP assignment to Automatic (DHCP)."
            )))
        }
    }
    #[cfg(target_os = "macos")]
    {
        Err(WireLinkError::Protocol(format!(
            "Open System Settings > Network, choose the adapter ({interface_name}), and under Details > TCP/IP set Configure IPv4 to Using DHCP."
        )))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Err(WireLinkError::Protocol(format!(
            "Open your network settings, choose the adapter ({interface_name}), and set IPv4 to Automatic or Link-Local Only."
        )))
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
