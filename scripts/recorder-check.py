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

CP-042 (second pass, 2026-12-10) adds three modes:

  sudo scripts/recorder-check.py doip [--entity 127.0.0.1:13400] [--iface lo]
      # doip-ecu-sim running; RadEAU's tester and a raw second tester (0x0E81)
      # talk to ECU 0x1001 while a live capture records; the recording replays
      # equal to the recorded part of the live trace, and the DoIP console of
      # the ring equals the console of the file read whole
  scripts/recorder-check.py rotated --seconds 50
      # settings.json "recording": {"rotateMib": 1} before the app starts; the
      # simulator recording rotates, every part replays alone and the parts in
      # order equal the live trace; CP-043 (v0.1.60): the set opened from its
      # middle part replays as one equal to the live trace (times included),
      # lists every frame in the Trace file mode (No. 1 to the last) and gives
      # the samples of its parts read alone
  scripts/recorder-check.py reopen --file DOIP.pcapng --signals-file SIM.pcapng
      # after a restart: the Trace file list, the DoIP console and a signal read
      # from files without playing them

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


def replay(rpc, path, speed, set_=None, info=None):
    params = {"path": path} if set_ is None else {"path": path, "set": set_}
    opened = rpc("replay_open", params)
    if info is not None:
        info.update(opened)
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


def row_key(r, fields=FIELDS):
    return tuple(r.get(k) for k in fields)


def console_brief(h):
    return [(r.get("tester"), r.get("target"), r.get("service") or r.get("sid"),
             r.get("outcome"), r.get("pendings"))
            for r in h["rows"] if r.get("kind", "request") == "request"]


def second_tester(entity, tester=0x0E81, target=0x1001):
    """CP-042: another tester on its own TCP connection, raw DoIP, so the
    console has to find requests RadEAU did not send."""
    host, port = entity.rsplit(":", 1)
    s = socket.create_connection((host, int(port)), timeout=3)

    def send(pt, body):
        s.sendall(struct.pack(">BBHI", 2, 0xFD, pt, len(body)) + body)

    def recv():
        h = b""
        while len(h) < 8:
            h += s.recv(8 - len(h))
        n = struct.unpack(">I", h[4:])[0]
        b = b""
        while len(b) < n:
            b += s.recv(n - len(b))
        return struct.unpack(">H", h[2:4])[0], b

    send(0x0005, struct.pack(">HB", tester, 0) + b"\0\0\0\0")
    recv()
    for req in (b"\x22\xF1\x90", b"\x10\x03", b"\x31\x01\xFF\x00"):
        send(0x8001, struct.pack(">HH", tester, target) + req)
        try:
            while True:
                pt, b = recv()
                if pt == 0x8001 and not (b[4] == 0x7F and len(b) > 6 and b[6] == 0x78):
                    break
        except socket.timeout:
            pass
    s.close()


