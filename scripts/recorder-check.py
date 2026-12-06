#!/usr/bin/env python3
"""CP-033: record a capture source in the running app, replay the recording at
max speed and at 1x, and compare the replayed trace row for row with the live
one. The max-speed replay is recorded again and compared block for block with
the first file (timestamps, direction, lengths, bytes).

Needs a running RadEAU (debug or release) with automation on 127.0.0.1:5555.

  scripts/recorder-check.py sim [--addr 127.0.0.1:5560]
  scripts/recorder-check.py virtual                       # rest-bus example
  sudo scripts/recorder-check.py live --iface vrec0 --send vrec1
  sudo scripts/recorder-check.py remote --relay 127.0.0.1:47800 --iface vrec0 --send vrec1 \\
      --rule "keep 64 udp greater 1000"

`--send` replays fixtures/pcap/sensor-fusion-5s.pcap (plus one 1,442-byte UDP
frame every 200 frames, to exercise cut frames) onto that interface, e.g. the
peer of a veth pair:  ip link add vrec0 type veth peer name vrec1;
ip link set vrec0 up; ip link set vrec1 up.

Recordings are read from the paths the app reports; relative paths (older
builds) are resolved against --app-cwd.
"""
import argparse
import json
import os
import socket
import struct
import threading
import time

FIELDS = ("tNs", "dir", "len", "protocol", "name", "type", "key", "src", "dst")
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FIXTURE = os.path.join(ROOT, "fixtures", "pcap", "sensor-fusion-5s.pcap")


class Rpc:
    def __init__(self, port):
        self.sock = socket.create_connection(("127.0.0.1", port))
        self.file = self.sock.makefile("rb")
        self.next_id = 0

    def __call__(self, method, params=None):
        self.next_id += 1
        req = {"jsonrpc": "2.0", "id": self.next_id, "method": method}
        if params is not None:
            req["params"] = params
        self.sock.sendall((json.dumps(req) + "\n").encode())
        reply = json.loads(self.file.readline())
        if "error" in reply:
            raise RuntimeError(f"{method}: {reply['error']['message']}")
        return reply["result"]


def trace_rows(rpc):
    out, after = [], None
    while True:
        q = {"limit": 500}
        if after is not None:
            q["afterIdx"] = after
        page = rpc("trace_query", q)
        out += page["rows"]
        if not page["rows"] or page.get("nextIdx") is None:
            return out
        after = page["rows"][-1]["idx"]


def wait_stopped(rpc, timeout=20):
    end = time.time() + timeout
    while time.time() < end and rpc("capture_status").get("running"):
        time.sleep(0.2)


def stop_capture(rpc):
    try:
        rpc("capture_stop")
    except RuntimeError:
        pass  # a replay that reached its end has closed its session already
    wait_stopped(rpc)


def read_pcapng(path):
    """(ts_ns, dir flag, captured, on the wire, bytes) for every EPB."""
    data = open(path, "rb").read()
    off, out = 0, []
    while off + 12 <= len(data):
        btype, blen = struct.unpack_from("<II", data, off)
        if btype == 6:
            _, hi, lo, cap, orig = struct.unpack_from("<IIIII", data, off + 8)
            body = data[off + 28: off + 28 + cap]
            flags, o = None, off + 28 + ((cap + 3) & ~3)
            while o + 4 <= off + blen - 4:
                code, ln = struct.unpack_from("<HH", data, o)
                if code == 0:
                    break
                if code == 2:
                    flags = struct.unpack_from("<I", data, o + 4)[0] & 3
                o += 4 + ((ln + 3) & ~3)
            out.append(((hi << 32) | lo, flags, cap, orig, body))
        off += blen
    return out


def send_fixture(iface, seconds):
    d = open(FIXTURE, "rb").read()
    ns = struct.unpack_from("<I", d)[0] == 0xA1B23C4D
    off, frames = 24, []
    while off + 16 <= len(d):
        s, f, cap, _ = struct.unpack_from("<IIII", d, off)
        frames.append((s + f / (1e9 if ns else 1e6), d[off + 16: off + 16 + cap]))
        off += 16 + cap
    payload = bytes(range(256)) * 5 + bytes(120)
    udp = struct.pack(">HHHH", 40000, 30509, 8 + len(payload), 0) + payload
    ip = struct.pack(">BBHHHBBH4s4s", 0x45, 0, 20 + len(udp), 1, 0, 64, 17, 0,
                     bytes([10, 10, 0, 21]), bytes([10, 10, 0, 1]))
    big = bytes.fromhex("0252420000010252420000210800") + ip + udp
    sock = socket.socket(socket.AF_PACKET, socket.SOCK_RAW)
    sock.bind((iface, 0))
    t0, base, sent = time.time(), frames[0][0], 0
    while time.time() - t0 < seconds:
        for ts, frame in frames:
            delay = (ts - base) - (time.time() - t0)
            if delay > 0:
                time.sleep(delay)
            if time.time() - t0 >= seconds:
                break
            sock.send(frame)
            sent += 1
            if sent % 200 == 0:
                sock.send(big)
                sent += 1
        else:
            base -= frames[-1][0] - frames[0][0] + 0.01
    return sent


