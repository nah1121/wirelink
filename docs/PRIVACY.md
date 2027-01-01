# Privacy

## In short

WireLink has no accounts, no analytics and no advertising. Your files go directly from one of your devices to the other, over the cable or your local network. We never receive them. On computers, the app makes one kind of internet request: it checks GitHub for updates. The Android app makes none.

## Your files

Files, folders and text that you send travel between the two devices over the cable or your local network, encrypted with TLS 1.3. They do not pass through our servers, and we cannot see them, their names or how much you transfer.

## Data kept on your device

WireLink stores this on your own computer, phone or tablet:

- your settings, including the device name and the folders you chose
- a randomly created device ID and a security certificate with its private key
- the list of paired computers
- the queue of unfinished transfers
- the names of small files, only while they are being saved
- the transfer history: file names, sizes, times, the name of the other computer, the result and where the file was saved. Texts that you send or receive are stored here in full. You can turn the history off in Settings

None of this is sent to us. Removing the app may leave these files behind. You can delete the `wirelink` folder in your user configuration folder (`%APPDATA%` on Windows, `~/Library/Application Support` on macOS, `~/.config` on Linux). On Android, this data is in the private storage of the app, is left out of backups and goes away when you remove the app.

## What the other computer can see

While WireLink is open, it announces itself on the connection so that the other computer can find it. The announcement contains the device name, device ID, operating system, port number, the fingerprint of the security certificate and the protocol version. In Wired mode it goes out only on connections that WireLink recognises as a direct cable.

In Wireless mode it also goes to the local network you are connected to, so anyone on that network can read it. If you turn off "Let new computers find this one", the device name is left out and new pairings are refused. The device ID and fingerprint are still sent, because your paired computers recognise it by them.

A paired computer can also see the contents of the folder you share.

## Android permissions

- **All files access:** to send any file you pick and to save what arrives. Nothing is sent unless you send it or a paired computer opens it in the folder you share. At the first start you choose whether that is all folders or only one.
- **Notifications and running in the background:** to receive while the app is not on the screen. Press Stop in the notification to end it.
- **Network and Wi-Fi:** to find your computers and connect to them. Android calls one of these permissions internet access. WireLink uses it only for your own network or cable.

In Wireless mode, while WireLink is not on the screen, an Android device leaves its name out of the announcement and refuses new pairings.

If you pick a file that is stored in a cloud app, that app downloads it first. WireLink then sends the copy.

## Update check

The Android app does not check for updates. On computers, shortly after it starts, and every 6 hours while it is running, the app asks GitHub whether a new version exists. It also does this when you press "Check for updates" in Settings. If you choose to install an update, the app downloads it from GitHub.

As with any internet request, GitHub receives your IP address and technical details such as the time and the type of client. WireLink does not add your name, files, device ID or history. GitHub, Inc. handles this data under the [GitHub Privacy Statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement). We use the check to offer security fixes and new versions.

If the computer has no internet connection, the automatic check fails without a message and file transfers keep working.

## Installation

On Windows, WireLink uses Microsoft Edge WebView2, which is already part of Windows 11. If it is missing, the installer may download it from Microsoft.

## Reporting a problem

Issues on GitHub are public. Read a support report before you attach it, because it contains computer names and cable addresses.

## Changes

Changes to this text are visible in the history of this file.