def check_doip(rpc, args):
    before = {f["path"] for f in rpc("recording_list")}
    rpc("recording_start")
    rpc("capture_start", {"source": {"kind": "live", "interfaceId": args.iface or "lo"}})
    time.sleep(1)
    rpc("doip_connect", {"entity": args.entity, "testerAddress": 0x0E80,
                         "targets": [{"address": 0x1001}]})
    tester = []
    for hexs in ("22 F1 90", "10 03", "3E 00", "22 12 34", "11 01"):
        r = rpc("uds_request", {"hex": hexs, "wait": True})
        tester.append([hexs, r.get("outcome")])
        time.sleep(0.3)
    time.sleep(3)
    second_tester(args.entity)
    time.sleep(1)
    rpc("doip_disconnect", {})
    time.sleep(1)
    rpc("recording_stop")
    stop_capture(rpc)
    ring = rpc("doip_trace_history", {"limit": 500})
    path = resolve(newest_recording(rpc, before), args.app_cwd)
    live = trace_rows(rpc)
    from_file = rpc("doip_trace_history",
                    {"from": {"kind": "file", "path": path}, "limit": 500, "wait": True})
    got, _ = replay(rpc, path, None)
    epbs = read_pcapng(path)
    # Rows after recording_stop (the check's own JSON-RPC on lo) are not in the file.
    equal = [row_key(r) for r in live[:len(got)]] == [row_key(r) for r in got]
    result = {
        "source": "doip", "file": path, "tester": tester, "liveRows": len(live),
        "epbs": len(epbs), "replayRows": len(got), "recordedPartEqual": equal,
        "doipRows": sum(1 for r in got if r.get("protocol") == "DoIP"),
        "consoleRequests": len(console_brief(from_file)),
        "consoleTesters": sorted({r[0] for r in console_brief(from_file)}),
        "consoleRingEqualsFile": console_brief(ring) == console_brief(from_file),
        "counters": from_file.get("counters"),
    }
    result["ok"] = (equal and len(epbs) == len(got) and result["consoleRingEqualsFile"]
                    and len(result["consoleTesters"]) == 2)
    return result


VEHICLE_SPEED = [{"service": 0x1104, "event": 0x8001, "signal": "VehicleSpeed"}]


def signal_count(rpc):
    """Every VehicleSpeed sample of the opened recording, read whole."""
    q, n = {"keys": VEHICLE_SPEED}, 0
    for _ in range(10_000):
        s = rpc("signal_samples", q)
        n += len(s["t"])
        if not s.get("more"):
            return n
        q = {"keys": VEHICLE_SPEED, "after": s.get("next"), "generation": s.get("generation")}
    raise RuntimeError("signal_samples never ended")