def resolve(path, app_cwd):
    return path if os.path.isabs(path) else os.path.join(app_cwd, path)


def newest_recording(rpc, before):
    files = [f for f in rpc("recording_list") if f["path"] not in before]
    files.sort(key=lambda f: f.get("startedMs") or 0)
    if not files:
        raise RuntimeError("no new recording file")
    return files[-1]["path"]


def record(rpc, args):
    rpc("recording_start")
    if args.source == "virtual":
        rpc("restbus_load", {"example": True})
        rpc("restbus_start", {"target": {"kind": "virtual"}})
        time.sleep(args.seconds)
        rpc("restbus_stop")
        time.sleep(0.3)
    else:
        rpc("capture_start", {"source": source_spec(args)})
        if args.send:
            time.sleep(1.5)
            print(f"sent {send_fixture(args.send, args.seconds)} frames on {args.send}")
            time.sleep(1.0)
        else:
            time.sleep(args.seconds)
    stats = rpc("capture_status").get("stats") or {}
    stop_capture(rpc)
    rows = trace_rows(rpc)
    rpc("recording_stop")
    return rows, stats


def source_spec(args):
    if args.source == "sim":
        return {"kind": "sim", "addr": args.addr}
    if args.source == "live":
        return {"kind": "live", "interfaceId": args.iface, "filter": args.filter}
    return {"kind": "remote", "address": args.relay, "interface": args.iface,
            "rules": args.rule}


def replay(rpc, path, speed):
    rpc("replay_open", {"path": path})
    # CP-033: the speed is accepted before the first play.
    rpc("replay_set_speed", {"speed": speed})
    t0 = time.time()
    rpc("replay_play")
    while True:
        pos = rpc("replay_status")["position"]
        if pos and pos["state"] == "ended":
            break
        if time.time() - t0 > 300:
            raise RuntimeError("replay never ended")
        time.sleep(0.05)
    took = time.time() - t0
    time.sleep(0.5)
    rows = trace_rows(rpc)
    stop_capture(rpc)
    return rows, took


def first_difference(a, b):
    if len(a) != len(b):
        return f"{len(a)} rows vs {len(b)}"
    for i, (x, y) in enumerate(zip(a, b)):
        for f in FIELDS:
            if x.get(f) != y.get(f):
                return f"row {i} {f}: {x.get(f)!r} vs {y.get(f)!r}"
    return None


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("source", choices=["sim", "live", "remote", "virtual"])
    ap.add_argument("--seconds", type=float, default=5)
    ap.add_argument("--port", type=int, default=5555)
    ap.add_argument("--addr", default="127.0.0.1:5560", help="sim monitor address")
    ap.add_argument("--iface", help="live: local interface; remote: relay host interface")
    ap.add_argument("--filter", default=None, help="live BPF (default: the app's)")
    ap.add_argument("--relay", default="127.0.0.1:47800")
    ap.add_argument("--rule", action="append", default=[], help="remote reduction rule")
    ap.add_argument("--send", help="interface to send the fixture on")
    ap.add_argument("--app-cwd", default=ROOT)
    args = ap.parse_args()
    rpc = Rpc(args.port)

    before = {f["path"] for f in rpc("recording_list")}
    live, stats = record(rpc, args)
    path = resolve(newest_recording(rpc, before), args.app_cwd)
    epbs = read_pcapng(path)
    cut = [i for i, e in enumerate(epbs) if e[2] < e[3]]
    result = {
        "source": args.source, "file": path, "liveRows": len(live), "epbs": len(epbs),
        "recordingDropped": stats.get("recordingDropped"), "cutFrames": len(cut), "ok": True,
    }

    for speed in (None, 1):
        label = "max" if speed is None else f"{speed}x"
        before = {f["path"] for f in rpc("recording_list")}
        if speed is None:
            rpc("recording_start")
        got, took = replay(rpc, path, speed)
        entry = {"rows": len(got), "seconds": round(took, 2)}
        diff = first_difference(live, got)
        entry["equal"] = diff is None
        if diff:
            entry["firstDifference"] = diff
        if speed is None:
            rpc("recording_stop")
            again = read_pcapng(resolve(newest_recording(rpc, before), args.app_cwd))
            key = lambda e: (e[0], e[1], e[2], e[3], e[4])  # noqa: E731
            entry["reRecordedIdentical"] = list(map(key, epbs)) == list(map(key, again))
            kept = 0
            for i in cut:
                d = rpc("trace_frame", {"idx": got[i]["idx"]})
                kept += (d.get("wireLen"), d.get("origLen")) == (epbs[i][2], epbs[i][3])
            entry["cutKept"] = f"{kept}/{len(cut)}"
            protocols = {}
            for r in got:
                protocols[r["protocol"]] = protocols.get(r["protocol"], 0) + 1
            result["protocols"] = protocols
            result["ok"] &= entry["reRecordedIdentical"] and kept == len(cut)
        result["ok"] &= entry["equal"] and len(epbs) == len(live)
        result[f"replay {label}"] = entry
    print(json.dumps(result, indent=1))
    raise SystemExit(0 if result["ok"] else 1)


if __name__ == "__main__":
    main()
