#!/usr/bin/env python3
"""Example RadEAU automation script (SRS_automation AU-030, AU-032).

Run it from the Automation view (or `script_run {path}`), or by hand while
RadEAU is running. It talks to the automation port named by RADEAU_PORT
(default 5555): prints the capture state, subscribes to catalog signals and
prints the pushed `signal_update` notifications for a few seconds.

    python3 watch_signals.py [seconds] [Service.Event.Signal ...]

With no signal named, it subscribes to the first two signals with a unit
(E2E header fields aside) of the loaded network description. Standard
library only.
"""

import json
import os
import select
import socket
import sys
import time

HOST = os.environ.get("RADEAU_HOST", "127.0.0.1")
PORT = int(os.environ.get("RADEAU_PORT", "5555"))


class Client:
    """Newline-delimited JSON-RPC 2.0 over one TCP connection."""

    def __init__(self):
        self.sock = socket.create_connection((HOST, PORT), timeout=5)
        self.sock.settimeout(None)
        self.buf = b""
        self.next_id = 1
        self.pending = []  # notifications read while waiting for an answer

    def _read(self, deadline=None):
        """One message, or None when `deadline` (monotonic) passes first."""
        while b"\n" not in self.buf:
            wait = None if deadline is None else deadline - time.monotonic()
            if wait is not None and wait <= 0:
                return None
            ready, _, _ = select.select([self.sock], [], [], wait)
            if not ready:
                return None
            chunk = self.sock.recv(65536)
            if not chunk:
                raise ConnectionError("RadEAU closed the connection")
            self.buf += chunk
        line, self.buf = self.buf.split(b"\n", 1)
        return json.loads(line)

    def call(self, method, params=None):
        rid = self.next_id
        self.next_id += 1
        line = {"jsonrpc": "2.0", "id": rid, "method": method, "params": params or {}}
        self.sock.sendall((json.dumps(line) + "\n").encode())
        while True:
            message = self._read()
            if message.get("id") != rid:
                self.pending.append(message)
                continue
            if "error" in message:
                raise RuntimeError(f"{method}: {message['error']['message']}")
            return message["result"]

    def notifications(self, until):
        while self.pending:
            yield self.pending.pop(0)
        while True:
            message = self._read(until)
            if message is None:
                return
            yield message


def main():
    seconds = float(sys.argv[1]) if len(sys.argv) > 1 else 3.0
    wanted = sys.argv[2:]
    client = Client()
    print(f"connected to RadEAU automation on {HOST}:{PORT}")
    status = client.call("capture_status")
    source = status.get("source") or {}
    print(f"capture running: {status['running']}  source: {source.get('kind', '-')}")
    if not wanted:
        found = client.call("catalog_signals", {"limit": 50})
        named = [
            (not sig.get("unit"), f"{ev['service']}.{ev['event']}.{sig['name']}")
            for ev in found["events"]
            for sig in ev["signals"]
            if not sig["name"].startswith("E2E_")
        ]
        # Physical values (with a unit) first, in catalog order.
        wanted = [path for _, path in sorted(named, key=lambda n: n[0])][:2]
    if not wanted:
        print("no network description loaded: nothing to subscribe to", file=sys.stderr)
        return 1
    sub = client.call("signal_subscribe", {"signals": wanted, "minIntervalMs": 100})
    print(f"subscription {sub['sub']} every {sub['intervalMs']} ms: {', '.join(wanted)}")
    updates = 0
    for note in client.notifications(time.monotonic() + seconds):
        if note.get("method") != "signal_update":
            continue
        updates += 1
        params = note["params"]
        shown = "  ".join(
            f"{v['signal'].rsplit('.', 1)[-1]}={v['value']:g}{v['unit'] and ' ' + v['unit']}"
            for v in params["values"]
        )
        print(f"update {updates:3d}  t={params['values'][0]['t']:.3f}s  {shown}  (dropped {params['dropped']})")
    client.call("signal_unsubscribe", {"sub": sub["sub"]})
    print(f"{updates} updates in {seconds:g} s ({updates / seconds:.1f}/s)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
