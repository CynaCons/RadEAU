#!/usr/bin/env python3
"""CN-043..CN-045: live capture on virtual CAN through radeau-headless and MCP.

Frames are sent with Python's own SocketCAN sockets, so the sender shares no
code with RadEAU, and the recording is read back by the small pcapng reader
below. Run through scripts/e2e-can.sh, which creates vcan0 and vcan1.

Prints one JSON line per check and exits 1 on the first failure.
"""

import argparse
import json
import os
import platform
import socket
import struct
import subprocess
import sys
import tempfile
import time

CHANNELS = ["vcan0", "vcan1"]
EXTENDED, REMOTE, ERROR = 0x8000_0000, 0x4000_0000, 0x2000_0000
FD_BRS, FD_FDF = 0x01, 0x04


def check(name, ok, **facts):
    print(json.dumps({"check": name, "ok": bool(ok), **facts}), flush=True)
    if not ok:
        sys.exit(1)


def wait_for(what, seconds=10.0):
    end = time.monotonic() + seconds
    while True:
        value = what()
        if value or time.monotonic() > end:
            return value
        time.sleep(0.1)


class Rpc:
    """Newline-delimited JSON-RPC 2.0 to the automation port."""

    def __init__(self, port):
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=30)
        self.lines = self.sock.makefile("r", encoding="utf-8")
        self.next = 0

    def call(self, method, params=None):
        self.next += 1
        request = {"jsonrpc": "2.0", "id": self.next, "method": method}
        if params is not None:
            request["params"] = params
        self.sock.sendall((json.dumps(request) + "\n").encode())
        while True:
            reply = json.loads(self.lines.readline())
            if reply.get("id") == self.next:
                if "error" in reply:
                    raise RuntimeError(f"{method}: {reply['error']['message']}")
                return reply["result"]


class Mcp:
    """radeau-mcp over stdio, as an agent drives it."""

    def __init__(self, binary, port):
        self.child = subprocess.Popen(
            [binary],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            env={**os.environ, "RADEAU_AUTOMATION_PORT": str(port)},
            text=True,
        )
        self.next = 0
        self.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                    "clientInfo": {"name": "e2e", "version": "1"}})

    def request(self, method, params):
        self.next += 1
        message = {"jsonrpc": "2.0", "id": self.next, "method": method, "params": params}
        self.child.stdin.write(json.dumps(message) + "\n")
        self.child.stdin.flush()
        while True:
            reply = json.loads(self.child.stdout.readline())
            if reply.get("id") == self.next:
                return reply["result"]

    def tool(self, name, arguments=None):
        result = self.request("tools/call", {"name": name, "arguments": arguments or {}})
        text = result["content"][0]["text"]
        if result.get("isError"):
            raise RuntimeError(f"{name}: {text}")
        return json.loads(text)


def raw_socket(interface):
    sock = socket.socket(socket.AF_CAN, socket.SOCK_RAW, socket.CAN_RAW)
    sock.setsockopt(socket.SOL_CAN_RAW, socket.CAN_RAW_FD_FRAMES, 1)
    sock.bind((interface,))
    return sock


def classic(word, data, length=None):
    return struct.pack("=IB3x8s", word, len(data) if length is None else length, data)


def fd_frame(word, data, flags):
    return struct.pack("=IBB2x64s", word, len(data), flags, data)


def record(word, data, flags=0, length=None):
    """The link type 227 bytes RadEAU must record for a frame."""
    return struct.pack(">IBB2x", word, len(data) if length is None else length, flags) + data


def read_pcapng(path):
    """(interface name, packet bytes) of every packet, in file order."""
    with open(path, "rb") as file:
        blob = file.read()
    names, at = [], 0
    while at + 12 <= len(blob):
        kind, length = struct.unpack_from("<II", blob, at)
        if length < 12 or at + length > len(blob):
            break
        if kind == 1:  # interface description: options follow 8 bytes
            name, option = None, at + 16
            while option + 4 <= at + length - 4:
                code, size = struct.unpack_from("<HH", blob, option)
                if code == 0:
                    break
                if code == 2:
                    name = blob[option + 4:option + 4 + size].rstrip(b"\0").decode()
                option += 4 + (size + 3) // 4 * 4
            names.append(name)
        elif kind == 6:  # enhanced packet
            interface, _, _, captured = struct.unpack_from("<IIII", blob, at + 8)
            yield names[interface], blob[at + 28:at + 28 + captured]
        at += length


def recorded(directory):
    frames = {name: [] for name in CHANNELS}
    for entry in sorted(os.listdir(directory)):
        if entry.endswith(".pcapng"):
            for name, packet in read_pcapng(os.path.join(directory, entry)):
                frames.setdefault(name, []).append(packet)
    return frames


def tshark_reads(directory, frames):
    """CN-006: tshark opens a recording and finds every frame, warning nothing."""
    path = next(os.path.join(directory, e) for e in sorted(os.listdir(directory)) if e.endswith(".pcapng"))
    with open(path, "rb") as recording:
        # Through a pipe: a confined tshark cannot open the workspace's files.
        run = subprocess.run(["tshark", "-r", "-", "-T", "fields", "-e", "can.id"],
                             stdin=recording, capture_output=True, text=True, timeout=60)
    rows = run.stdout.splitlines()
    warnings = [line for line in run.stderr.splitlines() if "Running as user" not in line]
    check("tshark reads the recording", run.returncode == 0 and len(rows) == frames and not warnings,
          rows=len(rows), want=frames, warnings=warnings)


def start(rpc, mcp, directory):
    rpc.call("recording_start", {"path": os.path.join(directory, "capture.pcapng")})
    mcp.tool("capture_start",
             {"source": {"kind": "can", "channels": [{"id": name} for name in CHANNELS]}})


