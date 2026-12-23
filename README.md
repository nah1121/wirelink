# WireLink

WireLink copies files between two computers over a cable. Plug the computers together, pair them once, and send files or whole folders in either direction. It does not need Wi-Fi, a router, an account or a cloud service.

It runs on Windows 11, macOS and Linux, in any combination.

## What you need

Two computers with WireLink installed, and one of these connections:

| Connection | What to check |
| --- | --- |
| Ethernet cable | Any normal network cable, plugged directly from one computer to the other. A crossover cable is not needed. |
| USB-to-Ethernet adapter | Works with USB-A or USB-C adapters, on one or both computers. A good choice for laptops without a network port. |
| USB4 or Thunderbolt cable | Both computers need a USB4 or Thunderbolt port that supports computer-to-computer networking, and the cable must be rated for USB4 or Thunderbolt. |

**An ordinary USB-C cable is often not enough.** A charging cable, or a USB-C port without USB4 or Thunderbolt, cannot connect two computers this way. No software can change that. WireLink shows whether it can see a usable connection, but it cannot tell you why a cable is not working. If you are not sure about your ports, use Ethernet.

## What it does

- **Pairing in one step.** Start pairing on one computer. Both screens show a 6-digit code. If the codes match, confirm, and the computers remember each other.
- **Send files and folders.** Drag them in or pick them. A folder is shown as one transfer with overall progress and time left.
- **Continue after a dropped cable.** Plug the cable back in and the transfer goes on from where it stopped.
- **Keep your queue.** Unfinished transfers are still there after you restart the app.
- **Keep file dates.** Copied files keep their modified date.
- **Check every file.** WireLink compares a checksum of each file after copying it.
- **Browse the other computer.** Look through the folder that the other computer shares, and copy files from it or into it.
- **Move to a new PC.** Pick personal folders such as Documents and Pictures and copy them to the new computer. This copies files. It does not move installed programs, Windows settings or passwords.
- **Send text.** Pass a link or a note to the other computer.
- **History and devices.** See what was transferred, and remove a paired computer at any time.

## Getting started

1. Install WireLink on both computers.
2. Connect them with a suitable cable.
3. Open WireLink on both. Each should show the other within a few seconds.
4. Start pairing on one computer, compare the 6-digit code on both screens, and confirm.
5. Drop files or a folder onto the window.

| System | Installer |
| --- | --- |
| Windows 11 | `.exe` (recommended) or `.msi` |
| macOS, Apple Silicon | `.dmg` ending in `aarch64` |
| macOS, Intel | `.dmg` ending in `x64` |
| Linux | `.AppImage`, `.deb` or `.rpm` |

The Windows `.exe` installer asks for permission once, to install the app and allow it through Windows Firewall. The `.msi` does not add the firewall rules. macOS asks whether WireLink may use the local network. Choose Allow, or the computers cannot find each other.

You use WireLink from your normal user account.

## Security and privacy

- Transfers are encrypted with TLS 1.3, and only computers you have paired can exchange files.
- Compare the code on both screens when you pair. That comparison is what confirms you are connected to the right computer.
- A paired computer can open the folder you chose to share. Share a folder made for this purpose, not your whole home folder.
- There are no accounts, analytics or advertising. Files go directly from one computer to the other. See [Privacy](docs/PRIVACY.md).
- The app contacts the internet only to ask GitHub for new versions: shortly after it starts, every 6 hours, and when you check in Settings. Transfers work without an internet connection.

WireLink has not had an independent security audit.

## If the computers do not find each other

1. Check that WireLink is open on both computers.
2. Unplug the cable, wait a few seconds and plug it in again. A direct Ethernet connection can take up to a minute to get an address.
3. Try another cable or port. With USB-C, check that both ports support USB4 or Thunderbolt.
4. Check that a firewall or VPN on either computer is not blocking WireLink. It uses TCP port 54321 and UDP port 54322.
5. Open the Computers page. "Cables on this computer" lists the connections WireLink found and why it used or skipped each one.

## Known limits

- Speed depends on the ports, the cable, both disks and the size of the files. Many small files take longer than one large file of the same total size.
- One computer connects directly to another. WireLink is not a sync service and does not work over the internet.

## Licence

WireLink is free for noncommercial use under the [PolyForm Noncommercial License 1.0.0](LICENSE.md). You may use it, read and change the code, and share it, for example at home, for study or hobby projects, and in schools, charities, public research and government.

**Commercial use needs a separate licence.** To ask for one, [open an issue](https://github.com/nah1121/wirelink/issues) before you use it.

Because commercial use is limited, WireLink is source-available and not "open source" in the strict sense.

The licences of the open source components in WireLink are listed in `THIRD_PARTY_NOTICES.txt`, which is created for each build.

## For developers

WireLink uses Tauri 2, Rust, React and TypeScript.

You need Node.js 22 or newer, the stable Rust toolchain and the [Tauri system requirements](https://v2.tauri.app/start/prerequisites/).

```bash
npm ci
npx tauri dev                          # run the app
npx tsc --noEmit                       # type check
cd src-tauri && cargo test --lib       # unit tests
```

```bash
npx tauri build                                            # build installers for this system
node tools/third_party_notices.mjs public/THIRD_PARTY_NOTICES.txt # run before a build to include the licence list
```

To release, set the same version in `package.json`, `src-tauri/Cargo.toml` and `src-tauri/tauri.conf.json`, commit, and push a tag such as `v1.2.3`. The release stays a draft until every platform is built and checked. See [docs/SIGNING.md](docs/SIGNING.md) for signing and [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the design.
