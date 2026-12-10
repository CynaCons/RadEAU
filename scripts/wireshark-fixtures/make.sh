#!/usr/bin/env bash
# CP-041: remakes fixtures/pcap/wireshark/ with Wireshark's own tools
# (dumpcap, tshark, editcap, mergecap; Wireshark 4.2.2 on Ubuntu 24.04 when
# first made, 2026-12-10). Needs root, iproute2, /dev/net/tun and tshark.
# The traffic is the first 1.5 s of fixtures/pcap/sensor-fusion-5s.pcap
# (ecu-netsim output) sent onto a veth pair, so every file holds the same
# frames as the Ethernet original eth-veth.pcapng.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
fix="$root/fixtures/pcap/sensor-fusion-5s.pcap"
out="$root/fixtures/pcap/wireshark"
work=$(mktemp -d)
mkdir -p "$out"
ip link add vws0 type veth peer name vws1
ip link add vws2 type veth peer name vws3
for i in vws0 vws1 vws2 vws3; do ip link set "$i" up; done
trap 'ip link del vws0 2>/dev/null; ip link del vws2 2>/dev/null; rm -rf "$work"' EXIT
sleep 1
cap() { dumpcap -q "$@" 2>/dev/null & echo $!; }
# 1. Ethernet on vws0, and the same traffic on "any" as SLL2 and SLL v1.
p1=$(cap -i vws0 -w "$work/eth.pcapng")
p2=$(cap -i any -y LINUX_SLL2 -w "$work/any2.pcapng")
p3=$(cap -i any -y LINUX_SLL -P -w "$work/any1.pcap")
sleep 2; python3 "$here/send-frames.py" "$fix" vws1 - 1.5; sleep 1
kill -INT "$p1" "$p2" "$p3"; wait
# 2. The same frames tagged VLAN 10.
p1=$(cap -i vws0 -w "$work/vlan.pcapng")
sleep 2; python3 "$here/send-frames.py" "$fix" vws1 10 1.5; sleep 1
kill -INT "$p1"; wait
# 3. Two interfaces in one pcapng.
p1=$(cap -i vws0 -i vws2 -w "$work/two.pcapng")
sleep 2; python3 "$here/send-frames.py" "$fix" vws1 - 1.0 &
python3 "$here/send-frames.py" "$fix" vws3 - 1.0; sleep 1
kill -INT "$p1"; wait
# 4. Raw IP: the IPv4 packets written into a tun device (a VPN adapter).
python3 "$here/tun-inject.py" "$fix" vwtun0 1.5 3 &
sleep 1.5
p1=$(cap -i vwtun0 -w "$work/rawip.pcapng")
wait "$p1" || true
vws0=$(cat /sys/class/net/vws0/ifindex)
cp "$work/eth.pcapng" "$out/eth-veth.pcapng"
# "any" also sees the sending side and other interfaces: keep vws0's frames.
tshark -r "$work/any2.pcapng" -Y "sll.ifindex == $vws0" -w "$out/any-sll2.pcapng"
tshark -r "$work/any1.pcap" -Y "sll.pkttype != 4 && sll.pkttype != 0" -F pcap -w "$out/any-sll.pcap"
cp "$work/vlan.pcapng" "$out/vlan10.pcapng"
cp "$work/two.pcapng" "$out/two-interfaces.pcapng"
cp "$work/rawip.pcapng" "$out/tun-rawip.pcapng"
editcap -F nsecpcap "$out/eth-veth.pcapng" "$out/eth-veth-ns.pcap"
mergecap -w "$out/merged-eth-sll2.pcapng" "$out/eth-veth.pcapng" "$out/any-sll2.pcapng"
# Wireshark 4.2's command-line tools cannot write gzip; the GUI's
# "Compress with gzip" writes the same format as gzip(1).
gzip -9 -c "$out/any-sll2.pcapng" > "$out/any-sll2.pcapng.gz"
chmod 644 "$out"/*