def check_rotated(rpc, args):
    status = rpc("recording_status")
    before = {f["path"] for f in rpc("recording_list")}
    rpc("recording_start")
    rpc("capture_start", {"source": {"kind": "sim", "addr": args.addr}})
    time.sleep(args.seconds)
    rpc("recording_stop")
    stop_capture(rpc)
    live = trace_rows(rpc)
    files = sorted((resolve(f["path"], args.app_cwd) for f in rpc("recording_list")
                    if f["path"] not in before), key=lambda p: (len(p), p))
    parts, rows, samples = [], [], 0
    for p in files:
        # CP-042: each part alone (set: false since CP-043 opens the set).
        got, _ = replay(rpc, p, None, set_=False)
        n = signal_count(rpc)
        samples += n
        parts.append({"file": os.path.basename(p), "epbs": len(read_pcapng(p)),
                      "replayRows": len(got), "bytes": os.path.getsize(p), "samples": n})
        rows += got
    # Each part replays on its own time axis: compare everything but the time.
    fields = tuple(f for f in FIELDS if f != "tNs")
    in_order = [row_key(r, fields) for r in rows] == [row_key(r, fields) for r in live[:len(rows)]]
    epbs = sum(p["epbs"] for p in parts)
    # CP-043: the set opened from its middle part plays, lists and plots as one.
    middle = files[len(files) // 2]
    info = {}
    whole, took = replay(rpc, middle, None, info=info)
    diff = first_difference(live[:len(whole)], whole)
    src = {"kind": "file", "path": middle}
    first = rpc("trace_query", {"from": src, "limit": 1})
    last = rpc("trace_query", {"from": src, "limit": 1, "afterIdx": epbs - 1})
    set_info = info.get("set") or {}
    one = {
        "openedFrom": os.path.basename(middle),
        "frames": info.get("frames"),
        "setParts": [(os.path.basename(p["path"]), p["firstFrame"], p["frames"])
                     for p in set_info.get("parts", [])],
        "gaps": set_info.get("gaps"),
        "replayRows": len(whole), "replaySeconds": round(took, 2),
        "replayEqualsLive": diff is None,
        "traceFileTotal": first.get("total"),
        "traceFileFirstNo": first["rows"][0]["idx"] if first["rows"] else None,
        "traceFileLastNo": last["rows"][0]["idx"] if last["rows"] else None,
        "signalSamples": signal_count(rpc),
    }
    if diff:
        one["firstDifference"] = diff
    result = {"source": "rotated", "rotateMib": status.get("rotateMib"), "liveRows": len(live),
              "parts": parts, "partsInOrderEqualLive": in_order,
              "liveRowsAfterStop": len(live) - len(rows), "asOne": one}
    result["ok"] = (len(parts) > 1 and in_order
                    and all(p["epbs"] == p["replayRows"] for p in parts)
                    and one["frames"] == epbs and len(one["setParts"]) == len(parts)
                    and not one["gaps"] and one["replayEqualsLive"]
                    and one["replayRows"] == epbs and one["traceFileTotal"] == epbs
                    and one["traceFileFirstNo"] == 1 and one["traceFileLastNo"] == epbs
                    and one["signalSamples"] == samples and samples > 0)
    return result


def check_reopen(rpc, args):
    path = resolve(args.file, args.app_cwd)
    info = rpc("replay_open", {"path": path})
    q = rpc("trace_query", {"from": {"kind": "file", "path": path}, "limit": 500})
    doip = rpc("trace_query", {"from": {"kind": "file", "path": path},
                               "protocols": ["DoIP"], "limit": 500})
    console = rpc("doip_trace_history",
                  {"from": {"kind": "file", "path": path}, "limit": 500, "wait": True})
    result = {"source": "reopen", "file": path, "frames": info.get("frames"),
              "traceFileRows": q.get("total"), "firstNo": q["rows"][0].get("idx") if q["rows"] else None,
              "traceFileDoip": doip.get("total"), "consoleRequests": len(console_brief(console)),
              "playing": rpc("replay_status").get("state")}
    if args.signals_file:
        sp = resolve(args.signals_file, args.app_cwd)
        rpc("replay_open", {"path": sp})
        s = rpc("signal_samples", {"keys": [{"service": 0x1104, "event": 0x8001,
                                             "signal": "VehicleSpeed"}]})
        result["signal"] = {"file": s.get("file"), "samples": len(s["t"]), "unknown": s.get("unknown")}
    result["ok"] = bool(result["frames"]) and result["traceFileRows"] == result["frames"] and (
        not args.signals_file or result["signal"]["samples"] > 0)
    return result


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("source", choices=["sim", "live", "remote", "virtual", "doip", "rotated", "reopen"])
    ap.add_argument("--seconds", type=float, default=5)
    ap.add_argument("--port", type=int, default=5555)
    ap.add_argument("--addr", default="127.0.0.1:5560", help="sim monitor address")
    ap.add_argument("--iface", help="live: local interface; remote: relay host interface")
    ap.add_argument("--filter", default=None, help="live BPF (default: the app's)")
    ap.add_argument("--relay", default="127.0.0.1:47800")
    ap.add_argument("--rule", action="append", default=[], help="remote reduction rule")
    ap.add_argument("--send", help="interface to send the fixture on")
    ap.add_argument("--app-cwd", default=ROOT)
    ap.add_argument("--entity", default="127.0.0.1:13400", help="doip: doip-ecu-sim address")
    ap.add_argument("--file", help="reopen: a recording with DoIP traffic")
    ap.add_argument("--signals-file", help="reopen: a simulator recording (VehicleSpeed)")
    args = ap.parse_args()
    if args.source == "reopen" and not args.file:
        ap.error("reopen needs --file RECORDING (a recording with DoIP traffic); "
                 "--signals-file SIM.pcapng (a simulator recording) is optional")
    rpc = Rpc(args.port)
    extra = {"doip": check_doip, "rotated": check_rotated, "reopen": check_reopen}
    if args.source in extra:
        result = extra[args.source](rpc, args)
        print(json.dumps(result, indent=1))
        raise SystemExit(0 if result["ok"] else 1)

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
