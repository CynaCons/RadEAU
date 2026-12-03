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

## 3. Not yet

E2E profiles (CRC/counter per AUTOSAR E2E P01/P04/P05/P07), SOME/IP
request/response servers and method calls, SD find/subscribe handling,
SOME/IP-TP, a gPTP master, ARXML → rest-bus generation, Npcap send queues for
batch transmission, and hardware timestamped transmit (Vector, v0.1.10).
