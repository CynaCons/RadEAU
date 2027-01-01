#!/usr/bin/env python3
"""CN-051: RadEAU against the Kvaser driver's two virtual channels.

radeau-headless listens on the first virtual channel; this script sends known
frames on the second with CANlib and compares what arrives. It refuses any
channel that is not virtual, so nothing reaches a real bus.

    cargo build -p radeau-headless
    python scripts/can/kvaser_virtual_check.py target/debug/radeau-headless.exe

Writes kvaser-virtual-report.txt beside the current directory. Standard library
only.
"""

import argparse
import ctypes
import datetime
import json
import os
import platform
import socket
import subprocess
import sys
import tempfile
import time

OPEN_ACCEPT_VIRTUAL, OPEN_CAN_FD = 0x0020, 0x0400
CAP_VIRTUAL = 0x00010000
DATA_CHANNEL_CAP, DATA_CHAN_NO_ON_CARD = 1, 6
MSG_RTR, MSG_STD, MSG_EXT = 0x0001, 0x0002, 0x0004
FDF, BRS = 0x010000, 0x020000
# canBITRATE_500K, canFD_BITRATE_500K_80P, canFD_BITRATE_2M_80P
CLASSIC_500K, FD_500K, FD_2M = -2, -1000, -1002

# name, identifier, flags, length
CLASSIC = [
    ("11-bit", 0x123, MSG_STD, 8),
    ("11-bit short", 0x7FF, MSG_STD, 0),
    ("29-bit", 0x18FF0001, MSG_EXT, 5),
    ("remote", 0x321, MSG_STD | MSG_RTR, 4),
]
FD = [
    ("FD 64 bytes", 0x200, MSG_STD | FDF | BRS, 64),
    ("FD 29-bit", 0x1ABCDEF0, MSG_EXT | FDF, 12),
    ("classic on an FD channel", 0x124, MSG_STD, 8),
]


def check(lib, name, status):
    if status < 0:
        text = ctypes.create_string_buffer(128)
        lib.canGetErrorText(status, text, len(text))
        raise SystemExit(f"{name}: {text.value.decode(errors='replace')} ({status})")
    return status


def virtual_channels(lib):
    count = ctypes.c_int()
    check(lib, "canGetNumberOfChannels", lib.canGetNumberOfChannels(ctypes.byref(count)))
    found = []
    for index in range(count.value):
        cap, on_card = ctypes.c_uint32(), ctypes.c_uint32()
        for item, out in ((DATA_CHANNEL_CAP, cap), (DATA_CHAN_NO_ON_CARD, on_card)):
            check(lib, "canGetChannelData", lib.canGetChannelData(
                index, item, ctypes.byref(out), ctypes.c_size_t(4)))
        if cap.value & CAP_VIRTUAL:
            found.append((index, on_card.value))
    return found


def expected(identifier, flags, length, data):
    """The link type 227 record RadEAU should hold."""
    word = identifier | (0x80000000 if flags & MSG_EXT else 0) | (0x40000000 if flags & MSG_RTR else 0)
    fd = (0x04 | (0x01 if flags & BRS else 0)) if flags & FDF else 0
    body = b"" if flags & MSG_RTR else data
    return word.to_bytes(4, "big") + bytes([length, fd, 0, 0]) + body


class Rpc:
    def __init__(self, port):
        self.stream = socket.create_connection(("127.0.0.1", port), timeout=20).makefile("rw")

    def call(self, method, params=None):
        request = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}}
        self.stream.write(json.dumps(request) + "\n")
        self.stream.flush()
        reply = json.loads(self.stream.readline())
        if "error" in reply:
            raise SystemExit(f"{method}: {reply['error']['message']}")
        return reply["result"]


