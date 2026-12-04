# SRS — Rest-bus Simulation

RadEAU simulates the rest of the bus: the ECUs that are not on the bench.
A rest-bus config names sender nodes (MAC, IPv4, optional VLAN) and the PDUs
they send — SOME/IP events, SOME/IP-SD offers, AUTOSAR UdpNm, SoAd PDU
containers, SecOC-protected PDUs, plain UDP and raw Ethernet — and RadEAU
sends them cyclically on a NIC (Npcap/libpcap) or on an in-process virtual
bus that feeds the trace. The same config tells the trace view how to decode
NM, PDU containers and SecOC (SP-023..SP-025). Built in PLAN v0.1.17.

Crate `radeau-restbus` holds the pure engine (config, frame templates,
scheduler, SecOC); `src-tauri/src/restbus.rs` adds the clock, the transmit
paths and the commands; the Simulation view's **Rest-bus** page is the UI;
the automation methods give agents the same control. Owns the `RB-` prefix
([REQUIREMENT_IDS.md](REQUIREMENT_IDS.md)).

## 1. Config format (version 1)

JSON. Numbers may be written as JSON numbers or as `"0x…"` strings; payloads
are hex strings (`"01 02 0A"`, separators ignored). Example:
[`fixtures/restbus/example.json`](../fixtures/restbus/example.json), also
loadable from the Rest-bus page (**Load example**) and `restbus_load {example:true}`.

```json
{
  "version": 1,
  "name": "My bench",
  "nodes": [{ "name": "Zone", "mac": "02:00:00:00:00:21", "ip": "10.0.0.21", "vlan": { "id": 10, "pcp": 3 } }],
  "messages": [
    { "name": "DoorStatus", "node": "Zone", "cycleMs": 20, "offsetMs": 0, "enabled": true,
      "dst": { "ip": "239.10.0.1", "port": 30501 }, "srcPort": 30501,
      "type": "someipEvent", "serviceId": "0x1301", "eventId": "0x8001", "payload": "00 01 00 00",
      "counters": [{ "offset": 0, "bits": 8 }],
      "secoc": { "dataId": "0x1301", "freshnessBits": 8, "macBits": 24, "key": "<16-byte hex>" } }
  ]
}
```

| `type` | Type-specific fields | Wire |
|---|---|---|
| `someipEvent` | `serviceId`, `eventId`, `clientId?`, `interfaceVersion?`, `payload` | SOME/IP NOTIFICATION, session id 1..0xFFFF incrementing |
| `someipSdOffer` | `services: [{serviceId, instanceId, majorVersion?, minorVersion?, ttl?, port, tcp?}]` | SD OfferService entries, one IPv4 endpoint option each (sender IP), reboot flag until the session wraps |
| `udpNm` | `nodeId`, `controlBitVector?`, `userData` | AUTOSAR UdpNm PDU: source node id, CBV, user data |
| `pduContainer` | `pdus: [{id, name?, payload, counters?, secoc?}]` | SoAd PDU header per PDU: id (4, BE), length (4, BE), data |
| `udp` | `payload` | UDP datagram |
| `raw` | `etherType`, `payload`; `dst.mac` required | Ethernet II without IP |

Common fields: `name` (unique), `node`, `enabled` (default true), `cycleMs`
(0 = on demand), `offsetMs`, `dst {mac?, ip, port}` (`mac` defaults to the
RFC 1112 mapping for multicast and broadcast; required for unicast — no ARP),
`srcPort` (defaults to `dst.port`), `counters`, `secoc`.

Counters: `{offset, bits: 4|8|16|32, highNibble?, start?, step?, max?}`;
offsets are relative to the payload the user wrote (for `udpNm` the user
data, for container PDUs the PDU data). SecOC: Secured PDU = authentic PDU |
truncated freshness (`freshnessBits`, default 8) | truncated MAC (`macBits`,
default 24); MAC = AES-128-CMAC(key, Data ID (2, BE) | authentic PDU | full
freshness (8, BE)); freshness is a per-PDU counter from `freshnessStart`.

## 2. Requirements

