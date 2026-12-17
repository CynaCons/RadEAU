#!/usr/bin/env python3
"""A small SOME/IP-SD server to try RadEAU's SD client against (SRS_sd_client.md).

It plays one ECU on ordinary UDP sockets: it offers its services on the SD
multicast group once a second (TTL 3 s), answers a SubscribeEventgroup with an
Ack (or a Nack for an eventgroup it does not have), and while a subscription
holds it sends one event per eventgroup every --period ms to the endpoint the
Subscribe named. A StopSubscribe or a TTL that runs out ends it.

  python3 scripts/examples/sd_ecu.py --ip 10.0.0.2
  python3 scripts/examples/sd_ecu.py --ip 10.0.0.2 --service 0x1102:1:1,2 --service 0x1103:1:1

--service SERVICE:INSTANCE:EVENTGROUP[,EVENTGROUP…] (default 0x1102:1:1,2).
Ctrl+C sends a StopOffer for each service and exits.
"""

import argparse
import socket
import struct
import time

SD_GROUP = "224.244.224.245"
OFFER = 0x01
SUBSCRIBE = 0x06
ACK = 0x07


def num(text):
    return int(text, 16) if text.lower().startswith("0x") else int(text)


class Sd:
    def __init__(self):
        self.session = 0
        self.reboot = True

    def message(self, entries, options=b""):
        self.session += 1
        if self.session > 0xFFFF:
            self.session, self.reboot = 1, False
        flags = 0xC0 if self.reboot else 0x40
        body = struct.pack(">B3xI", flags, len(entries)) + entries + struct.pack(">I", len(options)) + options
        header = struct.pack(">HHIHHBBBB", 0xFFFF, 0x8100, 8 + len(body), 0, self.session, 1, 1, 2, 0)
        return header + body


def offer_entry(service, instance, ttl, option_index):
    return struct.pack(">BBBBHHB", OFFER, option_index, 0, 0x10, service, instance, 1) + ttl.to_bytes(3, "big") + struct.pack(">I", 0)


def ack_entry(service, instance, major, ttl, eventgroup):
    return struct.pack(">BBBBHHB", ACK, 0, 0, 0, service, instance, major) + ttl.to_bytes(3, "big") + struct.pack(">HH", 0, eventgroup)


def endpoint_option(ip, port):
    return struct.pack(">HBB4sBBH", 9, 0x04, 0, socket.inet_aton(ip), 0, 0x11, port)


