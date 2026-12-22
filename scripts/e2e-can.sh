#!/usr/bin/env bash
# CN-043..CN-045: live CAN capture end to end on two virtual CAN interfaces.
# Needs Linux with the vcan module, sudo for `ip link`, python3 (standard
# library only) and `cargo build --release -p radeau-headless -p radeau-mcp`.
# scripts/can/e2e_vcan.py does the checks; this creates the interfaces and
# removes them again.
set -euo pipefail
cd "$(dirname "$0")/.."

if ! sudo modprobe vcan 2>/dev/null; then
  # GitHub's runner kernel keeps vcan in the extra modules package.
  sudo apt-get update
  sudo apt-get install -y "linux-modules-extra-$(uname -r)"
  sudo modprobe vcan
fi

cleanup() {
  for i in vcan0 vcan1; do sudo ip link del "$i" 2>/dev/null || true; done
}
cleanup
trap cleanup EXIT
for i in vcan0 vcan1; do
  sudo ip link add "$i" type vcan
  sudo ip link set "$i" mtu 72 up
done

python3 -I scripts/can/e2e_vcan.py --bin "${CARGO_TARGET_DIR:-target}/release" "$@"
