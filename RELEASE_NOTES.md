Install this version on both computers. Computers that are already paired stay paired.

Fixed
- Macs and Linux computers now connect over a cable by themselves. Before, they turned the other computer away unless you typed in an address.
- Macs can reach the other computer again. Browsing, resuming and sending from a Mac could fail with "No route to host".
- Windows no longer says "Goes to a router" when a cable leads to another computer and the network port has a router saved in its settings.
- Connections stay on the cable when Wi-Fi or a VPN uses the same addresses.
- A finished download no longer shows as "Partial" on the computer that shared the files.

Better
- If a network port in Windows has a fixed address and no other computer shows up, WireLink offers to set it to automatic.
- Security updates for components of the Linux version (RUSTSEC-2026-0724, 0740 and 0741).

Good to know
- On a Mac, choose Allow when macOS asks about devices on your local network. If the other computer still cannot be reached, turn WireLink off and on in System Settings > Privacy & Security > Local Network and restart the Mac.
- USB4 and Thunderbolt cables between Windows and a Mac did not connect in our test. Use a network cable or Wi-Fi there.
- WireLink is free for noncommercial use only. For commercial use, open an issue on GitHub first.
- The installers are not signed with a paid certificate, so Windows and macOS may show a warning.

Downloads
- Windows: .exe (recommended) or .msi
- macOS: .dmg (aarch64 for Apple Silicon, x64 for Intel)
- Linux: .AppImage, .deb or .rpm
