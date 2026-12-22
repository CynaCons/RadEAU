#!/usr/bin/env python3
"""Makes the CAN test data in fixtures/can/ (docs/DESIGN_CAN_LIN.md section 5.1).

Everything is synthetic: an invented vehicle described by the two hand-written
DBC files next to the outputs. cantools and python-can are the independent
reference; they are run here and never linked into or shipped with RadEAU.

    pip install -r scripts/can/requirements.txt
    python scripts/can/gen_can_fixtures.py            write the fixtures
    python scripts/can/gen_can_fixtures.py --check    the committed files are current
    python scripts/can/gen_can_fixtures.py --tshark   tshark reads the captures as written
"""

import argparse
import json
import math
import os
import random
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import can
import cantools

ROOT = Path(__file__).resolve().parents[2]
FIXTURES = ROOT / "fixtures" / "can"
DATABASES = {
    "vehicle-chassis": ("vehicle-chassis.dbc", "cp1252"),
    "vehicle-powertrain-fd": ("vehicle-powertrain-fd.dbc", "utf-8"),
}
EPOCH_US = 1_700_000_000_000_000
SEED = 0x2026
RANDOM_VECTORS = 32
DRIVE_FRAMES = 1000

# SocketCAN identifier flags and FD flags of pcap link type 227.
EFF, RTR, ERR = 0x8000_0000, 0x4000_0000, 0x2000_0000
BRS, ESI, FDF = 0x01, 0x02, 0x04
LINK_ETHERNET, LINK_CAN = 1, 227


def load_databases():
    return {
        name: cantools.database.load_file(FIXTURES / file, encoding=encoding)
        for name, (file, encoding) in DATABASES.items()
    }


# --- signal values ----------------------------------------------------------


def selector_paths(tree):
    """Every distinct multiplexer choice: (selector values, active signals)."""
    paths = [({}, [])]
    for node in tree:
        if isinstance(node, str):
            paths = [(sel, names + [node]) for sel, names in paths]
            continue
        ((selector, branches),) = node.items()
        choices, seen = [], set()
        for value, subtree in branches.items():
            for sel, names in selector_paths(subtree):
                key = (tuple(sorted(sel)), tuple(names))
                if key not in seen:
                    seen.add(key)
                    choices.append(({selector: value, **sel}, [selector] + names))
        paths = [
            ({**sel, **more}, names + extra)
            for sel, names in paths
            for more, extra in choices
        ]
    return paths


def raw_bounds(signal):
    if signal.is_signed:
        return -(1 << (signal.length - 1)), (1 << (signal.length - 1)) - 1
    return 0, (1 << signal.length) - 1


def raw_value(signal, kind, rng):
    if signal.is_float:
        value = {"min": -1.5e6, "max": 1.5e6}.get(kind, rng.uniform(-1e4, 1e4))
        if signal.length == 32:  # what 32 bits can hold
            value = struct.unpack("<f", struct.pack("<f", value))[0]
        return value
    low, high = raw_bounds(signal)
    return {"min": low, "max": high}.get(kind, rng.randint(low, high))


def encode_raw(message, raw):
    return message.encode(raw, scaling=False, strict=False)


def decode_vectors(databases):
    rng = random.Random(SEED)
    vectors = []
    for db_name, db in databases.items():
        for message in db.messages:
            paths = selector_paths(message.signal_tree)
            kinds = ["min", "max"] + ["random"] * RANDOM_VECTORS
            for number, kind in enumerate(kinds):
                selected = [paths[number % len(paths)]] if kind == "random" else paths
                for selectors, active in selected:
                    raw = {
                        name: selectors.get(
                            name, raw_value(message.get_signal_by_name(name), kind, rng)
                        )
                        for name in active
                    }
                    data = encode_raw(message, raw)
                    got_raw = message.decode(data, decode_choices=False, scaling=False)
                    assert got_raw == raw, (message.name, raw, got_raw)
                    physical = message.decode(data, decode_choices=False, scaling=True)
                    vectors.append(
                        {
                            "db": db_name,
                            "message": message.name,
                            "id": message.frame_id,
                            "extended": message.is_extended_frame,
                            "data": data.hex(),
                            "signals": {n: [raw[n], physical[n]] for n in sorted(raw)},
                        }
                    )
    return vectors