def stats(rpc):
    return rpc.call("capture_status").get("stats") or {}


def stop(rpc):
    rpc.call("capture_stop")
    return stats(rpc)


def fidelity(rpc, mcp, senders, directory):
    """CN-043: what an independent sender puts on the bus arrives unchanged."""
    sent = [
        (classic(0x123, bytes(range(8))), record(0x123, bytes(range(8)))),
        (classic(0x18DAF110 | EXTENDED, b"\x02\x10\x03"),
         record(0x18DAF110 | EXTENDED, b"\x02\x10\x03")),
        (fd_frame(0x321, bytes(range(64)), FD_BRS), record(0x321, bytes(range(64)), FD_BRS | FD_FDF)),
        (classic(0x456 | REMOTE, b"", 4), record(0x456 | REMOTE, b"", 0, 4)),
        (classic(ERROR | 0x04, b"\0\x04\0\0\0\0\0\0"),
         record(ERROR | 0x04, b"\0\x04\0\0\0\0\0\0")),
    ]
    start(rpc, mcp, directory)
    for name in CHANNELS:
        for frame, _ in sent:
            senders[name].send(frame)
            time.sleep(0.01)
    wait_for(lambda: stats(rpc).get("received", 0) >= 2 * len(sent))
    stop(rpc)
    got = recorded(directory)
    for name in CHANNELS:
        want = [expected for _, expected in sent]
        check(f"frames on {name} arrive identical", got[name] == want,
              got=[p.hex() for p in got[name]], want=[p.hex() for p in want])
    tshark_reads(directory, len(CHANNELS) * len(sent))


def load(rpc, mcp, senders, directory, rate, seconds):
    """CN-045: two full buses for a minute, nothing lost."""
    per_channel = rate // len(CHANNELS) * seconds
    start(rpc, mcp, directory)
    begin = time.monotonic()
    done = 0
    while done < per_channel:
        due = min(per_channel, int((time.monotonic() - begin) * rate / len(CHANNELS)))
        while done < due:
            for name in CHANNELS:
                senders[name].send(classic(0x100, done.to_bytes(8, "big")))
            done += 1
        time.sleep(0.001)
    took = time.monotonic() - begin
    total = per_channel * len(CHANNELS)
    wait_for(lambda: stats(rpc).get("received", 0) >= total)
    final = stop(rpc)
    got = recorded(directory)
    facts = {
        "sent": total,
        "received": final.get("received"),
        "recorded": sum(len(frames) for frames in got.values()),
        "kernelDropped": final.get("kernelDropped"),
        "recordingDropped": final.get("recordingDropped"),
        "framesPerSecond": round(total / took),
        "runner": os.environ.get("RUNNER_NAME", platform.node()),
        "kernel": platform.release(),
    }
    in_order = all(
        len(got[name]) == per_channel
        and all(packet[8:] == n.to_bytes(8, "big") for n, packet in enumerate(got[name]))
        for name in CHANNELS
    )
    check("sustained load without loss",
          facts["received"] == total and facts["recorded"] == total
          and facts["kernelDropped"] == 0 and facts["recordingDropped"] == 0 and in_order,
          inOrder=in_order, **facts)
    check("the load was offered at the required rate", facts["framesPerSecond"] >= rate * 0.99,
          **facts)


def loss(rpc, mcp, senders, directory):
    """CN-044: one interface goes while the capture runs."""
    start(rpc, mcp, directory)
    senders["vcan0"].send(classic(0x1, b"a"))
    senders["vcan1"].send(classic(0x1, b"b"))
    wait_for(lambda: stats(rpc).get("received", 0) >= 2)
    subprocess.run(["sudo", "ip", "link", "del", "vcan1"], check=True)

    def named():
        link = mcp.tool("capture_status").get("link") or {}
        return link if "lost vcan1" in (link.get("detail") or "") else None

    link = wait_for(named)
    check("the lost channel is named", link, link=link)
    before = stats(rpc).get("received", 0)
    senders["vcan0"].send(classic(0x2, b"c"))
    wait_for(lambda: stats(rpc).get("received", 0) > before)
    check("the other channel goes on",
          mcp.tool("capture_status")["running"] and stats(rpc).get("received", 0) > before)
    stop(rpc)


def main():
    options = argparse.ArgumentParser(description=__doc__)
    options.add_argument("--bin", default="target/release", help="directory of the built binaries")
    options.add_argument("--rate", type=int, default=18_000)
    options.add_argument("--seconds", type=int, default=60)
    options = options.parse_args()

    work = tempfile.mkdtemp(prefix="radeau-can-")
    headless = subprocess.Popen(
        [os.path.join(options.bin, "radeau-headless"), "--port", "0",
         "--data-dir", os.path.join(work, "data"), "--config-dir", os.path.join(work, "config")],
        stdout=subprocess.PIPE, text=True,
    )
    try:
        ready = json.loads(headless.stdout.readline())
        rpc = Rpc(ready["port"])
        mcp = Mcp(os.path.join(options.bin, "radeau-mcp"), ready["port"])

        listed = {i["id"]: i for i in mcp.tool("capture_list_sources")["canInterfaces"]}
        check("both interfaces are listed",
              all(listed.get(n, {}).get("up") and listed[n]["virtualBus"] and listed[n]["fd"]
                  for n in CHANNELS), listed=listed)

        senders = {name: raw_socket(name) for name in CHANNELS}
        for step in (fidelity, load, loss):
            directory = os.path.join(work, step.__name__)
            os.makedirs(directory)
            extra = (options.rate, options.seconds) if step is load else ()
            step(rpc, mcp, senders, directory, *extra)
    finally:
        headless.terminate()
        headless.wait(timeout=20)


if __name__ == "__main__":
    main()
