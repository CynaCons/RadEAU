# SRS — Rest-bus Simulation

RadEAU simulates the rest of the bus: the ECUs that are not on the bench.
A rest-bus config names sender nodes (MAC, IPv4, optional VLAN) and the PDUs
they send — SOME/IP events, SOME/IP-SD offers, AUTOSAR UdpNm, SoAd PDU
containers, SecOC-protected PDUs, plain UDP and raw Ethernet — and RadEAU
sends them cyclically on a NIC (Npcap/libpcap) or on an in-process virtual
bus that feeds the trace. The same config tells the trace view how to decode
NM, PDU containers and SecOC (SP-023..SP-025). Built in PLAN v0.1.17.

Crate `radeau-restbus` holds the pure engine (config, frame templates,
scheduler, SecOC); `crates/radeau-engine/src/restbus.rs` adds the clock, the transmit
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

Signals, E2E and payload length (RB-018, RB-019) on `udp`, `someipEvent` and
each container PDU:

```json
"payloadLength": 12,
"signals": [
  { "name": "Speed", "byteOffset": 5, "byteLen": 2, "factor": 0.01, "unit": "m/s", "value": 12.5 },
  { "name": "Temp", "byteOffset": 7, "byteLen": 2, "encoding": "signed", "byteOrder": "little", "value": -40 },
  { "name": "Gear", "byteOffset": 9, "byteLen": 1, "valueTable": { "0": "Park", "3": "Drive" } },
  { "name": "Flags", "byteOffset": 10, "byteLen": 1, "bitPosition": 4, "bitLength": 2, "value": 2 }
],
"e2e": { "profile": "P06", "dataId": "0x1234", "headerOffset": 0 }
```

A signal is a container of `byteLen` (1–8) bytes at `byteOffset` read in
`byteOrder` (`big` default, `little`), optionally a bit field (`bitPosition`
= LSB index, `bitLength`), with `encoding` `unsigned` (default), `signed`,
`float` (4 or 8 bytes) or `bool`; physical = raw × `factor` + `offset`;
`min`/`max` narrow the range; `valueTable` maps raw values to labels;
`bitfield: [{mask, value, label}]` names flags. `value` is the physical
value sent. The payload is `payload` hex, zero-extended to `payloadLength`,
then every signal encoded over it; a message without signals sends its hex
unchanged. Signals named `E2E_*` belong to the E2E header and are not
encoded. `e2e` (Profile 6 only so far) puts the 5-byte header — CRC (2, BE),
Length (2, BE), Counter (1) — `headerOffset` bytes into the payload and
stamps it per send after counters and before SecOC. For a SOME/IP event the
protected data is the SOME/IP header from the request ID (client id, session
id, protocol and interface version, message type, return code) followed by
the payload, so Length = 8 + payload length and the CRC (CRC-16/CCITT-FALSE)
covers request ID .. return code, Length, Counter, the data after the header
and the Data ID (2, BE). For a `udp` payload or a container PDU the protected
data is the PDU itself. The counter starts at `counterStart` (default 0) and
wraps 0xFF → 0x00.