def dbc_fields(databases):
    """CN-021: what cantools reads of every message and signal."""
    out = []
    for db_name, db in databases.items():
        for message in db.messages:
            out.append(
                {
                    "db": db_name,
                    "id": message.frame_id,
                    "extended": message.is_extended_frame,
                    "name": message.name,
                    "length": message.length,
                    "fd": message.is_fd,
                    "sender": message.senders[0] if message.senders else None,
                    "cycle": message.cycle_time,
                    "comment": message.comment,
                    "signals": [
                        {
                            "name": s.name,
                            "bits": s.length,
                            "factor": s.conversion.scale,
                            "offset": s.conversion.offset,
                            "unit": s.unit or "",
                            "comment": s.comment,
                            "choices": {str(k): str(v) for k, v in (s.conversion.choices or {}).items()},
                        }
                        for s in sorted(message.signals, key=lambda s: s.name)
                    ],
                }
            )
    return out


# --- the drive: a schedule of frames ----------------------------------------


def drive_values(message, active, selectors, t):
    """Slow waves, so that a plot of the fixtures looks like something."""
    raw = {}
    for place, name in enumerate(active):
        if name in selectors:
            raw[name] = selectors[name]
            continue
        signal = message.get_signal_by_name(name)
        wave = math.sin(t * (0.7 + 0.13 * place) + place)
        if name == "Counter" or name == "Alive":
            raw[name] = int(t * 1000 / (message.cycle_time or 100)) % (1 << signal.length)
        elif signal.is_float:
            value = wave * 100.0
            raw[name] = (
                struct.unpack("<f", struct.pack("<f", value))[0]
                if signal.length == 32
                else value
            )
        else:
            low, high = raw_bounds(signal)
            if signal.minimum is not None and signal.maximum is not None and signal.maximum > signal.minimum:
                low = max(low, math.ceil((signal.minimum - signal.offset) / signal.scale))
                high = min(high, math.floor((signal.maximum - signal.offset) / signal.scale))
            elif signal.length > 16:
                high = min(high, 100_000)
                low = max(low, -100_000)
            raw[name] = int(round((low + high) / 2 + wave * (high - low) * 0.4))
    return raw


def drive(databases, count):
    """`count` frames of both buses: (time in µs, channel, id word, data, FD flags)."""
    events = []
    for channel, db in enumerate(databases.values()):
        for place, message in enumerate(db.messages):
            if not message.cycle_time:
                continue
            for n in range(count):
                t_us = 1000 * (n * message.cycle_time) + 130 * place + 61 * channel
                events.append((t_us, channel, message.frame_id, n, message))
    events.sort(key=lambda e: e[:3])
    frames = []
    for t_us, channel, _, n, message in events[:count]:
        paths = selector_paths(message.signal_tree)
        selectors, active = paths[n % len(paths)]
        data = encode_raw(message, drive_values(message, active, selectors, t_us / 1e6))
        word = message.frame_id | (EFF if message.is_extended_frame else 0)
        flags = FDF | BRS if message.is_fd else 0
        frames.append((EPOCH_US + t_us, channel, word, data, flags))
    return frames


# --- capture files ----------------------------------------------------------


def socketcan(word, data, flags, pad=False, dlc=None):
    """The link type 227 record. `pad` leaves Linux's padding to 16 or 72."""
    record = struct.pack(">IBBBB", word, len(data) if dlc is None else dlc, flags, 0, 0) + data
    if pad:
        record += bytes((72 if flags & FDF else 16) - len(record))
    return record


