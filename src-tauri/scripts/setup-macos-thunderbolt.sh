#!/usr/bin/env bash
set -euo pipefail

# Optional: larger packets on the Thunderbolt Bridge, for faster transfers when the other
# computer uses the same value. This script changes a system setting, so run the script
# (never WireLink itself) with sudo:
#   sudo ./setup-macos-thunderbolt.sh [interface] [mtu]

IFACE="${1:-bridge0}"
MTU="${2:-9000}"

if ! [[ "$IFACE" =~ ^[a-z][a-z0-9]{1,14}$ && "$MTU" =~ ^[0-9]{4,5}$ ]]; then
  echo "[WireLink] Invalid interface name or MTU." >&2
  exit 1
fi

if ifconfig "$IFACE" >/dev/null 2>&1; then
  echo "[WireLink] Setting MTU=$MTU on $IFACE"
  ifconfig "$IFACE" mtu "$MTU"
else
  echo "[WireLink] $IFACE was not found. Check that Thunderbolt Bridge is turned on in System Settings > Network."
fi