UdpNm layout (RB-021): `nidPosition` and `cbvPosition` are `"byte0"`,
`"byte1"` or `"off"` (AUTOSAR UdpNmPduNidPosition / UdpNmPduCbvPosition;
defaults byte 0 and byte 1). `nodeId` is required unless `nidPosition` is
`"off"`. User data follows the header bytes. `pnc: {offset, length, names?}`
marks the partial-network bytes (offset from the PDU start); each bit is a
signal `PNC_<n>` (n = byte index × 8 + bit) unless `names` renames it. The
named signals of a UdpNm message are `NodeId`, `ControlBitVector` (with its
flags) and the PNC bits. The adaptive extracts RadEAU imports carry no
UdpNm cluster, so the layout is this per-message config; the trace decodes
NM on each port with the layout configured for it (SP-023).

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
| RB-015 | Timing loop: sleep until shortly before the next deadline, then yield-spin; Windows raises the timer resolution to 1 ms while running; at most 5 ms between schedule checks so edits apply promptly | Must | Implemented | Bench measurement on Windows hardware pending (lateness counters report it). v0.1.63 Linux (`crates/radeau-headless/tests/restbus.rs` `rb_015_timing_loop_keeps_the_grid`, debug build, virtual bus): the 10 ms message 309–310 sends in 3.09 s, 0 missed, lateness mean 6–26 µs, max 0.2–1.8 ms. Stays Implemented: the 1 ms Windows timer resolution has never run (CI is Linux only) |
| RB-016 | Automation methods `restbus_load {path \| text \| example}`, `restbus_start {target}`, `restbus_stop`, `restbus_status`, `restbus_update {name, enabled?, cycleMs?, payload?, pdu?}`, `restbus_send {name}`, exposed by radeau-mcp | Must | Verified | MCP tool list matches; E2E through radeau-mcp pending a Windows run. v0.1.63 (`crates/radeau-headless/tests/restbus.rs` `rb_016_rest_bus_through_radeau_mcp`, radeau-headless through radeau-mcp): the six tools listed; example loaded, started on the virtual bus (its capture starts), 209 sends of the 10 ms message in 2 s, a cycle edit to 50 ms gives 24 sends in 1.22 s, a disabled message stops, `restbus_send` sends the on-demand one, stop ends the counts. The methods are the same on Windows; no Windows-only path |
| RB-018 | Messages built from signals: a `udp`, `someipEvent` or container-PDU payload is encoded from named physical values with their layout (byte offset, width, byte order, bit field), encoding and linear compu method (§1); values outside the range are refused with the range; messages without signals keep their raw hex | Must | Verified | Unit: big/little-endian, signed, float, bool and shared-byte bit fields encode and read back; a bound SOME/IP event sends the expected bytes; an unbound message sends its hex; a catalog-bound value decodes back through the catalog decoder |
| RB-019 | E2E Profile 6 stamping (§1): CRC-16/CCITT-FALSE, Length and Counter per send over request ID .. return code, Length, Counter, data and Data ID for SOME/IP events, over the PDU for `udp` and container PDUs; the counter wraps 0xFF → 0x00 | Must | Verified | Unit: CRC-16/CCITT-FALSE check value 0x29B1; the two Profile 6 reference vectors of the `autosar-e2e` crate (Data ID 0x1234, offset 0 and 8); 261 sends verify with the right Length and a wrapping counter; a wrong Data ID fails. A frame captured from a real device remains a field conformance check (no device here) |
| RB-020 | Live signal editing: `restbus_signals {name?}` lists layout, range, step, value, raw, label and value table per signal; `restbus_set_signal {name, signal, value, pdu?}` takes a physical number or a value-table label and applies on the next send; alive counters, SOME/IP session, E2E counter, SecOC freshness, schedule and statistics carry over; E2E header signals are read-only | Must | Verified | Unit: after edits the next frame carries the new values with session and E2E counter continuing; out-of-range values, unknown labels and `E2E_*` are refused |
| RB-021 | UdpNm layout (§1): node id and CBV at byte 0, byte 1 or off; named signals `NodeId`, `ControlBitVector` and `PNC_<n>`; the trace decodes each NM port with its configured layout | Must | Verified | Unit: CBV-at-0/no-node-id and CBV-at-0/node-id-at-1 PDUs send the expected bytes; editing PNC, CBV and NodeId changes the right bits; the trace names CBV correctly on a CBV-at-0 frame with no node id |
| RB-022 | `restbus_catalog_add {service, event, name?, node?, cycleMs?, dst?, srcPort?, enabled?}` binds a catalog (NCD) event to a new `someipEvent`: signals with the catalog layout, byte order and compu methods, payload length and Profile 6 E2E (data ID, header offset) from the catalog when present, interface version from the catalog (default 1); with no config loaded it starts one with a simulated node; added while running it sends at once; `restbus_export` returns the edited config as loadable JSON | Must | Verified | Unit: a catalog event added to a running engine sends and the trace decode returns the value set; duplicate names are refused; the export reloads with the edited values |
| RB-023 | Rest-bus page signal editor: a message with signals expands into one row per signal — slider plus numeric field (field authoritative, slider coarse, no value tooltip, no transitions; SRS_visual_ui §5.4), a Value table / Number choice where the signal has a value table, flag toggles for bitfields, layout and raw hex; E2E header signals read-only; **Add from catalog** picks a service and event of the loaded catalog with cycle and destination | Must | Verified | Unit: editor model (format, parse, range, slider bounds, value table, flags); desktop run on the virtual bus with screenshots. v0.1.63 desktop run (Linux debug build, Xvfb): a P06-protected SOME/IP event with Speed (×0.01 km/h), a Gear value table and a Lamps bitfield expanded into one row per signal; the E2E_CRC/Length/Counter rows read "stamped by E2E on every send" with no control; typing 88.8, picking Reverse from the value table and ticking High beam gave `restbus_signals` Speed 88.8 (0x22B0), Gear 1 Reverse, Lamps 0x03; an NM message's NodeId and CBV flag edits reached the payload (`05 10 …`); Add from catalog added CameraObjects.ObjectList, which then sent. Screenshots `/mnt/project-files/v0163-verify/2-…`, `3-…`, `4-…` |
| RB-024 | **Presets** (Simulation → Presets): the rest-bus as currently edited (messages, nodes, cycles, payloads, signal values, catalog-added messages) is saved under a name as a config file in the app config folder (`restbus-presets/<name>.json`); the page lists the presets with message and node counts and save time (a file that does not load is listed with its error), loads one (refused while running) and deletes one after a confirmation; a taken name is replaced only when asked. A loaded preset is the config restored at the next start (SRS_visual_ui VU-031) | Must | Verified | Unit (`settings.rs`): a catalog-built rest-bus with a sender, a destination, an edited signal and an edited cycle is saved, listed, loaded in a fresh state after a restart and sends the same frames byte for byte over 300 ms; bad names and a taken name are refused; a broken file is listed with its error |
| RB-025 | **Export**: the current rest-bus, as edited, is written to a file the user picks (Rest-bus page **Export…**, Presets page **Export current…**), loadable again with **Open config…** | Must | Verified | Unit: the export text is the one the presets round trip reloads (RB-024) and RB-022's export test. Running app (Linux, Xvfb, 2026-12-06): Export… through the native save dialog wrote a file byte-identical to `restbus_export {path}`; Open config… loaded it back (9 messages, edits kept) |
| RB-026 | **Add from catalog** has sender and destination fields: the sending station (one of the loaded config's nodes, or a new one by MAC, IP and optional name), the source port (blank = default), and the destination IP, port and MAC (required for a unicast IP); `restbus_catalog_add` takes `sender {mac, ip, name?}`, reusing the node with that IP, refusing an IP held by a node with another MAC, else adding a node (`Node_<ip>` by default); `restbus_status.nodes` lists the stations | Must | Verified | Unit: the sender MAC/IP, source port and destination MAC/IP/port are the frame's bytes after a restart; a second add from the same station reuses the node, a MAC clash on its IP is refused, a new IP adds `Node_10_0_0_9`; form checks for MAC, IPv4 and the unicast MAC rule |
| RB-027 | **Import preset**: a rest-bus JSON file anywhere on disk can be added to the presets list (Presets page **Import…**, `restbus_preset_import {path, name?}`), checked like a load; a bad file is refused with the config error and adds nothing | Must | Verified | Unit: import, list, load sends the same frames; bad file, missing file and bad name refused, nothing added. Running app (Linux, Xvfb, 2026-12-06): Import… through the native dialog added a preset; a file with an unknown message type was refused with the config error and added nothing; `restbus_preset_import` over MCP |
| RB-028 | Save and restore through a file without the UI: `restbus_export {path?}` writes the current rest-bus to `path` (loopback clients only) or returns the text as today; `restbus_load {path}` restores it | Must | Verified | Unit: export to a path, load it, same frames byte for byte. Running app over MCP (2026-12-06): `restbus_export {path}` of a running, live-edited rest-bus, then `restbus_load {path}`: 487 frames in 2 s, every field identical except the running counters (SOME/IP session, SecOC freshness and MAC, alive counter), which a load restarts; the server refuses `path` from a non-loopback client |
| RB-029 | A preset holds everything the rest-bus sends: live signal edits, enabled flags, cycles, catalog-added messages, senders; the target stays a setting, not part of the preset | Must | Verified | Unit: example + catalog message, enabled flags changed before and after a catalog add, cycle and signal edits, save, restart, load: same status and the same frames byte for byte. Running app (2026-12-06): preset saved from a live-edited rest-bus, app restarted, preset loaded: 487 of 487 frames byte-identical to a fresh load of the exported file |
| RB-017 | Simulation view → **Rest-bus** page: open a config or load the example, choose Virtual bus or a NIC, start/stop, a per-message table (enable, cycle, payload edit, sent, missed, lateness, errors, send once) refreshed at 2 Hz while visible; browser mode says honestly it needs the desktop app | Must | Verified | Unit: display helpers and the browser-mode honesty render; desktop E2E pending. v0.1.63 desktop run (Linux debug build, Xvfb, virtual bus): the page shows the loaded example, the target, Stop/Sending, and the per-message table (enable, cycle, payload, sent, missed, lateness, errors, send once); turning a message off and typing a cycle (applied on leaving the field) reached the core (`restbus_status`: `enabled:false`, `cycleMs:250`); the Sent cell changed 6 times in 3.45 s (2 Hz). Screenshot `/mnt/project-files/v0163-verify/1-restbus-page-running-on-virtual-bus.png`. v0.1.66 review: a cycle edit applied only when the field lost focus; cycle and payload now apply on Enter too, web unit `RestbusPage.render.test.tsx` |
| RB-030 | Relay stream: one TCP connection of records (magic, version, kind, seq, length, CRC-32 over header and body, body ≤ 9,280 bytes, 8 MiB for a config, 256 KiB for a capture batch); a corrupt record, an unknown kind or another protocol version is answered with an `Error` naming the cause and the connection is closed | Must | Verified | Unit: records round-trip and every single-bit flip is caught; a version-3 hello gets "protocol version 3 not supported (this side speaks 2)"; a second rest-bus client is refused at load |
| RB-031 | The relay runs the schedule on its own clock: RadEAU sends the config (live edits so far included) once, then edits; frames are never streamed, so link latency and jitter cannot bunch cyclic PDUs | Must | Verified | Integration: a 10 ms message arrives every 10 ms at the receiver with its counter advancing; manual (namespaces, 0–250 ms random delay on the PC–relay link): device-side intervals mean = cycle, σ ≤ 0.33 ms |
| RB-032 | UDP mode (default) needs no privilege: the UDP payload of each IPv4/UDP message goes out through ordinary sockets, one per configured source port (an unbindable port falls back to an ephemeral one with a warning); `--bind` picks the source address and multicast interface; VLAN tags and non-UDP messages are reported as warnings at start | Must | Verified | Unit: payload extracted through a VLAN tag and sent from an unprivileged socket; a raw frame is reported and refused |
| RB-033 | Raw mode (`--raw <interface>`) injects the whole frame as configured (MACs, 802.1Q tag, IPs) through the runtime-loaded libpcap/Npcap; on Linux it needs only `cap_net_raw`, and without it start fails with the setcap command to run | Must | Verified | Manual (Linux namespaces): VLAN 10 / PCP 3 frames with the configured MACs and IPs captured on the device side from an unprivileged relay holding only cap_net_raw; without it the readable refusal. v0.1.63 automated as `scripts/e2e-relay-raw.mjs` (root; own network and mount namespaces, veth pair): the relay as user `nobody` without the capability exits 1 naming `sudo setcap cap_net_raw+ep`; with only cap_net_raw (CapEff 0x2000) and RadEAU's `restbus_start {target: remote}` tcpdump on the far end saw 199 frames in ~2 s, MACs 02:00:00:00:00:21 → …:99, VLAN 10 PCP 3, 10.0.0.21:40000 → 10.0.0.99:30490, the alive counter +1 per frame. A real device remains pending |
| RB-034 | Errors come back: a refused load, start or stop is answered with an `Error` (code and message) that RadEAU shows; a failed live edit is counted and its message kept; per-message send errors appear in that message's counters | Must | Verified | Unit + integration: error bodies round-trip; a bad edit raises the relay error count with "no message named"; a non-UDP message in UDP mode shows its send error on its row |
| RB-035 | The relay stops sending when the session ends: connection closed, or no record for 5 s (RadEAU pings every second); one rest-bus client at a time (since v0.1.29 a capture client, CP-030, may hold the relay alongside it) | Must | Verified | Integration: no datagram after the client drops or falls silent; the next client gets the relay; a concurrent client's load is refused with Busy |
| RB-036 | Multicast (224.0.0.0/4 or a group MAC) and broadcast (255.255.255.255 or ff:ff:ff:ff:ff:ff) destinations are refused when the config loads, naming the messages, unless the relay runs with `--allow-multicast` / `--allow-broadcast` | Must | Verified | Unit + integration: each refused by default, each permitted only by its own flag; RadEAU's start fails with the refusal |
| RB-037 | Rest-bus target `remote {address}` in the app, automation and MCP, and **Remote relay** with an address field on the Rest-bus page: start connects, loads the effective config and starts the relay; edits (enable, cycle, payload, signal values) and one-shot sends are forwarded; adding a catalog event is refused while a relay run is active (the relay takes the config at start); status shows the relay's counters, mode, warnings, errors and a lost connection; final counters stay readable after stop | Must | Verified | Unit: the effective config re-parses to byte-identical frames; start/edit/send/stop through an in-process relay; a strict relay and a missing relay fail clearly; display helpers. Manual: app → relay → namespaces, screenshots in the PR |
| RB-038 | The relay listens on loopback (`127.0.0.1:47800`) by default and refuses another `--listen` address unless `--allow-remote-clients` is given | Must | Verified | Unit: argument parsing defaults and refusals |

## 3. Not yet

E2E profiles other than P06 (P01/P04/P05/P07: the catalog imports their
headers, the stamper does not write them yet), deriving the UdpNm layout from
a classic system description's UdpNm cluster, SOME/IP
request/response servers and method calls, SD find/subscribe handling
(subscribing as a client is the SD client, [SRS_sd_client.md](SRS_sd_client.md)),
SOME/IP-TP, a gPTP master, ARXML → rest-bus generation, Npcap send queues for
batch transmission, and hardware timestamped transmit (Vector, v0.1.10).
