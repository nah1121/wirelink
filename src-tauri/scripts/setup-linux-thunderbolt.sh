#!/usr/bin/env bash
set -euo pipefail

# Run with sudo on Linux to enable USB4/Thunderbolt peer-to-peer networking
# and match MTU 9000 for symmetric high-speed transfers.

IFACE="${1:-thunderbolt0}"
MTU="${2:-9000}"

echo "[WireLink] Loading thunderbolt-net kernel module..."
modprobe thunderbolt-net || true

echo "[WireLink] Checking Thunderbolt device authorization..."
if [ -d /sys/bus/thunderbolt/devices ]; then
  for dev in /sys/bus/thunderbolt/devices/*; do
    if [ -f "$dev/authorized" ] && [ "$(cat "$dev/authorized")" = "0" ]; then
      echo "[WireLink] Authorizing $dev"
      echo 1 > "$dev/authorized" || true
    fi
  done
fi

if ip link show "$IFACE" >/dev/null 2>&1; then
  echo "[WireLink] Setting MTU=$MTU on $IFACE"
  ip link set dev "$IFACE" mtu "$MTU"
  ip addr show "$IFACE"
else
  echo "[WireLink] Interface $IFACE not present yet. Plug in a rated USB4/TB4 cable and re-run."
fi

if command -v ufw >/dev/null 2>&1; then
  echo "[WireLink] Opening ufw ports 54321/tcp and 54322/udp"
  ufw allow 54321/tcp || true
  ufw allow 54322/udp || true
fi
