# WireLink

WireLink copies files straight from one device to another, over a cable or over your own network. Pair them once, then send files or whole folders in either direction. It does not need an account, a cloud service or the internet.

- **Wired** uses only a cable between the two. Nothing goes over Wi-Fi.
- **Wireless** uses your Wi-Fi or home network. If you also plug in a cable, a running folder transfer moves over to it, and back to Wi-Fi when you unplug it.

It runs on Windows 10 and 11, macOS, Linux and Android 11 or newer. An Android phone or tablet connects to a computer.

## What you need

Two computers, or a computer and an Android device, with WireLink installed on both.

**For Wireless**, both on the same Wi-Fi or router, and both set to Wireless. Without a router, turn on the mobile hotspot on one computer and connect the other one to it. Guest networks often keep computers apart.

**For Wired**, one of these connections:

| Connection | What to check |
| --- | --- |
| Ethernet cable | Any normal network cable, plugged directly from one computer to the other. A crossover cable is not needed. |
| USB-to-Ethernet adapter | Works with USB-A or USB-C adapters, on one or both computers. A good choice for laptops without a network port. |
| USB cable to an Android device | Any USB cable that carries data. Turn on USB tethering on the Android device. Tried with Windows. A Mac may not support this; use Wi-Fi there. |
| USB4 or Thunderbolt cable | Both computers need a USB4 or Thunderbolt port that supports computer-to-computer networking, and the cable must be rated for USB4 or Thunderbolt. |

**Between two computers, an ordinary USB-C cable is often not enough.** A charging cable, or a USB-C port without USB4 or Thunderbolt, cannot connect two computers this way. No software can change that. WireLink shows whether it can see a usable connection, but it cannot tell you why a cable is not working. If you are not sure about your ports, use Ethernet.

## How fast it is

The connection sets the speed, not WireLink. These figures are for one large file. "Tried" means between two real devices, here a Windows 11 laptop with a MacBook (M2 chip), a Samsung tablet or a Samsung phone.

| Mode | Connection | Speed | Tried yet? |
| --- | --- | --- | --- |
| Wired | Network cable at 100 Mb/s | About 10 MB/s | Yes |
| Wired | Network cable at 1 Gb/s | Up to about 118 MB/s | Not measured yet |
| Wired | Network cable at 2.5 Gb/s | Up to about 294 MB/s | Not yet |
| Wired | Network cable at 5 Gb/s | Up to about 590 MB/s | Not yet |
| Wired | USB4 or Thunderbolt cable | Perhaps 1,000 MB/s or more | Tried between Windows and a Mac, but the two did not connect. Not tried between other systems. |
| Wired or Wireless | USB cable to an Android device | About 30 MB/s | Yes, with Windows |
| Wireless | Android device on Wi-Fi | About 30 MB/s | Yes, with Windows |
| Wireless | 2.4 GHz Wi-Fi | About 10 MB/s | Yes |
| Wireless | 5 GHz, Mac connected to the hotspot of the Windows laptop | About 80 MB/s | Yes |
| Wireless | 5 GHz or 6 GHz through a router | Depends on the router | Not yet |

Speeds marked "up to" are calculated from the connection, not measured. Both ends need the faster port or adapter. WireLink shows the speed of each connection on the Computers page: if a network cable shows 100 Mb/s where you expect 1 Gb/s, try another cable or adapter.

WireLink was tried on Windows 11, but not on Windows 10 yet. Linux builds pass the automated tests but have not been tried between two real computers yet.

## What it does

- **Pairing in one step.** Start pairing on one computer. Both screens show a 6-digit code. If the codes match, confirm, and the computers remember each other.
- **Send files and folders.** Drag them in or pick them. A folder is shown as one transfer with overall progress and time left.
- **Send from the right-click menu.** On Windows, right-click files or folders and choose "Send with WireLink". On Windows 11 it is under "Show more options". The tray icon can send too.
- **Send from any Android app.** Press Share, for example in the gallery, and pick WireLink.
- **Receive on Android in the background.** WireLink keeps running with a notification until you press Stop there.
- **Send before the other computer is there.** Choose the files now, and they go by themselves when it is connected.
- **As fast as the cable or the disk.** Big files use several encrypted connections at once.
- **Your own computers need no questions.** Mark a computer as yours when you pair it, and its files arrive without asking.
- **Continue after a dropped cable.** Plug the cable back in and the transfer goes on from where it stopped, usually within seconds. If you would rather decide yourself, turn off "Resume by itself after an interruption" in the settings of the device that receives.
- **Continue after other trouble.** A full disk or an unplugged drive pauses the transfer. Fix it, press Resume, and nothing is copied twice.
- **Keep your queue.** Transfers you started go on by themselves after you restart the app. Paused ones stay paused.
- **Keep file dates.** Copied files keep their modified date.
- **Check every file.** WireLink compares a checksum of each file after copying it.
- **Browse the other computer.** Look through the folder that the other computer or Android device shares, and copy files from it or into it.
- **Move to a new PC.** Pick personal folders such as Documents and Pictures and copy them to the new computer. This copies files. It does not move installed programs, Windows settings or passwords.
- **Send text.** Pass a link or a note to the other computer.
- **History and devices.** See what was transferred, and remove a paired computer at any time.

