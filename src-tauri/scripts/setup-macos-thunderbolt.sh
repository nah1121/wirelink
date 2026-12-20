#!/usr/bin/env bash
set -euo pipefail

# Run with sudo on macOS to tune Thunderbolt Bridge MTU to 9000
# for symmetric Mac <-> Windows USB4/Thunderbolt transfers.

IFACE="${1:-bridge0}"
MTU="${2:-9000}"

echo "[WireLink] Checking interface $IFACE..."
if ifconfig "$IFACE" >/dev/null 2>&1; then
  echo "[WireLink] Setting MTU=$MTU on $IFACE"
  ifconfig "$IFACE" mtu "$MTU"
  ifconfig "$IFACE" | grep -E "mtu|inet "
else
  echo "[WireLink] Interface $IFACE not found. Verify Thunderbolt Bridge is enabled in System Settings > Network."
fi
