# Privacy

## In short

WireLink has no accounts, no analytics and no advertising. Your files go directly from one of your computers to the other, over the cable or your local network. We never receive them. The app makes one kind of internet request: it checks GitHub for updates.

## Your files

Files, folders and text that you send travel between the two computers over the cable or your local network, encrypted with TLS 1.3. They do not pass through our servers, and we cannot see them, their names or how much you transfer.

## Data kept on your computer

WireLink stores this on your own computer:

- your settings, including the device name and the folders you chose
- a randomly created device ID and a security certificate with its private key
- the list of paired computers
- the queue of unfinished transfers
- the transfer history: file names, sizes, times, the name of the other computer, the result and where the file was saved. Texts that you send or receive are stored here in full. You can turn the history off in Settings

None of this is sent to us. Removing the app may leave these files behind. You can delete the `wirelink` folder in your user configuration folder (`%APPDATA%` on Windows, `~/Library/Application Support` on macOS, `~/.config` on Linux).

## What the other computer can see

While WireLink is open, it announces itself on the connection so that the other computer can find it. The announcement contains the device name, device ID, operating system, port number, the fingerprint of the security certificate and the protocol version. In Wired mode it goes out only on connections that WireLink recognises as a direct cable.

In Wireless mode it also goes to the local network you are connected to, so anyone on that network can read it. If you turn off "Let new computers find this one", the device name is left out and new pairings are refused. The device ID and fingerprint are still sent, because your paired computers recognise it by them.

A paired computer can also see the contents of the folder you share.

## Update check

Shortly after it starts, and every 6 hours while it is running, the app asks GitHub whether a new version exists. It also does this when you press "Check for updates" in Settings. If you choose to install an update, the app downloads it from GitHub.

As with any internet request, GitHub receives your IP address and technical details such as the time and the type of client. WireLink does not add your name, files, device ID or history. GitHub, Inc. handles this data under the [GitHub Privacy Statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement). We use the check to offer security fixes and new versions.

If the computer has no internet connection, the automatic check fails without a message and file transfers keep working.

## Installation

On Windows, WireLink uses Microsoft Edge WebView2, which is already part of Windows 11. If it is missing, the installer may download it from Microsoft.

## Reporting a problem

Issues on GitHub are public. Read a support report before you attach it, because it contains computer names and cable addresses.

## Changes

Changes to this text are visible in the history of this file.
