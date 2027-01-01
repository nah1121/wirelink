# WireLink roadmap

Chosen from a comparison with LocalSend's feature set (checked 2026-12-20).

## Selected (all built; see notes under Status)

**Sending**
- Send folders (structure preserved)
- Send text / clipboard
- Drag and drop onto the window or a peer card
- Multi-file queue (many files, retry)

**Windows integration**
- Tray icon and notifications for incoming files
- Start with Windows: a setting, **default off**

**Taken from Blip (2026-12-23)**
- Right-click "Send with WireLink", sending from the tray
- Send to a computer that is not connected yet
- Pause instead of fail on a full disk or unplugged drive
- "This is my own computer" when pairing
- Several connections for big files

**Receiving**
- Accept / decline prompt
- Auto-accept toggle for trusted PCs
- Duplicate handling (rename / replace / skip)
- Transfer history (with an option to turn it off)

**Polish**
- Dark mode and themes
- Auto-updater
- Real app icon (replace the placeholder)

**Android (version 0.4)**
- Send and receive over Wi-Fi or a USB cable with tethering
- Browse in both directions
- Share button, receiving in the background

## Planned, not now
- Command-line version (`wirelink send ... --to <PC>`)
- Code signing (Windows SmartScreen, macOS notarization)
- Update notice in the Android app

## Not selected
- Translations, link/browser mode, QR codes

## Status
Everything under "Selected" is built and released.

Not tried on real devices yet:
- Linux between two real computers
- USB4 and Thunderbolt, apart from Windows with a Mac, which did not connect
- An Android device on a USB cable with a Mac or a Linux computer
- Android devices from other makers than Samsung