## Getting started

1. Install WireLink on both.
2. Connect them with a suitable cable, or choose Wireless on both.
3. Open WireLink on both. Each should show the other within a few seconds.
4. Start pairing on one computer, compare the 6-digit code on both screens, and confirm.
5. Drop files or a folder onto the window.

| System | Installer |
| --- | --- |
| Windows 10 or 11 | `.exe` (recommended) or `.msi` |
| macOS, Apple Silicon | `.dmg` ending in `aarch64` |
| macOS, Intel | `.dmg` ending in `x64` |
| Linux | `.AppImage`, `.deb` or `.rpm` |
| Android 11 or newer | `.apk` |

All of them are on the [releases page](https://github.com/nah1121/wirelink/releases/latest).

**On Android**, open the `.apk` on the device. Android asks whether the browser or file app may install apps, and may warn that it does not know the app. At the first start, WireLink asks for access to your files, for notifications and to keep running in the background. It also asks what your paired computers may open: all folders or only one. For new versions, install the new `.apk` over the old one. Your settings stay.

The Windows `.exe` installer asks for permission once, to install the app and allow it through Windows Firewall. The `.msi` does not add the firewall rules. macOS asks whether WireLink may use the local network. Choose Allow, or the computers cannot find each other.

You use WireLink from your normal user account.

## Security and privacy

- Transfers are encrypted with TLS 1.3, and only computers you have paired can exchange files.
- On a shared network, others can see the name of your computer and ask to pair. On public Wi-Fi, turn off "Let new computers find this one" in Settings, or use Wired.
- Compare the code on both screens when you pair. That comparison is what confirms you are connected to the right computer.
- A paired computer can open the folder you chose to share. Share a folder made for this purpose, not your whole home folder. On Android, the first start suggests sharing all folders, including photos. Choose one folder there to share less.
- In Wireless mode, an Android device shows itself to new computers only while WireLink is on its screen.
- There are no accounts, analytics or advertising. Files go directly from one computer to the other. See [Privacy](docs/PRIVACY.md).
- On computers, the app contacts the internet only to ask GitHub for new versions: shortly after it starts, every 6 hours, and when you check in Settings. The Android app does not check. Transfers work without an internet connection.

WireLink has not had an independent security audit.

## If the computers do not find each other

1. Check that WireLink is open on both. On an Android device, keep it on the screen while you pair.
2. Unplug the cable, wait a few seconds and plug it in again. A direct Ethernet connection can take up to a minute to get an address.
3. If WireLink says that a network port has a fixed address, press "Set it to automatic", or do that in the network settings of the computer.
4. On a Mac, open System Settings > Privacy & Security > Local Network and check that WireLink is on. If it is on and the other computer still cannot be reached, turn it off and on and restart the Mac.
5. Try another cable or port. With USB-C, check that both ports support USB4 or Thunderbolt.
   In Wireless mode, check that both are on the same network, or enter the address of the other computer on the Computers page.
6. Check that a firewall or VPN on either computer is not blocking WireLink. It uses TCP port 54321 and UDP port 54322.
7. For a USB cable to an Android device, turn on USB tethering on that device. WireLink opens the right settings page for you.
8. Open the Computers page. "Cables on this computer" lists the connections WireLink found and why it used or skipped each one.

## Known limits

- The slowest part sets the speed. A 1 Gb/s network port or adapter carries at most about 118 MB/s, a 2.5 Gb/s one about 294 MB/s, however fast the disks are. Many small files take longer than one large file of the same total size.
- One device connects directly to another. WireLink is not a sync service and does not work over the internet.
- There is no iPhone or iPad app. The Android app is not in the Play Store, does not update itself and does not start by itself after a restart.
- On Android, a USB cable needs USB tethering. The computer may then also use the mobile data of the device.
- Wi-Fi usually reaches about half of its link speed, and half of that again when both computers are on Wi-Fi. For the best speed, connect one of them to the router by cable, or use Wired.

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

The Android app is built on GitHub by `.github/workflows/android.yml`. To build it yourself you also need JDK 17, the Android SDK and NDK, and the Rust targets `aarch64-linux-android` and `armv7-linux-androideabi`. Then run `npx tauri android build --apk --target aarch64 armv7`.

To release, set the same version in `package.json`, `src-tauri/Cargo.toml` and `src-tauri/tauri.conf.json`, describe the changes in `RELEASE_NOTES.md` (plain text, the app shows it with the update, and the release page is made from it), commit, and push a tag such as `v1.2.3`. The release stays a draft until every platform is built and checked. See [docs/SIGNING.md](docs/SIGNING.md) for signing and [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the design.