def pcap(records):
    out = struct.pack("<IHHiIII", 0xA1B2C3D4, 2, 4, 0, 0, 262144, LINK_CAN)
    for t_us, data in records:
        out += struct.pack("<IIII", t_us // 1_000_000, t_us % 1_000_000, len(data), len(data)) + data
    return out


def block(kind, body):
    body += bytes(-len(body) % 4)
    return struct.pack("<II", kind, len(body) + 12) + body + struct.pack("<I", len(body) + 12)


def pcapng(interfaces, records):
    """interfaces: (name, link type); records: (interface, time µs, data)."""
    out = block(0x0A0D0D0A, struct.pack("<IHHq", 0x1A2B3C4D, 1, 0, -1))
    for name, link in interfaces:
        option = struct.pack("<HH", 2, len(name)) + name.encode() + bytes(-len(name) % 4)
        out += block(1, struct.pack("<HHI", link, 0, 262144) + option + bytes(4))
    for interface, t_us, data in records:
        head = struct.pack("<IIIII", interface, t_us >> 32, t_us & 0xFFFFFFFF, len(data), len(data))
        out += block(6, head + data)
    return out


def classic_capture(databases):
    frames = [f for f in drive(databases, 800) if f[1] == 0][:400]
    records = [
        (t, socketcan(word, data, flags, pad=n % 7 == 0))
        for n, (t, _, word, data, flags) in enumerate(frames)
    ]
    last = frames[-1][0]
    extra = [
        socketcan(0x123, bytes([1, 2, 3]), 0),  # an identifier no database names
        socketcan(0x123 | EFF, bytes([4, 5]), 0),  # the same number, 29-bit
        socketcan(0x100 | RTR, b"", 0, dlc=8),  # remote request
        socketcan(0x1ABCDE01 | EFF | RTR, b"", 0),
        socketcan(ERR | 0x040, bytes(8), 0),  # error frame: bus off
        socketcan(0x7FF, b"", 0),
    ]
    records += [(last + 1000 * (n + 1), data) for n, data in enumerate(extra)]
    return records


def fd_records(databases):
    frames = [f for f in drive(databases, 900) if f[1] == 1][:300]
    records = []
    for n, (t, _, word, data, flags) in enumerate(frames):
        if flags & FDF:
            if n % 11 == 0:
                flags &= ~BRS
            if n % 97 == 0:
                flags |= ESI
        records.append((t, socketcan(word, data, flags, pad=n % 13 == 0)))
    return records


def ethernet_records(count):
    """The first frames of the synthetic Ethernet fixture, moved to our epoch."""
    raw = (ROOT / "fixtures" / "pcap" / "sensor-fusion-5s.pcap").read_bytes()
    order = "<" if raw[:4] in (b"\xd4\xc3\xb2\xa1", b"\x4d\x3c\xb2\xa1") else ">"
    nanos = raw[:4] in (b"\x4d\x3c\xb2\xa1", b"\xa1\xb2\x3c\x4d")
    at, first, records = 24, None, []
    while len(records) < count:
        sec, sub, caplen, _ = struct.unpack_from(order + "IIII", raw, at)
        t_us = sec * 1_000_000 + (sub // 1000 if nanos else sub)
        first = t_us if first is None else first
        records.append((EPOCH_US + t_us - first, raw[at + 16 : at + 16 + caplen]))
        at += 16 + caplen
    return records


def mixed_capture(databases):
    records = [(0, t, data) for t, data in ethernet_records(200)]
    for t, channel, word, data, flags in drive(databases, 200):
        records.append((1 + channel, t, socketcan(word, data, flags)))
    records.sort(key=lambda r: r[1])
    return pcapng([("eth0", LINK_ETHERNET), ("can0", LINK_CAN), ("can1", LINK_CAN)], records)


# --- logs -------------------------------------------------------------------


def log_messages(frames):
    for n, (t_us, channel, word, data, flags) in enumerate(frames):
        remote = n % 211 == 100  # a few remote requests among the data frames
        fd = bool(flags & FDF) and not remote
        yield can.Message(
            timestamp=t_us / 1e6,
            channel=channel,
            arbitration_id=word & 0x1FFF_FFFF,
            is_extended_id=bool(word & EFF),
            is_remote_frame=remote,
            is_fd=fd,
            bitrate_switch=fd and bool(flags & BRS),
            dlc=8 if remote else len(data),
            data=b"" if remote else data,
        )


def write_logs(folder, frames):
    writers = {"drive.asc": can.ASCWriter, "drive.blf": can.BLFWriter, "drive.log": can.CanutilsLogWriter}
    for name, writer in writers.items():
        with writer(str(folder / name)) as out:
            for message in log_messages(frames):
                out.on_message_received(message)
    records = [
        (m.channel, round(m.timestamp * 1e6), socketcan(
            m.arbitration_id | (EFF if m.is_extended_id else 0) | (RTR if m.is_remote_frame else 0),
            b"" if m.is_remote_frame else bytes(m.data),
            (FDF if m.is_fd else 0) | (BRS if m.bitrate_switch else 0),
            dlc=m.dlc,
        ))
        for m in log_messages(frames)
    ]
    (folder / "drive.pcapng").write_bytes(pcapng([("can0", LINK_CAN), ("can1", LINK_CAN)], records))


def read_log(path):
    reader = {".asc": can.ASCReader, ".blf": can.BLFReader, ".log": can.CanutilsLogReader}[path.suffix]
    options = {"relative_timestamp": False} if path.suffix == ".asc" else {}
    with reader(str(path), **options) as messages:
        return [
            (m.arbitration_id, m.is_extended_id, m.is_remote_frame, m.is_fd, m.bitrate_switch,
             m.dlc, bytes(m.data or b""))
            for m in messages
        ]


DAMAGED = ["can-fd.pcapng", "drive.asc", "drive.blf", "drive.log"]


def damaged(folder):
    """A cut and an overwritten copy of each format, at fixed places."""
    out = {}
    for name in DAMAGED:
        rng = random.Random(f"{SEED}-{name}")
        data = (folder / name).read_bytes()
        suffix = Path(name).suffix
        out[f"truncated{suffix}"] = data[: len(data) * 3 // 5 + 3]
        spoiled = bytearray(data)
        start = len(data) // 2
        spoiled[start : start + 64] = bytes(rng.randrange(256) for _ in range(64))
        out[f"garbage{suffix}"] = bytes(spoiled)
    return out


def generate(folder):
    databases = load_databases()
    vectors = decode_vectors(databases)
    lines = ",\n".join(json.dumps(v, separators=(",", ":")) for v in vectors)
    (folder / "decode-vectors.json").write_text(f"[\n{lines}\n]\n", encoding="utf-8")
    fields = ",\n".join(json.dumps(m, separators=(",", ":"), ensure_ascii=False) for m in dbc_fields(databases))
    (folder / "dbc-fields.json").write_text(f"[\n{fields}\n]\n", encoding="utf-8")
    (folder / "can-classic.pcap").write_bytes(pcap(classic_capture(databases)))
    (folder / "can-fd.pcapng").write_bytes(pcapng([("can1", LINK_CAN)], [(0, t, d) for t, d in fd_records(databases)]))
    (folder / "mixed-eth-can.pcapng").write_bytes(mixed_capture(databases))
    write_logs(folder, drive(databases, DRIVE_FRAMES))


def check():
    problems = []
    with tempfile.TemporaryDirectory() as tmp:
        fresh = Path(tmp)
        generate(fresh)
        for path in sorted(fresh.iterdir()):
            committed = FIXTURES / path.name
            if not committed.exists():
                problems.append(f"{path.name} is missing")
            elif path.suffix in (".asc", ".blf", ".log"):
                # Headers hold the day they were written: compare the frames.
                if read_log(path) != read_log(committed):
                    problems.append(f"{path.name} holds other frames")
            elif path.read_bytes() != committed.read_bytes():
                problems.append(f"{path.name} differs")
    for name, data in damaged(FIXTURES).items():
        if not (FIXTURES / name).exists() or (FIXTURES / name).read_bytes() != data:
            problems.append(f"{name} differs")
    size = sum(p.stat().st_size for p in FIXTURES.iterdir())
    if size >= 2_000_000:
        problems.append(f"fixtures/can is {size} bytes, the limit is 2 MB")
    return problems


def records_of(path):
    """(identifier word, data length, data) of every CAN record of a capture."""
    raw, out = path.read_bytes(), []
    if path.suffix == ".pcap":
        at = 24
        while at < len(raw):
            caplen = struct.unpack_from("<I", raw, at + 8)[0]
            out.append(raw[at + 16 : at + 16 + caplen])
            at += 16 + caplen
    else:
        at, links = 0, []
        while at < len(raw):
            kind, length = struct.unpack_from("<II", raw, at)
            if kind == 1:
                links.append(struct.unpack_from("<H", raw, at + 8)[0])
            elif kind == 6:
                interface, _, _, caplen, _ = struct.unpack_from("<IIIII", raw, at + 8)
                if links[interface] == LINK_CAN:
                    out.append(raw[at + 28 : at + 28 + caplen])
            at += length
    return [(struct.unpack_from(">I", r)[0], r[4], r[8 : 8 + r[4]]) for r in out]


def tshark():
    problems = []
    for name in ["can-classic.pcap", "can-fd.pcapng", "mixed-eth-can.pcapng", "drive.pcapng"]:
        path = FIXTURES / name
        # The capture goes in through a pipe: a packaged tshark can be confined
        # to a few folders (Ubuntu 26.04) and then may not open the file itself.
        run = subprocess.run(
            ["tshark", "-r", "-", "-Y", "can || canfd", "-T", "fields", "-E", "separator=;",
             "-e", "can.id", "-e", "can.flags.xtd", "-e", "can.len", "-e", "can.flags.err"],
            input=path.read_bytes(), capture_output=True,
        )
        if run.returncode:
            problems.append(f"{name}: tshark exit {run.returncode}: {run.stderr.decode(errors='replace').strip()}")
            continue
        shown = run.stdout.decode().split("\n")
        got = []
        for line in filter(None, shown):
            identifier, extended, length, error = (f.split(",")[0] for f in line.split(";")[:4])
            if error in ("1", "True"):  # tshark shows no identifier for these
                got.append(("error", int(length)))
            else:
                got.append((int(identifier, 0), extended in ("1", "True"), int(length)))
        want = [
            ("error", length) if w & ERR else (w & 0x1FFF_FFFF, bool(w & EFF), length)
            for w, length, _ in records_of(path)
        ]
        if got != want:
            first = next((i for i, (g, w) in enumerate(zip(got, want)) if g != w), min(len(got), len(want)))
            problems.append(f"{name}: tshark shows {len(got)} CAN frames, written {len(want)}; first difference at {first}: "
                            f"{got[first:first + 1]} vs {want[first:first + 1]}")
    return problems


def main():
    os.environ["TZ"] = "UTC"
    if hasattr(time, "tzset"):
        time.tzset()
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--tshark", action="store_true")
    args = parser.parse_args()
    if not (args.check or args.tshark):
        generate(FIXTURES)
        for name, data in damaged(FIXTURES).items():
            (FIXTURES / name).write_bytes(data)
        print(f"wrote {sum(p.stat().st_size for p in FIXTURES.iterdir())} bytes to {FIXTURES}")
        return 0
    problems = (check() if args.check else []) + (tshark() if args.tshark else [])
    for problem in problems:
        print(problem)
    print("ok" if not problems else f"{len(problems)} problem(s)")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
