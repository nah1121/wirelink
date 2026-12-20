# WireLink — Cross-OS Cable-Only File Transfer & Remote Browser

**WireLink** is a Tauri v2 + Rust application for **Windows 11, Linux, and macOS** that gives you plug-and-play, **strictly cable-only**, bidirectional file transfers and remote folder browsing over:
- **USB-C (USB4 / Thunderbolt 3 / 4 / 5)** inter-domain links (`USB4NET`, `Thunderbolt Bridge`, `thunderbolt-net`)
- **Direct Ethernet** (Cat5e / Cat6 / Cat6a, Auto-MDI-X — no crossover cable needed)
- **RJ45–to–USB-A and RJ45–to–USB-C adapters** (on one or both computers)

No Wi-Fi, no router, no cloud, and **no custom kernel drivers**. WireLink binds its sockets directly to the physical wired interface so traffic never leaves the cable.

## Key Features
- **Strict Cable-Only Binding**: Filters out Wi-Fi, VPNs, loopback, and router-backed interfaces; binds discovery and TLS 1.3 transfer sockets directly to the peer-to-peer cable interface (`169.254.x.x` link-local or private direct subnet).
- **Bidirectional Transfers + BLAKE3 Resume**: Stream files and folders both ways in fixed 1 MB chunks with BLAKE3 integrity verification and automatic `.wirelink.part` resume on disconnect.
- **Remote Folder Browse**: Explore the connected peer's shared directory like a drive—list directories, inspect sizes/dates, download files or folders, upload into any subfolder, and create directories.
- **Dual Privilege Mode (`elevated_mode`)**:
  - **Elevated (Current Dev/Pro Mode)**: Automatically applies MTU `9000` tuning (fixes the Windows `62000` vs. macOS `1500` USB4 asymmetry bug), adds Windows Firewall allow rules, and checks/loads `thunderbolt-net` + device authorization on Linux.
  - **Unelevated (Commercial Release Mode)**: Flip `elevated_mode: false` in Settings or `config.rs` and the exact same core runs with zero admin/root requirements, surfacing guided one-click user prompts instead.
- **Security Built In**:
  - TLS 1.3 (`rustls` + `rcgen` persisted self-signed device certificate)
  - 6-digit Pairing PIN + SHA-256 certificate fingerprint pinning (TOFU)
  - Strict `path_guard` rejecting `..`, absolute paths, Windows reserved names (`CON`, `PRN`, `NUL`, etc.), illegal characters, and symlink escapes
- **Honest USB-C Diagnostics**: Detects when a USB-C cable is **charging-only** or attached to a **non-USB4 port**, and directs you to plug in a rated 40 Gbps+ USB4/TB cable or a USB-to-RJ45 Ethernet adapter.

## Build & Run Prerequisites
- **Node.js 20+** and **npm**
- **Rust (stable, 1.80+)** via `rustup`
- **Tauri v2 OS dependencies**:
  - **Windows 11**: MSVC Build Tools + WebView2 (pre-installed on Win 11)
  - **Linux (Debian/Ubuntu)**: `sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev`
  - **macOS**: Xcode Command Line Tools (`xcode-select --install`)

### Development
```bash
npm install
npx tauri dev
```

### Release Build
```bash
npm run build
npx tauri build
```

### Running Elevated (Current Dev Mode) vs. Unelevated (Commercial Mode)
- **Windows 11**: Run your terminal/binary **As Administrator** for auto-MTU and firewall rules (or run `src-tauri/scripts/setup-windows-firewall.ps1` once from an elevated PowerShell).
- **Linux**: Run with `sudo -E` for auto `modprobe thunderbolt-net`, sysfs authorization, and MTU tuning (or run `src-tauri/scripts/setup-linux-thunderbolt.sh`).
- **macOS**: Grant **Local Network** permission on first launch (`System Settings → Privacy & Security → Local Network`). `src-tauri/Info.plist` already declares `NSLocalNetworkUsageDescription`.

## Quick Testing Matrix (No RJ45 Needed Yet)
1. **Windows 11 ↔ Linux** (USB4/TB4 cable): Plug in a rated 40 Gbps+ Type-C cable. On Linux, run `sudo modprobe thunderbolt-net` if not built-in. Start WireLink on both machines—look for `USB4 / Thunderbolt` in the Cable Status Bar.
2. **Windows 11 ↔ macOS** (USB4/TB4 cable): Plug in the Type-C cable. Both sides enumerate `USB4NET` / `Thunderbolt Bridge`. Enable Elevated Mode to match MTU `9000` on both sides for symmetric ~13–15 Gbps speeds.
3. **RJ45 / USB-A or USB-C Ethernet Adapters (Future)**: Plug straight into both machines—no router or crossover cable needed (Auto-MDI-X). WireLink automatically detects the adapter and binds via `169.254.x.x`.

## Important Hardware Reality Check
If you test with a plain **USB-C charging cable** or if one laptop lacks **USB4 / Thunderbolt**, no software or driver can establish a direct link over USB-C alone (consumer laptop ports only expose `xHCI` host silicon). WireLink's Diagnostics panel will clearly flag that and recommend a rated USB4/TB cable or a USB-to-RJ45 adapter.

## Switching to Unelevated Commercial Distribution
1. Set `elevated_mode` default to `false` in `src-tauri/src/config.rs`.
2. Handle Windows Firewall rules inside your installer (NSIS/WiX) instead of at runtime.
3. Sign your binaries:
   - **Windows**: Microsoft Store (MSIX, $0) or Certum OV (~$99/yr) / EV (~$299/yr+, orgs only).
   - **macOS**: Apple Developer Program ($99/yr) with Developer ID + Notarization.
   - **Linux**: AppImage / Flatpak / `.deb` ($0).
