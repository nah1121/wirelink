# How WireLink works

This describes version 0.4. The original plan in [wirelink_engineering_spec.md](wirelink_engineering_spec.md) is kept for its background on hardware; where the two differ, this file and the code are right.

## Parts

| Part | Where | What it does |
| --- | --- | --- |
| Engine | `src-tauri/src/transfer/engine.rs` | Owns the transfer list, sends, downloads, pauses and resumes. It has no user interface, so two engines can be tested against each other. |
| Transfer list | `transfer/store.rs` | One send or download is one *batch* and one card, whatever the number of files. Unfinished batches are saved to disk. |
| Data path | `transfer/pipeline.rs`, `files.rs` | Reads, hashes, encrypts and writes at the same time. Handles partial files, name clashes, dates and free space. |
| Protocol | `protocol/` | Message format, server, client and pairing. |
| Security | `security/` | TLS setup, certificate pinning and checks on every path that comes from the other computer. |
| Network | `network/` | Finds direct-cable adapters, announces this computer, finds the other one and explains problems. |
| Desktop | `desktop.rs`, `awake.rs`, `commands.rs`, `lib.rs` | Tray, notifications, taskbar progress, keeping the computer awake, and the commands the window calls. |
| Android | `phone.rs`, `mobile.rs`, `gen/android/` | The bridge to a small Kotlin part: permissions, file picker, Share button, notifications and the service that keeps the app running. Everything else is the same code as on computers. |
| Interface | `src/` | React. `api.ts` lists every command; `state.tsx` holds what all pages share. |

To see the interface with made-up data in a normal browser, run `npm run dev` and open `http://localhost:1420/?s=busy`. Other scenes: `new`, `offline`, `empty`, `ask`, `text`, `pair`. Add `&phone` for the Android version. This data is not part of released builds.

## Wired and wireless

`network/interface.rs` decides which adapters are used. Announcements go out only on those, and the server refuses connections that arrive any other way.

- **Wired:** direct cables only. Wi-Fi, virtual and VPN adapters, and adapters that lead to a router, are not used. On Windows, a router typed into the settings of an adapter counts only while it answers, because it stays in the settings when the cable moves to another computer.
  A phone or tablet with USB tethering counts as a direct cable, although it gives out the addresses like a router. Mobile routers on USB look alike but have a hardware address from a maker, so they count as a shared network.
- **Wireless:** also Wi-Fi, the hotspot of this computer and adapters that lead to a router. The other computer must be on the same subnet. VPN and other virtual adapters are never used.

When a computer is heard in several ways, a direct cable wins over a router cable, and that over Wi-Fi. The engine looks up the address again for every file, so a running batch follows.

Many routers drop announcements to everybody. So on a shared network WireLink also sends them straight to the computers it knows, answers those who ask, and asks up to 253 neighbouring addresses when it arrives and every 30 seconds while nobody is there. People can also type in an address.

- TCP 54321: transfers and pairing
- UDP 54322: announcements, by multicast (`239.255.77.76` and `ff02::77:76`) and link-local broadcast

## Pairing and trust

1. Each computer creates its own certificate on first start.
2. The computer that starts pairing first commits to a random number, then both exchange random numbers.
3. Both screens show a 6-digit code made from the two numbers and both certificates. Because of the commitment, somebody in between gets one guess per attempt.
4. Only when both people confirm does each computer remember the other's certificate.

All connections use TLS 1.3 with certificates on both ends. After pairing, a different certificate is refused, and the server checks trust again for every request, so removing a computer takes effect at once.

## Transfers

- Every message is a 4-byte length followed by JSON. File data follows as raw bytes.
- Data goes to `<name>.wirelink.part` first. It gets its final name only after both computers agree on the BLAKE3 checksum of the whole file.
- Files of up to 2 MB are checked in memory and then written once, under their final name, because renaming is slow on some systems. Files being written are noted in `saving.jsonl`. If the app is killed halfway, the next start removes the ones that were cut off.
- A transfer continues from the partial file after a pause, a pulled cable or a restart.
- Files of 16 MB and more use up to three extra connections (`transfer/lanes.rs`), because encrypting one connection keeps one processor core busy. Blocks of 1 MB are dealt out in turn and put back in order before they are hashed and written, so a partial file never has gaps. The other side offers a one-time token, and only the computer that the file belongs to can join with it.
- While data should be moving but nothing arrives for 2.5 seconds, WireLink tests the address in use. Two failed tests count as a lost connection, so a slow connection is not mistaken for a dead one.
- After a lost connection, the setting `auto_resume` of the receiving device decides whether the transfer goes on by itself. The sending device reports the number of interruptions in `BatchInfo.interruptions`. Versions before 0.4 do not send it, and their transfers always go on.
- A full disk or a missing drive is not the fault of a file, so it pauses the batch on both computers and gives the reason.
- A send to a paired computer that is not connected waits. Batches that were not paused when the app closed go on when it starts again.
- Files chosen in the right-click menu, the tray or the Dock go through a small folder (`outbox.rs`), because Windows starts one copy of the app for each selected file.
- Connections are reused, and up to four files are sent at once. This matters most for folders with many small files.
- Pause, resume and cancel work from both computers.

## Compatibility

`PROTO_VERSION` is 1. Versions before 0.3 count as 0. Computers that are already paired keep working together across these versions; new pairings need 0.3 on both, because the old pairing code could be attacked. Android needs 0.4 on the Android device only. New message fields must stay optional so that older versions can still read them.

## Data on disk

Everything is in the `wirelink` folder of the user's configuration folder: `config.json` with a backup copy, the certificate and its private key, unfinished transfers and `history.json`. On Android it is in the private storage of the app.

For development, set `WIRELINK_DEV_DIR` to use another folder. This works in debug builds only.

## Administrator rights

WireLink runs as a normal user. The Windows installer adds the firewall rules. The only change the app itself can make is setting a cable adapter back to automatic addressing, which Windows asks the user to approve.
