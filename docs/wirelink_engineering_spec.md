# WireLink — Complete End-to-End Engineering Specification

> This is the original plan from before the first version. Version 0.3 replaced parts of it, including the elevated mode, pairing and the transfer protocol. See [ARCHITECTURE.md](ARCHITECTURE.md) for how WireLink works now.

**Version:** 1.0 (December 2026)

**Target Platforms:** Windows 11, Linux, macOS (all 6 OS pairs)

**Stack:** Tauri v2 + Rust (2021 edition) + React 18 / TypeScript / Vite

**Primary Purpose:** Plug-and-play, strictly cable-only, bidirectional file transfer and remote folder browsing between two computers without a router, Wi-Fi, cloud, or custom kernel drivers.

## 1. Product Overview & Problem Statement

### 1.1 What WireLink Is

WireLink is a cross-platform desktop application that lets two computers transfer files/folders both ways and browse each other's shared directory directly over a physical cable—similar in simplicity to plugging a smartphone into a PC.

It works across any combination of **Windows 11, Linux, and macOS** over:

* **USB-C (USB4 / Thunderbolt 3 / 4 / 5)** inter-domain cables (`USB4NET`, `Thunderbolt Bridge`, `thunderbolt-net`)

* **Direct Ethernet cables** (Cat5e / Cat6 / Cat6a; straight-through works via Auto-MDI-X)

* **RJ45–to–USB-A and RJ45–to–USB-C Ethernet adapters** (on one or both computers)

### 1.2 Why Regular USB Cables Don't Work (Hard Hardware Constraint)

Standard USB 1.x/2.0/3.x is an asymmetric **host-to-device** bus. Smartphones work over USB because they implement Dual-Role Device (DRD) and speak MTP as a *device*. Consumer laptops only expose host-only **xHCI** controllers (device controllers like Intel `xDCI` are disabled in firmware/BIOS). Therefore:

* A plain USB-A–to–USB-A cable cannot transfer files and risks backfeeding 5V VBUS.

* A non-USB4 / non-Thunderbolt USB-C port cannot directly talk to another laptop's USB-C port via software or drivers alone.

* A charging-only USB-C cable lacks high-speed data lanes and cannot establish a USB4/TB link.

WireLink solves this in **userspace with zero custom kernel drivers** by binding directly to the point-to-point interfaces already exposed by the OS for USB4/Thunderbolt and Ethernet/USB-RJ45 links.

## 2. Goals & Non-Goals

### 2.1 Goals

* Zero router, DHCP server, Wi-Fi, internet, or cloud dependency.

* Strict cable-only isolation: discovery and transfer traffic must never leave over Wi-Fi, VPN, or WAN.

* Bidirectional one-off file and recursive folder transfers (preserving empty folders) with BLAKE3 integrity verification and crash/disconnect resume.

* Drive-like **Remote Folder Browse** (list directory, inspect size/modified date, pull files/folders, upload into subfolder, create folders).

* Dual privilege architecture: `elevated_mode: true` for current dev/pro auto-tuning (MTU 9000, firewall rules, Linux `thunderbolt-net` auth) and `elevated_mode: false` for unelevated commercial distribution.

* Cross-OS security by default: TLS 1.3, 6-digit SAS pairing PIN, full SHA-256 certificate pinning (TOFU), strict path sanitization, and disk-space pre-checks.

### 2.2 Non-Goals (Out of Scope for v1.0)

* Writing custom kernel drivers (WHQL/WHCP or Apple DriverKit).

* Continuous real-time folder syncing (different product category; use Syncthing for continuous mirroring).

* Supporting non-USB4/non-Thunderbolt direct USB-C–to–USB-C cabling without RJ45 adapters.

* Supporting public-internet/WAN relays.

## 3. Supported Hardware Matrix & Expected Real-World Speeds

