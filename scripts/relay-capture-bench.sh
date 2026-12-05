#!/usr/bin/env bash
# Reduced remote capture bench (CP-032), Linux, run as root.
#
#   source ns ──veth (10 Gbit/s class)──▶ relay ns ──veth shaped to 100 Mbit/s──▶ pc ns
#   capture_bench send                    radeau-relay                           capture_bench follow
#
# The relay captures the source traffic on its interface and forwards it to
# the "PC" over a token-bucket-shaped 100 Mbit/s link. Runs twice by default:
# without rules (the link cannot carry it: expect losses) and with rules that
# drop the camera stream and cut point-cloud frames to their headers (expect 0).
#
# Usage: scripts/relay-capture-bench.sh [mbit/s=400] [seconds=20] [link=100mbit]
# Build first: cargo build --release -p radeau-relay --examples --bins
set -euo pipefail
RATE=${1:-400}
SECS=${2:-20}
LINK=${3:-100mbit}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=$ROOT/target/release
cleanup() {
  pkill -f "radeau-relay --listen 10.99.2.1" 2>/dev/null || true
  for ns in rb-src rb-relay rb-pc; do ip netns del $ns 2>/dev/null || true; done
}
trap cleanup EXIT
cleanup
for ns in rb-src rb-relay rb-pc; do ip netns add $ns; ip -n $ns link set lo up; done
ip link add s0 netns rb-src type veth peer name r0 netns rb-relay
ip link add r1 netns rb-relay type veth peer name p1 netns rb-pc
ip -n rb-src addr add 10.99.1.1/24 dev s0 && ip -n rb-src link set s0 up
ip -n rb-relay addr add 10.99.1.2/24 dev r0 && ip -n rb-relay link set r0 up
ip -n rb-relay addr add 10.99.2.1/24 dev r1 && ip -n rb-relay link set r1 up
ip -n rb-pc addr add 10.99.2.2/24 dev p1 && ip -n rb-pc link set p1 up
# The PC link: 100 Mbit/s both ways, 64 KiB bursts.
ip netns exec rb-relay tc qdisc add dev r1 root tbf rate "$LINK" burst 64kb latency 50ms
ip netns exec rb-pc tc qdisc add dev p1 root tbf rate "$LINK" burst 64kb latency 50ms
# Nobody listens on the relay host's ports: stop the ICMP unreachable replies.
ip netns exec rb-relay iptables -A OUTPUT -p icmp --icmp-type port-unreachable -j DROP 2>/dev/null || true

ip netns exec rb-relay "$BIN/radeau-relay" --listen 10.99.2.1:47800 --allow-remote-clients \
  >/tmp/rb-relay.log 2>&1 &
sleep 0.5

run() {
  local label=$1; shift
  echo "== $label"
  ip netns exec rb-pc "$BIN/examples/capture_bench" follow 10.99.2.1:47800 r0 "$((SECS + 3))" "$@" \
    >/tmp/rb-follow.json &
  local follower=$!
  sleep 1
  ip netns exec rb-src "$BIN/examples/capture_bench" send 10.99.1.2 "$RATE" "$SECS"
  wait $follower
  cat /tmp/rb-follow.json
}

run "no rules (everything forwarded whole)"
sleep 1
run "drop the camera, cut point clouds to headers" \
  "drop udp dport 50000" "headers udp dport 30501"