def parse_sd(data):
    """[(entry type, service, instance, major, ttl, eventgroup, [(ip, port)])]."""
    if len(data) < 28 or data[0:4] != b"\xff\xff\x81\x00":
        return []
    p = data[16:]
    (n_entries,) = struct.unpack(">I", p[4:8])
    entries = p[8 : 8 + n_entries]
    (n_options,) = struct.unpack(">I", p[8 + n_entries : 12 + n_entries])
    raw = p[12 + n_entries : 12 + n_entries + n_options]
    options, i = [], 0
    while i + 3 <= len(raw):
        (length, kind) = struct.unpack(">HB", raw[i : i + 3])
        if kind == 0x04 and length == 9:
            options.append((socket.inet_ntoa(raw[i + 4 : i + 8]), struct.unpack(">H", raw[i + 10 : i + 12])[0]))
        else:
            options.append(None)
        i += 3 + length
    out = []
    for k in range(0, len(entries) - 15, 16):
        e = entries[k : k + 16]
        kind, i1, i2, counts, service, instance, major = struct.unpack(">BBBBHHB", e[:9])
        ttl = int.from_bytes(e[9:12], "big")
        eventgroup = struct.unpack(">H", e[14:16])[0]
        idx = list(range(i1, i1 + (counts >> 4))) + list(range(i2, i2 + (counts & 0xF)))
        eps = [options[j] for j in idx if j < len(options) and options[j]]
        out.append((kind, service, instance, major, ttl, eventgroup, eps))
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--ip", required=True, help="this ECU's IPv4 address (must be on this machine)")
    ap.add_argument("--sd-port", type=int, default=30490)
    ap.add_argument("--group", default=SD_GROUP)
    ap.add_argument("--service", action="append", help="SERVICE:INSTANCE:EG[,EG…] (repeatable)")
    ap.add_argument("--event-port", type=int, default=30501, help="source port of the events")
    ap.add_argument("--period", type=int, default=100, help="event period in ms")
    args = ap.parse_args()
    services = []
    for spec in args.service or ["0x1102:1:1,2"]:
        s, i, egs = spec.split(":")
        services.append((num(s), num(i), [num(e) for e in egs.split(",")]))

    sd = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sd.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sd.bind(("0.0.0.0", args.sd_port))
    sd.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(args.ip))
    mreq = socket.inet_aton(args.group) + socket.inet_aton(args.ip)
    sd.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP, mreq)
    sd.settimeout(0.01)
    ev = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    ev.bind((args.ip, args.event_port))
    state = Sd()
    unicast = {}
    subs = {}  # (service, eventgroup, endpoint) -> expiry (None: no expiry)
    counters = {}
    next_offer = next_event = 0.0

    def offers(ttl):
        entries = b"".join(offer_entry(s, i, ttl, n) for n, (s, i, _) in enumerate(services))
        options = b"".join(endpoint_option(args.ip, args.event_port) for _ in services)
        return state.message(entries, options)

    print(f"ECU {args.ip}: offering {', '.join(f'0x{s:04X}.{i} eventgroups {egs}' for s, i, egs in services)}", flush=True)
    try:
        while True:
            now = time.monotonic()
            if now >= next_offer:
                sd.sendto(offers(3), (args.group, args.sd_port))
                next_offer = now + 1.0
            try:
                data, src = sd.recvfrom(65535)
            except socket.timeout:
                data = None
            if data and src[0] != args.ip:
                acks = b""
                for kind, service, instance, major, ttl, eg, eps in parse_sd(data):
                    if kind != SUBSCRIBE:
                        continue
                    known = next((x for x in services if x[0] == service and x[1] == instance), None)
                    have = known is not None and eg in known[2] and eps
                    for ep in eps:
                        key = (service, eg, ep)
                        if ttl == 0:
                            if subs.pop(key, "gone") != "gone":
                                print(f"StopSubscribe 0x{service:04X} eventgroup {eg} from {ep[0]}:{ep[1]}", flush=True)
                        elif have:
                            if key not in subs:
                                print(f"Subscribe 0x{service:04X} eventgroup {eg} -> {ep[0]}:{ep[1]}, Ack", flush=True)
                            subs[key] = None if ttl == 0xFFFFFF else now + ttl
                    if ttl:
                        if not have:
                            print(f"Subscribe 0x{service:04X} eventgroup {eg}: Nack", flush=True)
                        acks += ack_entry(service, instance, major, ttl if have else 0, eg)
                if acks:
                    session = unicast.setdefault(src, Sd())
                    sd.sendto(session.message(acks), src)
            for key, until in list(subs.items()):
                if until is not None and now >= until:
                    print(f"subscription 0x{key[0]:04X} eventgroup {key[1]} to {key[2][0]}:{key[2][1]} expired", flush=True)
                    del subs[key]
            if now >= next_event:
                next_event = now + args.period / 1000
                for service, eg, ep in subs:
                    n = counters.get((service, eg), 0) + 1
                    counters[(service, eg)] = n
                    payload = struct.pack(">IH", n, eg)
                    header = struct.pack(">HHIHHBBBB", service, 0x8000 | eg, 8 + len(payload), 0, n & 0xFFFF or 1, 1, 1, 2, 0)
                    ev.sendto(header + payload, ep)
    except KeyboardInterrupt:
        sd.sendto(offers(0), (args.group, args.sd_port))
        print("StopOffer sent", flush=True)


if __name__ == "__main__":
    main()