| Connection Method | OS Support | Typical Hardware Cost | Realistic Throughput | Key Gotcha | 
| ----- | ----- | ----- | ----- | ----- | 
| **USB4 / TB4 direct cable** | All 6 pairs (TB4/USB4 host routers req.) | \$15–$40 (40 Gbps rated cable) | **12.8–16.4 Gbps** (\~1.6–2.0 GB/s) when MTUs match | Windows `62000` vs. macOS `1500` MTU causes \~5.3 Gbps asymmetry unless both match `9000`. | 
| **Thunderbolt 5 direct cable** | Modern M4 Pro/Max+ / TB5 PCs | \~\$69 (Apple 1 m Pro) / $20–$45 3rd-party | Up to **\~63.9 Gbps** (\~7.9 GB/s) M–M | Requires rated 80 Gbps TB5 cable. | 
| **Direct Ethernet (1GbE)** | All 6 pairs (built-in RJ45) | \$5–$15 (Cat6 cable) | **90–115 MB/s** | None—Auto-MDI-X removes crossover cable requirement. | 
| **Direct Ethernet / USB-RJ45 (2.5GbE)** | All 6 pairs (RTL8156 / AX88179A) | \$5–$15 cable + adapter | **270–285 MB/s** | Avoid USB 2.0 RJ45 dongles (cap at \~30–40 MB/s). | 
| **Direct Ethernet (10GbE)** | All 6 pairs (Cat6a) | Higher (NICs/adapters) | **450–850+ MB/s** single stream | macOS caps USB 3.2 Gen 2x2 RTL8159 adapters at \~7 Gbps. | 
| **Plain USB-C charging cable** | **Not supported** | — | 0 (no inter-domain link) | Diagnostics panel flags and directs user to USB4 cable or RJ45 adapter. | 

## 4. System Architecture & Repository Layout

```
wirelink/
├── README.md
├── package.json                           # React 18, Vite 6, TypeScript 5.7, Tauri v2 JS API, Lucide
├── tsconfig.json
├── vite.config.ts
├── index.html
├── .github/workflows/build.yml            # CI matrix: ubuntu-22.04, windows-latest, macos-latest
├── src/                                   # Frontend (WebView)
│   ├── main.tsx                           # React root
│   ├── styles.css                         # Dark-slate technical theme
│   ├── types.ts                           # Shared interfaces matching Rust structs
│   ├── api.ts                             # Typed Tauri v2 invoke/listen client (16 commands)
│   └── App.tsx                            # Transfer, Browse, Diagnostics, Settings & Pairing Modal
└── src-tauri/                             # Rust Backend
    ├── Cargo.toml                         # Dependencies & platform crates
    ├── build.rs                           # tauri_build::build()
    ├── tauri.conf.json                    # App config, CSP, bundle & macOS Info.plist link
    ├── Info.plist                         # macOS NSLocalNetworkUsageDescription & Bonjour declaration
    ├── capabilities/default.json          # Tauri v2 ACL (core:default, dialog:default, dialog:allow-open)
    ├── icons/README.md                    # Instructions for `npx tauri icon`
    ├── scripts/
    │   ├── setup-windows-firewall.ps1     # Elevated Win 11 firewall + MTU 9000 helper
    │   ├── setup-linux-thunderbolt.sh     # Elevated Linux thunderbolt-net + sysfs auth + ufw
    │   └── setup-macos-thunderbolt.sh     # Elevated macOS Thunderbolt Bridge MTU 9000 helper
    └── src/
        ├── main.rs                        # Binary entry point -> wirelink_lib::run()
        ├── lib.rs                         # rustls CryptoProvider init, AppState, 3 background loops, IPC handler
        ├── error.rs                       # Unified serializable WireLinkError enum
        ├── config.rs                      # Persistent AppConfig JSON + elevated_mode toggle
        ├── privilege.rs                   # Elevated vs unelevated OS optimization abstraction
        ├── network/
        │   ├── mod.rs
        │   ├── interface.rs               # Cross-OS cable classifier, MTU readers, cable-only IP gate
        │   ├── discovery.rs               # Single-hop multicast + APIPA broadcast UDP beacon loop
        │   └── diagnostics.rs             # DiagnosticReport builder & cable troubleshooting hints
        ├── security/
        │   ├── mod.rs
        │   ├── tls.rs                     # rcgen self-signed cert + rustls TLS 1.3 + SHA-256 pinning
        │   ├── pairing.rs                 # Deterministic 6-digit SAS PIN + trusted_peers store
        │   └── path_guard.rs              # Cross-OS filename sanitizer, traversal & symlink guard
        ├── transfer/
        │   ├── mod.rs
        │   ├── hasher.rs                  # CHUNK_SIZE=1MiB, part_path_for, check_free_space, async BLAKE3
        │   └── manager.rs                 # Thread-safe TransferManager queue & cancellation
        ├── protocol/
        │   ├── mod.rs
        │   ├── frames.rs                  # Length-prefixed JSON control frames (16 MiB cap)
        │   ├── server.rs                  # TLS 1.3 server with cable-only IP gate
        │   └── client.rs                  # Pinned TLS 1.3 client (Browse, Mkdir, Push, Pull)
        └── commands.rs                    # 16 Tauri IPC commands incl. recursive folder ops

```

