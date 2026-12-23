# How WireLink works

This describes version 0.3. The original plan in [wirelink_engineering_spec.md](wirelink_engineering_spec.md) is kept for its background on hardware; where the two differ, this file and the code are right.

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
| Interface | `src/` | React. `api.ts` lists every command; `state.tsx` holds what all pages share. |

To see the interface with made-up data in a normal browser, run `npm run dev` and open `http://localhost:1420/?s=busy`. Other scenes: `new`, `offline`, `empty`, `ask`, `text`, `pair`. This data is not part of released builds.

## Only over the cable

`network/interface.rs` decides which adapters are a direct cable. Wi-Fi, virtual and VPN adapters, and adapters that lead to a router, are not used. Announcements go out only on cable adapters, and the server refuses connections that arrive any other way.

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
- A transfer continues from the partial file after a pause, a pulled cable or a restart.
- Connections are reused, and up to four files are sent at once. This matters most for folders with many small files.
- Pause, resume and cancel work from both computers.

## Compatibility

`PROTO_VERSION` is 1. Versions before 0.3 count as 0. Computers that are already paired keep working together across these versions; new pairings need 0.3 on both, because the old pairing code could be attacked. New message fields must stay optional so that older versions can still read them.

## Data on disk

Everything is in the `wirelink` folder of the user's configuration folder: `config.json` with a backup copy, the certificate and its private key, unfinished transfers and `history.json`.

For development, set `WIRELINK_DEV_DIR` to use another folder. This works in debug builds only.

## Administrator rights

WireLink runs as a normal user. The Windows installer adds the firewall rules. The only change the app itself can make is setting a cable adapter back to automatic addressing, which Windows asks the user to approve.
