use crate::network::interface::quiet_command;

/// Check whether the current process is running with Administrator (Windows) or root (Unix) privileges.
pub fn is_elevated() -> bool {
    #[cfg(target_os = "windows")]
    {
        // `net session` succeeds only when running in an elevated token on Windows.
        // Elevation cannot change while the process runs, so check once.
        static ELEVATED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ELEVATED.get_or_init(|| {
            quiet_command("net")
                .arg("session")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
        })
    }
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no preconditions and never fails.
        unsafe { libc::geteuid() == 0 }
    }
}

/// Apply OS-level cable optimizations when `elevated_mode` is enabled AND the process is elevated.
/// When running unelevated (future commercial mode), returns clear guided instructions instead of failing.
pub fn apply_cable_optimizations(
    interface_name: &str,
    target_mtu: u32,
    listen_port: u16,
    discovery_port: u16,
    elevated_mode: bool,
) -> Vec<String> {
    let mut notes = Vec::new();
    let elevated = is_elevated();

    if !elevated_mode {
        notes.push("Unelevated (commercial) mode active: skipping automatic MTU/firewall edits.".into());
        notes.push(format!(
            "Ensure ports TCP {listen_port} and UDP {discovery_port} are allowed on your cable interface."
        ));
        return notes;
    }

    if !elevated {
        notes.push("Elevated mode is enabled in Settings, but WireLink is not running as Admin/root.".into());
        #[cfg(target_os = "windows")]
        notes.push("Re-launch as Administrator or run src-tauri/scripts/setup-windows-firewall.ps1.".into());
        #[cfg(target_os = "linux")]
        notes.push("Re-launch with `sudo -E` or run src-tauri/scripts/setup-linux-thunderbolt.sh.".into());
        #[cfg(target_os = "macos")]
        notes.push("Run with sudo to tune Thunderbolt Bridge MTU, or allow Local Network access in System Settings.".into());
        return notes;
    }

    #[cfg(target_os = "windows")]
    {
        // Allow WireLink TCP/UDP ports through Windows Defender Firewall.
        let tcp_out = quiet_command("netsh")
            .args([
                "advfirewall",
                "firewall",
                "add",
                "rule",
                "name=WireLink TCP",
                "dir=in",
                "action=allow",
                "protocol=TCP",
                &format!("localport={listen_port}"),
            ])
            .output();
        match tcp_out {
            Ok(o) if o.status.success() => notes.push(format!("Windows Firewall rule applied for TCP {listen_port}.")),
            _ => notes.push("Could not add Windows Firewall TCP rule automatically.".into()),
        }

        let udp_out = quiet_command("netsh")
            .args([
                "advfirewall",
                "firewall",
                "add",
                "rule",
                "name=WireLink UDP Discovery",
                "dir=in",
                "action=allow",
                "protocol=UDP",
                &format!("localport={discovery_port}"),
            ])
            .output();
        match udp_out {
            Ok(o) if o.status.success() => notes.push(format!("Windows Firewall rule applied for UDP {discovery_port}.")),
            _ => notes.push("Could not add Windows Firewall UDP rule automatically.".into()),
        }

        // Match USB4/Ethernet MTU to target (e.g., 9000 for Mac <-> Windows symmetry).
        let mtu_out = quiet_command("netsh")
            .args([
                "interface",
                "ipv4",
                "set",
                "subinterface",
                interface_name,
                &format!("mtu={target_mtu}"),
                "store=active",
            ])
            .output();
        match mtu_out {
            Ok(o) if o.status.success() => notes.push(format!("Set MTU={target_mtu} on {interface_name}.")),
            _ => notes.push(format!("MTU tuning skipped on {interface_name} (adapter may cap below {target_mtu}).")),
        }
    }

    #[cfg(target_os = "linux")]
    {
        // Ensure thunderbolt-net module is loaded for USB4/TB inter-domain links.
        let _ = quiet_command("modprobe").arg("thunderbolt-net").output();

        // Authorize any unauthorized Thunderbolt peer domains under `user` security mode.
        if let Ok(entries) = std::fs::read_dir("/sys/bus/thunderbolt/devices") {
            for entry in entries.flatten() {
                let auth_path = entry.path().join("authorized");
                if auth_path.exists() {
                    if let Ok(val) = std::fs::read_to_string(&auth_path) {
                        if val.trim() == "0" {
                            if std::fs::write(&auth_path, "1").is_ok() {
                                notes.push(format!("Authorized Thunderbolt device {:?}", entry.file_name()));
                            }
                        }
                    }
                }
            }
        }

        let mtu_out = quiet_command("ip")
            .args(["link", "set", "dev", interface_name, "mtu", &target_mtu.to_string()])
            .output();
        match mtu_out {
            Ok(o) if o.status.success() => notes.push(format!("Set MTU={target_mtu} on {interface_name}.")),
            _ => notes.push(format!("MTU tuning skipped on {interface_name}.")),
        }
    }

    #[cfg(target_os = "macos")]
    {
        let mtu_out = quiet_command("ifconfig")
            .args([interface_name, "mtu", &target_mtu.to_string()])
            .output();
        match mtu_out {
            Ok(o) if o.status.success() => notes.push(format!("Set MTU={target_mtu} on {interface_name}.")),
            _ => notes.push(format!("MTU tuning skipped on {interface_name} (verify adapter max MTU).")),
        }
    }

    notes
}