### 4.1 High-Level Dataflow

```
flowchart LR
    UI["React/TS Frontend"] <-->|Tauri v2 IPC & Events| CMD["commands.rs"]
    CMD --> CFG["AppConfig & Trust Store"]
    CMD --> TM["TransferManager"]
    CMD --> CLI["TLS 1.3 Client (pinned SHA-256)"]
    BG1["interface.rs + discovery.rs"] -->|peers-updated| UI
    BG2["diagnostics.rs (3s poll)"] -->|diagnostics-updated| UI
    CLI <-->|"Direct Cable Only (TCP 54321)"| SRV["Peer TLS 1.3 Server"]
    SRV --> PG["path_guard + free-space + BLAKE3"]
    SRV -->|transfers-updated| UI

```

## 5. Networking & Strict Cable-Only Enforcement Spec

### 5.1 Interface Classification (`network/interface.rs`)

Every interface from `if-addrs::get_if_addrs()` is evaluated:

1. **Excluded immediately** (case-insensitive substring match): `lo`, `wlan`, `wi-fi`, `wifi`, `wlp`, `wlx`, `awdl`, `llw`, `tun`, `tap`, `wg`, `tailscale`, `zerotier`, `utun`, `docker`, `br-`, `veth`, `virbr`, `vmnet`, `vbox`, `hyper-v`, `wsl`, `bluetooth`, `bnep`, `anpi`, `awdl0`, `ap1`.

2. **Classified into `CableKind`**:

   * `usb4_thunderbolt`: `thunderbolt`, `usb4`, starts with `tb`, or macOS `bridge0`.

   * `usb_ethernet_adapter`: starts with `enx`, or contains `usb`, `asix`, `realtek`, `ax88179`, `rtl815`.

   * `direct_ethernet`: starts with `eth`, `enp`, `eno`, `ens`, contains `ethernet`, or macOS `en*`.

3. **Priority sort order:**

   1. `usb4_thunderbolt` + link-local (`169.254.x.x`)

   2. `usb4_thunderbolt` + private RFC1918

   3. `direct_ethernet` + link-local

   4. `usb_ethernet_adapter` + link-local

   5. Other eligible private wired interfaces