RB-030..RB-038 cover the remote target and `radeau-relay` ([relay.md](relay.md)).

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| RB-001 | A rest-bus config is versioned JSON (§1): nodes and messages, numbers as JSON numbers or `0x` strings, payloads as hex | Must | Verified | Unit: hex, MAC and number forms parse; the shipped example parses |
| RB-002 | Validation is field-level and complete: every problem is reported with its JSON path (unknown or misspelled keys, unknown node, cycle below 0.1 ms, missing unicast MAC, counter outside the payload, bad SecOC key, frame over 1,518 bytes, …); an invalid config loads nothing | Must | Verified | Unit: a config with ten faults reports all ten paths; the load command returns them joined |
| RB-003 | Each message compiles once into a complete Ethernet II (optional 802.1Q) / IPv4 / UDP frame; sends follow a drift-free grid `offset + n × cycle` | Must | Verified | Unit: valid IPv4 and UDP checksums on every send, IP identification increments; 1 s of a 10 ms / 3 ms-offset message is exactly 100 sends 10 ms apart |
| RB-004 | Alive counters (4/8/16/32-bit, nibble-addressable, configurable start, step and wrap) are patched into the payload before each send | Must | Verified | Unit: two nibble counters in one byte advance independently and wrap at their max |
| RB-005 | SOME/IP events carry an incrementing session id; SD offers carry entries and IPv4 endpoint options, the SD session and the reboot flag per SOME/IP-SD; UdpNm carries node id and CBV | Must | Verified | Unit: SD offer and NM byte layouts |
| RB-006 | SecOC per §1 with AES-128-CMAC, truncated freshness and MAC; the trace verifies what the engine sends | Must | Verified | Unit: RFC 4493 CMAC vector; truncation round trips; 300 sends across a freshness wrap verify in the trace decoder; a flipped byte fails |
| RB-007 | A runner more than one period late sends once and skips the missed slots, counting them, instead of bursting | Must | Verified | Unit: a 10.5 ms stall on a 1 ms message → one late send, 9 missed |
| RB-008 | Per-message status: sent, errors (with the last error), missed slots, mean and max lateness; totals and frames/s; a send error is counted, never fatal | Must | Verified | Unit: an erroring sink increments errors and keeps sending |
| RB-009 | Live edits while running: enable/disable, cycle (new grid starts now), payload (counter and freshness state carry over), and one-shot send of any message | Must | Verified | Unit: each edit takes effect on the next send without a restart |
| RB-010 | An example rest-bus ships with the app: a zonal network with SOME/IP events (one SecOC), SD offers, two NM nodes, a SecOC PDU container, a UDP PDU and an on-demand raw frame | Should | Verified | Unit: the example validates and every frame it sends dissects with no malformed layer |
| RB-011 | The engine is allocation-free per send and cheap: 2,000 messages at 1–10 ms (≈ 586k frames/s) cost a small fraction of one core | Must | Verified | Unit: 1 s of that schedule completes; release builds measure ≈ 10 M frames/s of engine work |
| RB-012 | NIC transmit through the runtime-loaded Npcap/libpcap (`pcap_sendpacket`) on a dedicated transmit handle that buffers no receive traffic | Must | Verified | Unit (Linux, privileged): a frame sent on loopback is captured byte-identical; skips without libpcap or privilege |
| RB-013 | Virtual bus: transmitting to `virtual` feeds an in-process bounded queue read by the `virtual` capture source (frames tagged TX); starting the rest-bus on it starts that capture when none runs; unobserved and dropped frames are counted | Must | Verified | Unit: every frame sent in 400 ms reaches the reader with monotonic timestamps, the 10 ms message ≈ 40 times |
| RB-014 | Frames the rest-bus transmits on a NIC are tagged TX when a live capture on the same NIC sees them again (bounded signature window, padding-proof) | Should | Verified | Unit: a noted frame is tagged once, also when captured padded to 60 bytes |
| RB-015 | Timing loop: sleep until shortly before the next deadline, then yield-spin; Windows raises the timer resolution to 1 ms while running; at most 5 ms between schedule checks so edits apply promptly | Must | Implemented | Bench measurement on Windows hardware pending (lateness counters report it) |
| RB-016 | Automation methods `restbus_load {path \| text \| example}`, `restbus_start {target}`, `restbus_stop`, `restbus_status`, `restbus_update {name, enabled?, cycleMs?, payload?, pdu?}`, `restbus_send {name}`, exposed by radeau-mcp | Must | Implemented | MCP tool list matches; E2E through radeau-mcp pending a Windows run |
| RB-017 | Simulation view → **Rest-bus** page: open a config or load the example, choose Virtual bus or a NIC, start/stop, a per-message table (enable, cycle, payload edit, sent, missed, lateness, errors, send once) refreshed at 2 Hz while visible; browser mode says honestly it needs the desktop app | Must | Implemented | Unit: display helpers and the browser-mode honesty render; desktop E2E pending |
| RB-030 | Relay stream: one TCP connection of records (magic, version, kind, seq, length, CRC-32 over header and body, body ≤ 9,280 bytes or 8 MiB for a config); a corrupt record, an unknown kind or another protocol version is answered with an `Error` naming the cause and the connection is closed | Must | Verified | Unit: records round-trip and every single-bit flip is caught; a version-2 hello gets "protocol version 2 not supported (this side speaks 1)"; a second client is refused |
| RB-031 | The relay runs the schedule on its own clock: RadEAU sends the config (live edits so far included) once, then edits; frames are never streamed, so link latency and jitter cannot bunch cyclic PDUs | Must | Verified | Integration: a 10 ms message arrives every 10 ms at the receiver with its counter advancing; manual (namespaces, 0–250 ms random delay on the PC–relay link): device-side intervals mean = cycle, σ ≤ 0.33 ms |
| RB-032 | UDP mode (default) needs no privilege: the UDP payload of each IPv4/UDP message goes out through ordinary sockets, one per configured source port (an unbindable port falls back to an ephemeral one with a warning); `--bind` picks the source address and multicast interface; VLAN tags and non-UDP messages are reported as warnings at start | Must | Verified | Unit: payload extracted through a VLAN tag and sent from an unprivileged socket; a raw frame is reported and refused |
| RB-033 | Raw mode (`--raw <interface>`) injects the whole frame as configured (MACs, 802.1Q tag, IPs) through the runtime-loaded libpcap/Npcap; on Linux it needs only `cap_net_raw`, and without it start fails with the setcap command to run | Must | Implemented | Manual (Linux namespaces): VLAN 10 / PCP 3 frames with the configured MACs and IPs captured on the device side from an unprivileged relay holding only cap_net_raw; without it the readable refusal. Real device pending |
| RB-034 | Errors come back: a refused load, start or stop is answered with an `Error` (code and message) that RadEAU shows; a failed live edit is counted and its message kept; per-message send errors appear in that message's counters | Must | Verified | Unit + integration: error bodies round-trip; a bad edit raises the relay error count with "no message named"; a non-UDP message in UDP mode shows its send error on its row |
| RB-035 | The relay stops sending when the session ends: connection closed, or no record for 5 s (RadEAU pings every second); one client at a time | Must | Verified | Integration: no datagram after the client drops or falls silent; the next client gets the relay; a concurrent client is refused |
| RB-036 | Multicast (224.0.0.0/4 or a group MAC) and broadcast (255.255.255.255 or ff:ff:ff:ff:ff:ff) destinations are refused when the config loads, naming the messages, unless the relay runs with `--allow-multicast` / `--allow-broadcast` | Must | Verified | Unit + integration: each refused by default, each permitted only by its own flag; RadEAU's start fails with the refusal |
| RB-037 | Rest-bus target `remote {address}` in the app, automation and MCP, and **Remote relay** with an address field on the Rest-bus page: start connects, loads the effective config and starts the relay; edits and one-shot sends are forwarded; status shows the relay's counters, mode, warnings, errors and a lost connection; final counters stay readable after stop | Must | Verified | Unit: the effective config re-parses to byte-identical frames; start/edit/send/stop through an in-process relay; a strict relay and a missing relay fail clearly; display helpers. Manual: app → relay → namespaces, screenshots in the PR |
| RB-038 | The relay listens on loopback (`127.0.0.1:47800`) by default and refuses another `--listen` address unless `--allow-remote-clients` is given | Must | Verified | Unit: argument parsing defaults and refusals |

## 3. Not yet

E2E profiles (CRC/counter per AUTOSAR E2E P01/P04/P05/P07), SOME/IP
request/response servers and method calls, SD find/subscribe handling,
SOME/IP-TP, a gPTP master, ARXML → rest-bus generation, Npcap send queues for
batch transmission, and hardware timestamped transmit (Vector, v0.1.10).
