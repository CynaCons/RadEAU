#!/usr/bin/env bash
# The bench of the demo videos: a network namespace holding the simulated
# vehicle, joined to this host by a veth pair. RadEAU captures and sends on
# "eth1". Needs root. Usage: setup.sh BIN_DIR [main|doip]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
bin=$1 mode=${2:-main}
pkill -f "[d]emo_ecu.py" || true
pkill -x ecu-netsim || true
pkill -x doip-ecu-sim || true
ip netns del vehicle 2>/dev/null || true
ip link del eth1 2>/dev/null || true
ip netns add vehicle
ip link add eth1 type veth peer name veh0 netns vehicle
for i in eth1; do sysctl -qw net.ipv6.conf.$i.disable_ipv6=1 || true; done
ip netns exec vehicle sysctl -qw net.ipv6.conf.veh0.disable_ipv6=1 || true
ip addr add 10.42.0.100/24 dev eth1
ip link set eth1 up
ip netns exec vehicle ip link set lo up
ip netns exec vehicle ip addr add 10.42.0.1/24 brd 10.42.0.255 dev veh0
ip netns exec vehicle ip link set veh0 up
ip netns exec vehicle "$bin/ecu-netsim" --monitor-port 5560 >/tmp/demo-netsim.log 2>&1 &
sleep 0.7
extra=()
[ "$mode" = doip ] && extra=(--no-doip)
ip netns exec vehicle python3 "$here/demo_ecu.py" veh0 127.0.0.1:5560 "${extra[@]}" >/tmp/demo-ecu.log 2>&1 &
sleep 0.5
tail -n 2 /tmp/demo-netsim.log
tail -n 2 /tmp/demo-ecu.log
