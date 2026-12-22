#!/usr/bin/env python3
"""Example RadEAU automation script: do the events keep their cycle time?

Run it from the Automation view while a capture runs. It asks RadEAU for the
measured period of each event of the sensor-fusion network, compares the mean
with the expected cycle and exits 1 when one is off by more than 5 %.

    python3 cycle_check.py

Standard library only.
"""

import json
import os
import socket
import sys

HOST = os.environ.get("RADEAU_HOST", "127.0.0.1")
PORT = int(os.environ.get("RADEAU_PORT", "5555"))
# (service, event, expected cycle in ms)
EXPECTED = [
    (0x1101, 0x8001, 33),
    (0x1102, 0x8001, 50),
    (0x1103, 0x8001, 100),
    (0x1104, 0x8001, 10),
    (0x1201, 0x8001, 50),
]


def call(stream, method, params):
    stream.write((json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}) + "\n").encode())
    stream.flush()
    while True:
        answer = json.loads(stream.readline())
        if answer.get("id") == 1:
            if "error" in answer:
                raise SystemExit(f"{method}: {answer['error']['message']}")
            return answer["result"]


def main():
    failed = 0
    with socket.create_connection((HOST, PORT), timeout=30) as sock, sock.makefile("rwb") as stream:
        for service, event, cycle in EXPECTED:
            report = call(stream, "timing_report", {"service": service, "method": event})
            senders = report["senders"] if report else []
            if not senders or not senders[0].get("period"):
                print(f"FAIL  0x{service:04X}:0x{event:04X}  no events", flush=True)
                failed += 1
                continue
            mean = senders[0]["period"]["meanNs"] / 1e6
            ok = abs(mean - cycle) <= cycle * 0.05
            failed += not ok
            name = f"{report.get('serviceName', '?')}.{report.get('methodName', '?')}"
            print(f"{'PASS' if ok else 'FAIL'}  {name:<32} expected {cycle:>3} ms  measured {mean:8.3f} ms", flush=True)
    print(f"{len(EXPECTED) - failed} of {len(EXPECTED)} events keep their cycle", flush=True)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