def run(lib, headless, channels, fd):
    (_, listen), (send_index, _) = channels[:2]
    source = {"driver": "kvaser", "id": f"virtual-{listen}", "bitrate": 500000}
    if fd:
        source["dataBitrate"] = 2000000
    scratch = tempfile.mkdtemp(prefix="radeau-kvaser-")
    engine = subprocess.Popen(
        [headless, "--port", "0", "--data-dir", scratch, "--config-dir", scratch,
         "--capture", json.dumps({"kind": "can", "channels": [source]})],
        stdout=subprocess.PIPE, text=True)
    handle = -1
    try:
        ready = engine.stdout.readline()
        if not ready:
            raise SystemExit(f"radeau-headless did not start (exit {engine.wait()}); see the log above")
        rpc = Rpc(json.loads(ready)["port"])
        handle = check(lib, "canOpenChannel", lib.canOpenChannel(
            send_index, OPEN_ACCEPT_VIRTUAL | (OPEN_CAN_FD if fd else 0)))
        check(lib, "canSetBusParams", lib.canSetBusParams(
            handle, ctypes.c_long(FD_500K if fd else CLASSIC_500K), 0, 0, 0, 0, 0))
        if fd:
            check(lib, "canSetBusParamsFd", lib.canSetBusParamsFd(handle, ctypes.c_long(FD_2M), 0, 0, 0))
        check(lib, "canBusOn", lib.canBusOn(handle))
        frames = FD if fd else CLASSIC
        wanted = []
        for _, identifier, flags, length in frames:
            data = bytes(range(1, length + 1))
            buffer = ctypes.create_string_buffer(data, 64)
            check(lib, "canWrite", lib.canWrite(handle, ctypes.c_long(identifier), buffer, length, flags))
            wanted.append(expected(identifier, flags, length, data))
            time.sleep(0.01)
        check(lib, "canWriteSync", lib.canWriteSync(handle, ctypes.c_ulong(2000)))
        time.sleep(1)
        rows = rpc.call("trace_query", {"limit": 100})["rows"]
        got = [bytes.fromhex("".join(rpc.call("trace_frame", {"idx": r["idx"]})["bytes"].split()))
               for r in rows]
        results = []
        for n, ((name, *_), want) in enumerate(zip(frames, wanted)):
            have = got[n] if n < len(got) else None
            ok = have == want
            detail = "" if ok else f": expected {want.hex()}, got {have.hex() if have else 'nothing'}"
            results.append((ok, f"{'pass' if ok else 'FAIL'}  {name}{detail}"))
        results.append((len(got) == len(wanted),
                        f"{'pass' if len(got) == len(wanted) else 'FAIL'}  {len(got)} frames arrived, {len(wanted)} sent"))
        stopping = time.monotonic()
        rpc.call("capture_stop")
        took = time.monotonic() - stopping
        results.append((took < 2, f"{'pass' if took < 2 else 'FAIL'}  stop took {took:.2f} s"))
        return results
    finally:
        if handle >= 0:
            lib.canBusOff(handle)
            lib.canClose(handle)
        engine.terminate()
        engine.wait(timeout=10)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("headless", help="path to radeau-headless")
    args = parser.parse_args()
    if os.name != "nt":
        raise SystemExit("Windows only: on Linux a Kvaser adapter is a SocketCAN interface")
    # The system folder only, as RadEAU loads it.
    lib = ctypes.WinDLL(os.path.join(os.environ["SystemRoot"], "System32", "canlib32.dll"))
    lib.canInitializeLibrary()
    channels = virtual_channels(lib)
    if len(channels) < 2:
        raise SystemExit(f"two virtual channels are needed, the driver lists {len(channels)}")
    lines = [f"Kvaser virtual-channel check, {datetime.datetime.now():%Y-%m-%d %H:%M}",
             f"{platform.platform()}, {os.path.basename(args.headless)}"]
    passed = True
    for title, fd in (("Classic CAN, 500 kbit/s", False), ("CAN FD, 500 kbit/s and 2 Mbit/s", True)):
        lines.append(title)
        for ok, line in run(lib, args.headless, channels, fd):
            passed &= ok
            lines.append("  " + line)
    lines.append("PASSED" if passed else "FAILED")
    report = "\n".join(lines) + "\n"
    print(report, end="")
    with open("kvaser-virtual-report.txt", "w", encoding="utf-8") as out:
        out.write(report)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
