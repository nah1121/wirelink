#!/usr/bin/env bash
set -euo pipefail

# Optional one-time setup for a USB4/Thunderbolt cable on Linux. This script changes system
# settings, so run the script (never WireLink itself) with sudo:
#   sudo ./setup-linux-thunderbolt.sh [interface] [mtu]
#
# It does not approve Thunderbolt devices. A direct computer-to-computer link does not need
# that, and approving a device gives it access to this computer. Use your desktop's
# Thunderbolt settings (or boltctl) to approve a single device you know.

IFACE="${1:-thunderbolt0}"
MTU="${2:-9000}"

if ! [[ "$IFACE" =~ ^[A-Za-z0-9][A-Za-z0-9._-]{0,14}$ ]]; then
  echo "[WireLink] Invalid interface name." >&2
  exit 1
fi
if ! [[ "$MTU" =~ ^[0-9]{4,5}$ ]]; then
  echo "[WireLink] Invalid MTU." >&2
  exit 1
fi

echo "[WireLink] Loading the thunderbolt-net driver"
modprobe thunderbolt-net || true

if ip link show "$IFACE" >/dev/null 2>&1; then
  echo "[WireLink] Setting MTU=$MTU on $IFACE"
  ip link set dev "$IFACE" mtu "$MTU"
else
  echo "[WireLink] $IFACE is not present yet. Plug in the cable and run this again."
fi

if command -v ufw >/dev/null 2>&1; then
  echo "[WireLink] Allowing WireLink on $IFACE only (ufw)"
  ufw allow in on "$IFACE" to any port 54321 proto tcp || true
  ufw allow in on "$IFACE" to any port 54322 proto udp || true
fi
