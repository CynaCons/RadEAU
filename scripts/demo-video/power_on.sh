#!/usr/bin/env bash
# The diagnostic entity comes up: three vehicle announcements (ISO 13400,
# 500 ms apart), then doip-ecu-sim answers. Usage: power_on.sh BIN_DIR
here=$(cd "$(dirname "$0")" && pwd)
ip netns exec vehicle python3 - <<'P'
import socket, struct, time
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("10.42.0.1", 13400))
body = b"RADEAUDEM00000001" + struct.pack("!H", 0x1001) + bytes.fromhex("02AABBCCDD01 02AABBCCDD00") + b"\0\0"
for i in range(3):
    s.sendto(struct.pack("!BBHI", 3, 0xFC, 4, len(body)) + body, ("10.42.0.255", 13400))
    if i < 2:
        time.sleep(0.5)
P
exec ip netns exec vehicle "$1/doip-ecu-sim" --config "$here/doip-ecu.json" >/tmp/demo-doip.log 2>&1
