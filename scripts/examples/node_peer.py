#!/usr/bin/env python3
"""A tiny external node on RadEAU's node plane (TCP 5562, SRS_automation AU-033..035).

It says hello, subscribes, then sends one small UDP frame every --interval
seconds and prints what it receives from the session: frames of the channel
(port 0) and of other nodes (port = their serial). RadEAU never sends a node
its own frames back.

    python3 scripts/examples/node_peer.py --id ecu-a
    python3 scripts/examples/node_peer.py --id ecu-b --interval 0.5 --count 20

Start a capture on the simulator link or the virtual bus first, or every
frame is refused with an error (injection needs a running session). Frames
go only to the virtual bus or the simulator, never onto a real network.

Wire: one JSON line each way (hello -> welcome | rejected), then records
{u32 length, u64 time ns, u16 port, u8 direction, body} in both directions,
as on the simulator monitor link. Port 0xFFFE / direction 0xFE is a control
record with a JSON body (subscribe, bye; state, error); port 0xFFFF /
direction 0xFF is a gap record (frames dropped for this node).
"""

import argparse
import json
import os
import signal
import socket
import struct
import sys
import threading
import time
import zlib

CONTROL = (0xFFFE, 0xFE)
GAP = (0xFFFF, 0xFF)


def record(port, direction, body, t_ns=0):
    return struct.pack(">IQHB", 11 + len(body), t_ns, port, direction) + body


def control(message):
    return record(*CONTROL, json.dumps(message).encode())


def ip_checksum(header):
    total = sum(struct.unpack(">10H", header))
    total = (total & 0xFFFF) + (total >> 16)
    total = (total & 0xFFFF) + (total >> 16)
    return ~total & 0xFFFF


def udp_frame(node_id, n):
    """Ethernet / IPv4 / UDP 40000 -> 40000, broadcast, payload names the node."""
    h = zlib.crc32(node_id.encode()) & 0xFF
    src_mac = bytes([0x02, 0x00, 0x00, 0x00, 0x01, h])
    src_ip = bytes([10, 42, 0, 100 + h % 100])
    dst_ip = bytes([10, 42, 0, 255])
    payload = f"hello from {node_id} #{n}".encode()
    udp = struct.pack(">HHHH", 40000, 40000, 8 + len(payload), 0) + payload
    ip = struct.pack(">BBHHHBBH4s4s", 0x45, 0, 20 + len(udp), n & 0xFFFF, 0, 64, 17, 0, src_ip, dst_ip)
    ip = ip[:10] + struct.pack(">H", ip_checksum(ip)) + ip[12:]
    return b"\xff" * 6 + src_mac + b"\x08\x00" + ip + udp


def read_records(sock, stats, stop, own):
    buf = b""
    while not stop.is_set():
        try:
            data = sock.recv(65536)
        except socket.timeout:
            continue
        except OSError:
            break
        if not data:
            break
        buf += data
        while len(buf) >= 4:
            (length,) = struct.unpack(">I", buf[:4])
            if len(buf) < 4 + length:
                break
            body, buf = buf[4 : 4 + length], buf[4 + length :]
            _t, port, direction = struct.unpack(">QHB", body[:11])
            payload = body[11:]
            if (port, direction) == CONTROL:
                message = json.loads(payload)
                print(f"control: {message}", flush=True)
                if message.get("state") in ("CLOSED", "REJECTED"):
                    stop.set()
            elif (port, direction) == GAP:
                (dropped,) = struct.unpack(">I", payload[:4])
                stats["dropped"] += dropped
            else:
                stats["frames"] += 1
                if own in payload:
                    stats["echo"] += 1  # never expected: the core does not echo
                if port != 0:
                    stats["from_nodes"] += 1
                    text = payload[42:].decode(errors="replace") if len(payload) > 42 else ""
                    if stats["from_nodes"] <= 3 or stats["from_nodes"] % 10 == 0:
                        print(f"from node #{port}: {text!r}", flush=True)
    stop.set()


def _interrupt(*_):
    raise KeyboardInterrupt


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--id", required=True, help="node id: 1-32 letters, digits, - _ .")
    ap.add_argument("--name", help="display name (default: the id)")
    ap.add_argument("--host", default=os.environ.get("RADEAU_HOST", "127.0.0.1"))
    ap.add_argument("--port", type=int, default=int(os.environ.get("RADEAU_NODE_PORT", "5562")))
    ap.add_argument("--interval", type=float, default=1.0, help="seconds between frames")
    ap.add_argument("--count", type=int, default=0, help="frames to send, 0 = until Ctrl-C")
    ap.add_argument("--token", default=os.environ.get("RADEAU_AUTOMATION_TOKEN"))
    args = ap.parse_args()

    sock = socket.create_connection((args.host, args.port), timeout=5)
    hello = {"type": "hello", "version": 1, "node": args.id, "name": args.name or args.id}
    if args.token:
        hello["token"] = args.token
    sock.sendall((json.dumps(hello) + "\n").encode())
    line = b""
    while not line.endswith(b"\n"):
        chunk = sock.recv(1)
        if not chunk:
            sys.exit("node plane closed the connection")
        line += chunk
    reply = json.loads(line)
    if reply.get("type") != "welcome":
        sys.exit(f"rejected: {reply.get('reason')}")
    print(f"welcome: serial {reply['serial']}, session {reply['session']}", flush=True)

    sock.settimeout(0.5)
    stats = {"frames": 0, "from_nodes": 0, "dropped": 0, "echo": 0}
    stop = threading.Event()
    own = f"hello from {args.id} #".encode()
    reader = threading.Thread(target=read_records, args=(sock, stats, stop, own), daemon=True)
    reader.start()
    sock.sendall(control({"type": "subscribe"}))

    # SIGTERM ends the node like Ctrl-C: bye, then the summary.
    signal.signal(signal.SIGTERM, _interrupt)
    sent = 0
    try:
        while not stop.is_set() and (args.count == 0 or sent < args.count):
            sock.sendall(record(0, 0, udp_frame(args.id, sent)))
            sent += 1
            stop.wait(args.interval)
    except KeyboardInterrupt:
        pass
    finally:
        if not stop.is_set():
            try:
                sock.sendall(control({"type": "bye"}))
            except OSError:
                pass
            stop.wait(1.0)
        stop.set()
        sock.close()
    print(
        f"sent {sent}, received {stats['frames']} ({stats['from_nodes']} from other nodes), "
        f"dropped {stats['dropped']}, own frames echoed {stats['echo']}",
        flush=True,
    )


if __name__ == "__main__":
    main()
