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

## Planned, not now
- Command-line version (`wirelink send ... --to <PC>`)
- Code signing (Windows SmartScreen, macOS notarization)

## Not selected
- Translations, link/browser mode, QR codes
  (link and QR modes need a network, which this app deliberately does not use)

## Status
Built and committed locally: everything under "Selected".
- Updater: code and signing key are in place; it only works once releases are downloadable
  without a login (a private repo is not) and the signing secrets are added to the repo.
- Not verified on real hardware: notifications (toasts), the tray icon, start with Windows,
  drag and drop from Explorer, and the accept prompt between two real PCs.