4. **Eligibility:** Must hold an IPv4 address in either `169.254.0.0/16` (APIPA zero-router link-local) or RFC1918 private space (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`).

### 5.2 Inbound Cable-Only Gate (`is_ip_on_cable_interface`)

On every accepted TCP connection, `server.rs` verifies `peer_addr.ip()` before running the TLS handshake:

* Accepts if IPv4 is link-local (`169.254.x.x`).

* Accepts if `(local_ip & netmask) == (peer_ip & netmask)` for any currently eligible wired interface.

* **Drops immediately** otherwise, blocking Wi-Fi, VPN, or WAN peers.

### 5.3 Cross-OS MTU Reading

* **Linux:** `/sys/class/net/<iface>/mtu`

* **macOS:** parse `mtu <N>` from `ifconfig <iface>`

* **Windows:** parse first integer column matching `<iface>` in `netsh interface ipv4 show subinterfaces`

## 6. Discovery Protocol Spec (`network/discovery.rs`)

* **Transport:** UDP port `54322` (`DEFAULT_DISCOVERY_PORT`)

* **Multicast group:** `239.255.77.76` (`DISCOVERY_MULTICAST_V4`), `TTL = 1`, `multicast_loop_v4 = false`, bound with `set_multicast_if_v4(&local_ip)` on **every** eligible cable interface.

* **Broadcast fallback:** When `active.is_link_local == true`, also transmits to `169.254.255.255:54322` (`SO_BROADCAST = true`) in case an adapter/firewall drops multicast.

* **Beacon interval:** Every 2 seconds; listen window 350 ms per interface.

* **Stale pruning:** Peers not seen for `> 15 seconds` are removed and `peers-updated` is emitted.

* **JSON Beacon Schema:**

```
{
  "device_id": "uuid-v4",
  "device_name": "Workstation-A",
  "os": "windows",
  "port": 54321,
  "fingerprint_sha256": "<64-char lowercase hex>"
}

```

## 7. Wire Protocol & Framing Spec (`protocol/`)

* **Transport:** TCP port `54321` (`DEFAULT_TRANSFER_PORT`) wrapped in **TLS 1.3** (`tokio-rustls` + `rustls` 0.23 with `ring` provider).

* **Control framing:** `4-byte big-endian unsigned length (u32)` followed by UTF-8 JSON payload. Maximum frame size: **16 MiB** (hard cap against OOM attacks).

* **Data streaming:** Raw binary bytes streamed directly on the TLS socket after `PushReady` or `PullReady`, in fixed **1 MiB** (`CHUNK_SIZE = 1_048_576`) buffers.

### 7.1 Request Operations (`RequestFrame`, tagged by `"op"`)

| `op` | Fields | Behavior | 
| ----- | ----- | ----- | 
| `ping` | *(none)* | Returns `pong` with `device_id`, `device_name`, `os`, and full `fingerprint_sha256`. | 
| `browse_dir` | `relative_path: string` | Lists directory inside `shared_dir` (hides `*.wirelink.part` files; dirs sorted first). | 
| `mkdir` | `relative_path: string` | Creates directory tree inside `shared_dir` via `path_guard`. | 
| `push_file_init` | `relative_path, total_bytes, blake3_hex` | Checks free space, inspects existing `.wirelink.part` length for resume, replies `push_ready { resume_offset }`, streams remaining bytes, verifies BLAKE3, atomically renames to final path, replies `ok`. | 
| `pull_file` | `relative_path, offset` | Resolves file inside `shared_dir`, computes BLAKE3, replies `pull_ready { file_name, total_bytes, blake3_hex, start_offset }`, streams bytes from `start_offset`. | 

### 7.2 Resume Semantics

* Partial downloads/uploads live at `<parent>/<filename>.wirelink.part` (via `part_path_for()`, avoiding double-dots on extensionless files).

* On reconnect, sender/receiver queries existing `.wirelink.part` byte length (`resume_offset`) and seeks both files to that offset.

* After EOF, the receiver runs a full streaming BLAKE3 verification (`spawn_blocking`) before `fs::rename(&part_path, &final_path)`. On mismatch, the rename is aborted and `ChecksumMismatch` is returned.

## 8. Security & Trust Model Spec (`security/`)

1. **Startup Crypto Init:** `lib.rs` must call `rustls::crypto::ring::default_provider().install_default()` before any TLS builder call (required by `rustls` 0.23+).

2. **Device Identity (`tls.rs`):** On first launch, `rcgen` generates a self-signed certificate (`wirelink.local` + hostname SAN) persisted as `device.cert.der` and `device.key.der` inside `dirs::config_dir()/wirelink/`.

3. **TOFU Pinning:** Clients use `PinnedCertVerifier`, comparing the server certificate's SHA-256 hex digest against the pinned **full 64-character** hex stored in `config.trusted_peers[device_id]`.

4. **6-Digit SAS Pairing PIN (`pairing.rs`):** Sort `(fp_a, fp_b)` lexicographically, compute `SHA256(first + ":" + second)`, take the first 4 bytes as big-endian `u32 mod 1_000_000`, zero-padded to 6 digits. Both PCs display the exact same PIN to catch MITM attacks.

5. **Path Guard (`path_guard.rs`):**

   * Replaces `< > : " / \ | ? *` and control chars with `_`.

   * Trims trailing spaces/dots; prefixes Windows reserved names (`CON`, `PRN`, `AUX`, `NUL`, `COM1–9`, `LPT1–9`) with `_`.

   * Rejects `..`, root dirs, Windows drive prefixes, null bytes, and non-UTF8 components.

   * Canonicalizes existing targets and verifies `target.starts_with(root)` to block symlink escapes.

6. **Resource Safety:** Fixed 1 MiB chunk buffers (no whole-file RAM loading), 16 MiB control-frame limit, and `sysinfo::Disks` free-space check (`check_free_space`) before accepting incoming writes.

## 9. Transfer Engine & Dual Privilege Model

### 9.1 Transfer Queue (`transfer/manager.rs`)

* Tracks `TransferJob` items (`id`, `direction`, `peer_name`, `file_name`, `relative_path`, `total_bytes`, `transferred_bytes`, `speed_bytes_per_sec`, `blake3_hex`, `status`, `error`, `resumed_from_byte`).

* `status` lifecycle: `queued → hashing → transferring → verifying → completed | failed | cancelled`.

* `blake3_file_hex_async` executes on `tokio::task::spawn_blocking` so hashing multi-GB files never blocks async sockets.

### 9.2 Elevated (Dev/Pro) vs. Unelevated (Commercial) Mode (`privilege.rs`)

Controlled by `AppConfig.elevated_mode` (`true` by default for dev/pro; set `false` for commercial release):

* **Elevated mode when Admin/root:**

  * **Windows 11:** Runs `netsh advfirewall` allow rules for TCP `54321` & UDP `54322`, plus `netsh interface ipv4 set subinterface <iface> mtu=9000 store=active`.

  * **Linux:** Runs `modprobe thunderbolt-net`, authorizes `/sys/bus/thunderbolt/devices/*/authorized` (`0 → 1`), and runs `ip link set dev <iface> mtu 9000`.

  * **macOS:** Runs `ifconfig <iface> mtu 9000`.

* **Unelevated mode (or non-admin launch):** Never crashes or fails hard—returns clear, actionable guidance strings for the user/installer.

## 10. UI / UX & IPC Contract

### 10.1 UI Views (`src/App.tsx`)

1. **Top Status Bar:** Brand badge, live Cable Status badge (`ready` / `waiting_for_ip` / `no_cable_detected`), Privilege badge (`Elevated` / `Unelevated`), manual Refresh button.

2. **Sidebar:** 4 navigation tabs + live **Connected Cable Peers** list with `Pair (6-Digit PIN)` button for untrusted peers.

3. **Transfer Queue Tab:** `Send Files` and `Send Folder` buttons, active/recent transfer list with progress bars, live speed (`MB/s` or `GB/s`), truncated BLAKE3 hash, error display, and `Cancel`.

4. **Browse Remote PC Tab:** Drive-like explorer showing current remote path, `Up`, `Refresh`, `Upload Files`, `Upload Folder`, `Create Folder`, and table rows with `Open` (dirs) and `Pull` (files & recursive folders).

5. **Cable Diagnostics Tab:** Headline, actionable recommendations (e.g., MTU mismatch, charging-only cable hint, macOS Local Network privacy reminder), interface table with `IP / Mask`, `MTU`, binding status, and `Auto-Tune` button.

6. **Settings Tab:** Device Name, Shared Folder, Download Folder, Target USB4 MTU, and `elevated_mode` toggle.

7. **Pairing Modal:** Displays peer name, IP, deterministic 6-digit SAS PIN, short SHA-256 preview, `Reject`, and `Confirm & Trust` (pins full 64-char `fingerprint_sha256`).

### 10.2 Complete Tauri IPC Contract (16 Commands + 3 Events)

**Commands (`invoke`):** `get_diagnostics`, `get_peers`, `get_config`, `save_config`, `apply_privilege_optimizations`, `request_pairing_info`, `trust_peer`, `remove_trusted_peer`, `browse_remote_dir`, `create_remote_dir`, `send_files`, `send_folder`, `pull_remote_file`, `pull_remote_folder`, `get_transfers`, `cancel_transfer`.

**Push Events (`listen`):** `peers-updated`, `transfers-updated`, `diagnostics-updated`.

## 11. OS Packaging, Permissions & Distribution Requirements

| OS | Runtime / Packaging Requirement | Signing Cost (Dec 2026) | 
| ----- | ----- | ----- | 
| **Windows 11** | MSVC Build Tools + WebView2. Firewall rules via `setup-windows-firewall.ps1` (or NSIS/WiX installer for commercial). | **\$0** (Microsoft Store MSIX) or **\~\$99/yr** Certum OV / **\$299/yr+** EV (orgs only). | 
| **macOS 15+ (Sequoia/Tahoe)** | `Info.plist` must include `NSLocalNetworkUsageDescription` (already bundled) or LAN access fails silently. | **\$99/yr** Apple Developer Program (Developer ID + Notarization). | 
| **Linux** | `libwebkit2gtk-4.1-dev`, `libssl-dev`, `libxdo-dev`, `librsvg2-dev`, `thunderbolt-net` module; open `54321/tcp` & `54322/udp` if `ufw` enabled. | **\$0** (AppImage / Flatpak / `.deb`). | 

**Pre-build icon step:** Run `npx tauri icon path/to/1024x1024.png` before `npx tauri build` to generate `.ico`, `.icns`, and `.png` assets.

**CI workflow:** `.github/workflows/build.yml` builds all 3 OS targets on tag push (`v*`) or manual `workflow_dispatch`.

## 12. End-to-End Verification & Acceptance Test Matrix

1. **Win 11 ↔ Linux (USB4/TB4 cable):** Confirm both detect `usb4_thunderbolt`, pair with matching 6-digit PIN, transfer 1 GB+ file both ways, verify BLAKE3 match, confirm throughput exceeds 1 Gbps.

2. **Win 11 ↔ macOS (USB4/TB4 cable):** Test *before* and *after* MTU 9000 tuning; verify PC→Mac symmetry improves significantly after tuning.

3. **Direct Ethernet & USB-A/C–to–RJ45 adapters:** Test with Wi-Fi **on** and verify traffic binds strictly to `169.254.x.x` (0 bytes sent over Wi-Fi adapter).

4. **Wi-Fi isolation test:** Disconnect cable, leave both PCs on the same Wi-Fi router; confirm WireLink shows **0 peers** and rejects direct TCP connections from Wi-Fi subnet.

5. **Charging-only USB-C cable test:** Plug in a charging-only cable; verify Diagnostics shows `no_cable_detected` with clear USB4 vs. RJ45 guidance.

6. **Interrupt & resume test:** Unplug cable mid-transfer on a 2 GB file; confirm `.wirelink.part` remains, reconnect cable, retry transfer, and confirm `resumed_from_byte > 0` and final BLAKE3 passes.

7. **Recursive & empty folder test:** Send and pull a folder tree containing nested and empty subdirectories; verify structure is preserved.

8. **Security tests:** Attempt `../../etc/passwd` in `BrowseDir`/`Mkdir`/`PushFileInit` (must reject); attempt filenames containing `:`, `?`, `*`, `CON.txt` (must sanitize); attempt connection from untrusted/mismatched cert (must fail TLS pinning).

## 13. Prioritized Roadmap for Future Improvements

1. **Server-side trusted peer enforcement (High Priority):** Currently the client enforces pinning via `PinnedCertVerifier`, and the server checks the cable-only IP gate. Adding mutual TLS (mTLS) so the server verifies the *client's* pinned certificate before allowing `BrowseDir`, `Mkdir`, `PushFileInit`, or `PullFile` closes the remaining inbound trust gap.

2. **Manual IP peer entry UI (High Priority):** Add a quick "Connect by IP" input for edge cases where multicast and broadcast are both blocked by enterprise endpoint security.

3. **Default-gateway detection on `CableInterface`:** Populate `has_default_gateway` via OS routing tables so WireLink skips an office-router Ethernet port automatically when a direct USB-RJ45 peer cable is also connected.

4. **Incremental block-level BLAKE3 Merkle hashes:** Replace whole-file pre-hash before sending with per-chunk or Merkle-tree hashes so 50–200 GB transfers start streaming immediately with zero initial hashing pause.

5. **True native drag-and-drop & multi-file concurrency:** Wire Tauri's native file-drop event into the Transfer Queue and support parallel streams on high-bandwidth TB4/TB5 links.

6. **IPv6 link-local (`fe80::`) support:** Speeds up cable readiness from \~5–15 seconds (IPv4 APIPA wait) down to `< 1 second`.

7. **Linux `USB4STREAM` optional fast path:** On Linux Kernel 7.2+ hosts, add a non-IP raw ring transport over `/dev/tbstreamX` for ultra-low-latency Linux-to-Linux transfers.

8. **Commercial polish:** Flip `elevated_mode: false`, add Tauri v2 signed auto-updater plugin, system tray icon, and OS installer firewall rules.


## 14. Current Build State & Validation Checklist (`wirelink-final.zip`)

### 14.1 What Is Complete & Statically Verified
* **Source archive:** `wirelink-final.zip` (41 files, complete Tauri v2 + Rust + React 18/TypeScript scaffold).
* **Validated automatically:**
  * Valid JSON in `package.json`, `tsconfig.json`, `src-tauri/tauri.conf.json`, and `src-tauri/capabilities/default.json`.
  * Valid XML in `src-tauri/Info.plist` (includes `NSLocalNetworkUsageDescription` and `_wirelink._tcp`).
  * **16/16 IPC command parity** verified between `src/api.ts` and `src-tauri/src/lib.rs` (`tauri::generate_handler!`).
  * Balanced braces across all `.rs`, `.ts`, and `.tsx` source files.
* **Implemented core features:** Cable interface classifier & cross-OS MTU reader, inbound cable-only subnet gate, multi-interface UDP multicast (`239.255.77.76:54322`) + APIPA broadcast (`169.254.255.255:54322`) discovery, `rustls` 0.23 (`ring`) TLS 1.3 transport, 6-digit SAS PIN pairing + full 64-char SHA-256 TOFU pinning, `path_guard` traversal/symlink/Windows reserved-name sanitization, free-disk-space check (`sysinfo::Disks`), async `spawn_blocking` BLAKE3 hashing, `.wirelink.part` resume (`part_path_for`), recursive folder send/pull (preserving empty dirs), dual `elevated_mode` abstraction, Win/Linux/macOS helper scripts, and GitHub Actions CI workflow (`.github/workflows/build.yml`).

### 14.2 What Has NOT Been Executed / Verified Yet
* **Rust compilation (`cargo check` / `cargo build`):** Not run (`rustc`/`cargo` were unavailable in the generation sandbox).
* **Frontend build (`npm install`, `tsc --noEmit`, `npm run build`):** Not executed yet.
* **Real hardware / OS runtime tests:** Not yet tested on physical Windows 11, Linux, or macOS machines, USB4/Thunderbolt cables, or USB-to-RJ45 adapters.
* **App bundle icons:** Not generated yet (`src-tauri/icons/` contains only `README.md`; `npx tauri icon` must run before `npx tauri build`).
* **Server-side mutual TLS (mTLS):** Currently client-side pinning and server-side cable-IP gating are implemented; server-side client-cert verification is still on the roadmap (Section 13).

### 14.3 Items to Validate First on the Current Build
1. **Compile & Dependency Check (All OSes):**
   * Run `npm install && npx tsc --noEmit && npm run build`.
   * Run `cargo check` inside `src-tauri/` and verify exact crate API compatibility for `rustls 0.23`, `rcgen 0.13`, `sysinfo 0.33`, `if-addrs 0.13`, `socket2 0.5`, and `tauri-plugin-dialog 2`.
   * Check `protocol/server.rs` and `protocol/client.rs` for any minor unused-import or Windows/macOS `cfg` warnings.
2. **Icons & Packaging Check:**
   * Run `npx tauri icon <1024x1024.png>` and verify `tauri.conf.json` icon paths exist before `npx tauri build`.
   * Verify `.github/workflows/build.yml` produces `.msi`/`.exe`, `.dmg`, and `.AppImage`/`.deb` cleanly.
3. **Runtime Interface & Cable-Only Validation:**
   * **Win 11 ↔ Linux & Win 11 ↔ macOS (USB-C):** Confirm your specific Type-C cable enumerates `USB4NET` / `Thunderbolt Bridge` / `thunderbolt0` (and NOT a charging-only fallback).
   * **Interface naming edge cases:** Verify Windows adapter names (`Ethernet 2`, `USB4(TM) P2P Network Adapter`) and macOS `bridge0` vs. `en*` classify into the right `CableKind` without accidentally matching a Wi-Fi or VM adapter.
   * **MTU reader parsing:** Confirm `netsh interface ipv4 show subinterfaces` (Windows) and `ifconfig <iface>` (macOS) parse the actual numeric MTU accurately on your OS locale/version.
   * **Strict cable-only enforcement:** Leave Wi-Fi **on**, unplug the cable, and confirm `get_peers` stays empty and direct TCP attempts from a Wi-Fi IP are rejected by `is_ip_on_cable_interface()`.
4. **Privilege & OS Prompt Validation:**
   * **Windows 11:** Test both elevated (`setup-windows-firewall.ps1` / Run as Admin) and unelevated launches; verify Windows Firewall allows TCP `54321` & UDP `54322` on **Public** and **Private** profiles.
   * **Linux:** Test `setup-linux-thunderbolt.sh`, `modprobe thunderbolt-net`, and sysfs `authorized=1` behavior.
   * **macOS 15+:** Confirm the **Local Network** permission dialog triggers properly and `bridge0` appears once connected.
5. **Protocol, Resume & Security Validation:**
   * Verify both PCs display the **exact same 6-digit SAS PIN** and successfully persist the **full 64-char SHA-256 fingerprint** in `config.json`.
   * Pull the cable mid-transfer on a large file (≥ 1 GB), reconnect, re-send/re-pull, and verify `resumed_from_byte > 0` and final BLAKE3 match.
   * Verify `path_guard` rejects `../`, absolute paths, symlink escapes, and sanitizes Windows reserved names (`CON`, `NUL`, `:`, `?`, `*`).
   * Verify `check_free_space` rejects transfers larger than remaining disk space cleanly.