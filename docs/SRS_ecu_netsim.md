# SRS — ECU Network Simulator (`ecu-netsim`)

**Scope:** The companion simulator — virtual network model, SOME/IP runtime,
service discovery, gPTP time synchronization, the sensor-fusion scenario, fault
injection, and the monitor/injection/control links — plus the Network-view
requirements that observe it. Wire formats: [SRS_protocols.md](SRS_protocols.md).
Product context: [PRD.md](../PRD.md) §7. ID prefixes: `SP-`, `SD-`, `PT-`,
`NS-`, `NV-`.

---

## 1. Purpose and shape

A standalone Rust binary in the same workspace, sharing the protocol codec
crates with the core (one codec, tested once). It simulates a small automotive
Ethernet network — a virtual switch, simulated ECUs with their own clocks,
SOME/IP service runtimes, service discovery, and gPTP — and serves a
monitor/inject link that RadEAU consumes as its default channel. It is
simultaneously the primary development data source, the permanent E2E/soak
fixture generator, and the demo.

CLI: `ecu-netsim --scenario <file> [--seed <n>] [--accelerated]
[--monitor-port 5560] [--control-port 5561]`. Loopback bind by default.

## 2. Network model

- **Virtual switch:** one port per node plus a monitor port; store-and-forward
  with configurable per-link latency and jitter; bounded per-port queues with
  drop counters. Frames on the virtual wire are **fully serialized Ethernet II**
  — dst/src MAC, optional 802.1Q tag, EtherType (0x0800 IPv4, 0x88F7 gPTP,
  0x0806 ARP) — with real IPv4/UDP headers and valid checksums, so RadEAU's
  decoders and any third-party dissector parse the same bytes.
- **Addressing:** locally administered MACs `02:52:41:44:00:xx`; IPv4
  `10.42.0.0/24`.
- **Scheduler:** a virtual event scheduler drives all behavior. Real-time pacing
  by default; an **accelerated deterministic mode** for tests runs the same event
  stream as fast as possible. One seeded RNG; behavior models never read the wall
  clock — determinism is a feature, not an accident.

## 3. SOME/IP runtime

Server and client runtimes per node: cyclic event publication with configurable
cycle time and jitter, request/response methods with a configurable processing
latency model, fire-and-forget, per-client session-id discipline (1→0xFFFF, wrap
to 1), correct message types and return codes per
[SRS_protocols.md](SRS_protocols.md). Events flow only to subscribed endpoints
(unicast eventgroups in v1).

## 4. Service discovery (SOME/IP-SD)

UDP port 30,490; configurable multicast group (default 224.244.224.245). SD
messages ride a standard SOME/IP header (Service 0xFFFF, Method 0x8100,
NOTIFICATION) with the SD payload: flags (reboot, unicast), entries
(FindService 0x00, OfferService 0x01 — StopOffer = TTL 0, SubscribeEventgroup
0x06, SubscribeEventgroupAck 0x07 — Nack = TTL 0), and options (IPv4 endpoint
0x04, IPv4 multicast 0x14).

Server lifecycle: initial delay (uniform in a configured window, default
10–100 ms) → repetition phase (base 30 ms, doubling, default 3 repeats) → main
phase cyclic offers (default 1 s). Default TTL 3 s; TTL bookkeeping marks
services down on expiry. Clients find on demand, subscribe on offer, renew
before TTL expiry, and surface Nacks. The reboot flag plus session-id
regression signals a node restart; learned state is discarded.

RadEAU's own SD model (Network view) is a **passive observer**: it derives
service and subscription state purely from observed traffic, never by
participating.

As shipped (v0.1.53): every scenario node offers its one service instance
(instance 1, eventgroup 1) on that lifecycle, the initial wait drawn from the
seed; fusion subscribes to the four sensor services and asks the lidar also
for eventgroup 2, which the lidar does not provide (the configured Nack);
dynamics subscribes to fusion. Subscribe is answered 1 ms after the offer,
Ack 1 ms after the Subscribe, and a service's events flow only while one
subscriber holds an unexpired Ack (events keep the scenario's broadcast
destination, so the gate is per service). Each node keeps one SD session
counter for all its SD messages; the reboot flag clears when it wraps. The
faults (§7) come from the control channel (NS-005), a scenario file's
timeline (NS-006) or the command line (`--fault VERB:NODE@SECONDS` with
`stop_offer`, `resume_offer`, `pause_node`, `resume_node`, `reboot_node`,
`clock_step`).
RadEAU's model (`sd_state`, the Protocols view's SOME/IP-SD page) keys
service instances by (service, instance, server IPv4) and subscriptions by
(service, instance, eventgroup, client IPv4); reboots are tracked per sender
and channel (multicast / unicast).

## 5. Time synchronization (gPTP / IEEE 802.1AS)

Layer-2 transport: EtherType 0x88F7 to the multicast address
01:80:C2:00:00:0E, domain 0. Two-step sync — Sync + Follow_Up at 125 ms default
interval — plus Pdelay_Req/Resp/Resp_Follow_Up at 1 s and Announce at 1 s. The
grandmaster is statically configured in v1 (BMCA in backlog).

Each simulated ECU has its own clock model: initial offset plus drift in ppm
(optionally a slow random walk). A simple servo (step on first sync, then
proportional rate correction) converges each node to the grandmaster; the
convergence trajectory is deliberately observable — offset-vs-time is a demo
chart. Nodes stamp their published sensor payloads with **PTP-corrected node
time**, so fusion latency is measurable end to end. Every frame crossing the
switch is stamped with switch time in ns; that stamp becomes the frame's
network timestamp (PRD §3.3).

## 6. Sensor-fusion scenario (default, checked in)

One seeded **ground-truth kinematic scene** (2-D constant-velocity objects with
process noise) shared by all sensor models. Each sensor observes the same scene
through its own field of view, noise, latency, and dropout model — so the same
physical object appears in camera, radar, and fused outputs, and plotting
`camera.obj0_x` against `radar.target0_x` against `fusion.track0_x` tells a true
story. All payloads are plottable numeric signals.

| ECU | IP | Service | Events / methods | Cycle |
|---|---|---|---|---|
| CameraECU | 10.42.0.11 | CameraObjects 0x1101 | ObjectList event (≤16 objects: x, y, vx, vy, class, confidence) | 33 ms |
| RadarECU | 10.42.0.12 | RadarTargets 0x1102 | TargetList event (≤32 targets: range, azimuth, range rate, RCS) | 50 ms |
| LidarECU | 10.42.0.13 | LidarClusters 0x1103 | ClusterList event (clusters: centroid, extent, point count) | 100 ms |
| VehicleDynECU | 10.42.0.14 | VehicleDynamics 0x1104 | Dynamics event (speed, yaw rate, ax, ay, wheel speeds) | 10 ms |
| FusionECU (gPTP GM) | 10.42.0.20 | FusedObjects 0x1201 | FusedTrackList event (tracks: id, x, y, vx, vy, quality, contributing-sensor mask) 50 ms; FusionStats event (input latencies, matched/unmatched counts) 1 s; SetFusionMode method (request/response) | — |
| LidarECU | 10.42.0.13 | LidarClusters 0x1103 | PointCloud event 0x8002 (scan counter, point count, max range; 5600 bytes) as **five SOME/IP-TP segments** of ≤ 1392 bytes on UDP 30501 (SP-033) | 200 ms |
| FusionECU | 10.42.0.20:30510 **TCP** | MapHorizon 0x1202 | HorizonSegment 0x8001 (segment id, speed limit, curvature, gradient; 600 bytes) 50 ms and HorizonGeometry 0x8002 (shape points, length; 3500 bytes) 1 s, to VehicleDynECU 10.42.0.14:40510: handshake at start, flushed every 100 ms in ≤ 1460-byte segments (two messages share one, the geometry spans three), a magic cookie first each second, the client ACKing every flush (SP-034) | 50 ms / 1 s |

**Classic profile (SP-036).** `--profile classic` adds a classic gateway ECU
(10.42.0.40, behind the dynamics port) that sends the four events of
`fixtures/arxml/classic-gateway-system.arxml` to the fusion ECU as SOME/IP
notifications whose payloads are I-signal I-PDUs: BodyStatus 0x2101 on UDP
30600 (DoorState 0x8001, 4 bytes little endian, 100 ms; LightState 0x8002,
3 bytes big endian, 200 ms) and PowertrainInfo 0x2102 on UDP 30601
(EngineData 0x8001, 8 bytes big endian, 20 ms; BatteryData 0x8005, 6 bytes
little endian, 100 ms). The signals are packed bit by bit from the AUTOSAR
start positions in `classic_traffic.rs`, not from the catalog, and follow
each event's message count, so the import is checked against an independent
encoder. No SD is sent for these services. The default profile sends none of
it.

**Fused signals follow the sensors (NS-008, v0.1.81).** The fusion ECU works
from the sensor events the switch delivered. Lead range is the radar's
nearest range measured from the rear axle (radar range + 3.6 m), lead speed
the radar's nearest speed. A sensor is stale 2.5 of its cycles after its last
event, so one lost event is ridden out. While the radar is stale the lead
coasts on its last speed for 0.5 s, then it is lost: range and speed read 0
until the radar delivers again. Each stale sensor takes a third off
`TrackCount` and `MatchedTracks` and 25 points off `QualityMean`. Nothing here
knows about the fault verbs: a stopped service, dropped or delayed events, a
paused node and a link flap all show because the events stay away or arrive
late. The other fused values, the tracks' motion included, stay synthetic.

The fusion model is deliberately simple and deterministic: PTP-time alignment,
nearest-neighbor association, alpha-beta filtering. It exists to generate
truthful, correlated traffic — not to advance the state of the art.

**Background traffic realism.** The live scenario also carries what a real
bench carries, on a fixed schedule so it stays deterministic under `--seed`:
each ECU in turn sends an ARP request for the fusion ECU and receives its
reply (one pair every 2 s, rotating through the nodes); LidarECU's traffic is
802.1Q-tagged (VLAN 10, PCP 5) and its ClusterList events use UDP port 30501
while its SD offers stay on 30490 — a tagged, off-port SOME/IP source;
FusionECU sends an ICMPv6 Router Solicitation (EtherType 0x86DD) every 5 s;
VehicleDynECU emits one 10-byte runt frame every 10 s; FusionECU sends, every
10 s (at 5 s), one notification on method 0x0003, an id without the event bit,
for the Trace's mismatch flag (SP-020). Together they make the
honest-classification path (SP-006..SP-008) observable in the default demo
and assertable by the E2E.

**Real-socket emission (`--udp-target <ip>`).** Besides the monitor link, the
simulator can transmit every SOME/IP and SD datagram it generates as a real
UDP datagram from a host socket to the given address (destination port = the
frame's UDP destination port, source port bound per ECU when free), so a live
capture backend can be verified on a laptop with no bench: capturing the
loopback device while `--udp-target 127.0.0.1` runs shows the same services
as real traffic (SRS_capture CP-012). Raw-Ethernet classes (gPTP, ARP, VLAN
tags, runts) cannot be sent from a host socket and are only on the monitor
link; the flag documents that limitation in its help text.

### CAN buses (CN-040)

Beside the Ethernet switch the simulator runs two CAN buses on the monitor
link: channel 0 classical (500 kbit/s, `fixtures/can/vehicle-chassis.dbc`) and
channel 1 CAN FD (`vehicle-powertrain-fd.dbc`). Every message with a cycle time
is sent on it, with values that depend on the time alone. The dynamics ECU is
the gateway: `VehicleDynamics.DynamicsState` carries what `VehicleMotion` last
carried. A pcap export stays one Ethernet interface.

## 7. Fault injection

Verbs, all via the control channel, all deterministic under seed + accelerated
mode: `stop_offer` / `resume_offer` (service), `drop_events` (service, count),
`delay_events` (service, ms, duration), `clock_step` (node, µs), `clock_drift`
(node, ppm), `reboot_node` (node — SD reboot flag observable), `pause_node` /
`resume_node`, `link_flap` (port, ms). Every verb exists so RadEAU can *show*
its consequence.

As shipped (v0.1.55): every verb, from any source, becomes one fault applied
at a simulated millisecond (the next one, from the control channel) by the
part of the simulator that owns it, in the accelerated and wall-clock modes
alike:

| Verb | Parameters | Effect on the monitor stream |
|---|---|---|
| `stop_offer` | `service` | An OfferService with TTL 0 at once; subscriptions end, no further event of the service |
| `resume_offer` | `service` | Offers again after a fresh seeded initial wait and the 30/60/120 ms repetitions; the clients subscribe, events flow after the Ack |
| `drop_events` | `service`, `count` (1–1,000,000) | The next `count` events of the service are lost at the switch (their session ids leave the gap); SOME/IP-TP segments are not counted |
| `delay_events` | `service`, `ms` (1–10,000), `duration_ms` | For the duration the service's events leave the switch `ms` late, payload (and PT-003 stamp) unchanged |
| `clock_step` | `node`, `us` (±1,000,000, not 0) | The node's clock jumps; its payload stamps and gPTP timestamps step, then the servo reconverges. Not fusion (the grandmaster) |
| `clock_drift` | `node`, `ppm` (±500, not 0) | The node's free-running frequency error changes; the offset wanders off until the servo retunes. Not fusion |
| `reboot_node` | `node` | SD restarts at session 1 with the reboot flag and a new initial wait; a fresh clock; subscriptions relearned |
| `pause_node` | `node` | The node falls silent: SD, events, gPTP and every other frame of its switch port |
| `resume_node` | `node` | The node continues: an offer at once, its clock disciplined again, events after the next Ack |
| `link_flap` | `port` (1–6 or name), `ms` (1–60,000) | Nothing enters the switch on the port for `ms`; the node's own state machines do not see the loss |
| `can_missing` | `message`, `duration_ms` | The CAN message is not sent for the duration (CN-040) |
| `can_stuck` | `message`, `duration_ms` | It keeps its cycle and repeats the data it last carried |
| `can_cycle` | `message`, `ms` (1–60,000), `duration_ms` | It is sent every `ms` instead of its DBC cycle time |
| `can_error_burst` | `channel` (0 or 1), `count` (1–10,000) | `count` error frames on the channel, one a millisecond |

`service` is an id (`4354`, `"0x1102"`), a service name (`RadarTargets`) or
the node's name; `node` is `camera`, `radar`, `lidar`, `dynamics` or
`fusion`; `port` 6 is the DoIP tester. Unknown or missing parameters are
refused with the field named (`count: required for drop_events`).

## 8. Monitor, injection, and control links

- **Monitor / inject data plane (TCP 5560):** version-checked handshake, then
  length-prefixed binary records: `{u32 length, u64 switch-time ns, u16 port id,
  u8 direction, u8 bus kind, u8 channel, raw frame bytes}` (link version 2,
  CN-001; a CAN frame is a link type 227 record on port 8, bus kind 1). The outbound queue is bounded; overflow emits
  an explicit **gap record** (dropped count + time span) — RadEAU renders a
  capture-gap marker, never silently missing data. Injection uses the same
  connection with framed inject records; injected frames enter the switch as a
  tagged port and are routed like any node's traffic. As shipped (v0.1.66,
  SRS_automation AU-034): inject records use the monitor record layout (gap
  and control records and frames under 14 bytes are skipped, a length over
  64 KiB ends the reader); the frame enters on port 7 and reaches every
  monitor client, the sender included; injected frames are never sent to
  `--udp-target`.
- **Control channel (JSON-RPC, TCP 5561):** scenario lifecycle (load / start /
  stop / status), node and service listing, fault verbs (§7). Same header and
  security discipline as the automation surface (PRD §8.1): loopback default;
  external bind requires token + allowlist or startup rejection.
  As shipped (v0.1.55): JSON-RPC 2.0, one request per line, on
  127.0.0.1:5561 (`--control-port N|off`): `scenario_status` (scenario name,
  version, seed, simulated time, faults applied and still scheduled, switch
  fault counters), `nodes_list` (port, IP, MAC, service, running or paused,
  gPTP role and the clock's true offset), `services_list` (offering, events
  flowing, subscribers, cycle, events left to drop, current delay) and the
  verbs of §7. `--control-bind` other than loopback needs `--control-token`
  (16+ characters) and `--control-allow IP[,IP...]` or the simulator refuses
  to start; peers outside loopback and the allowlist are closed; with a
  token, calls before `authenticate` are refused and three wrong tokens
  close the connection. A control port already in use leaves the simulator
  running without the channel (a second simulator), said on stderr. Scenario
  load / start / stop stay on the command line in v1.

## 8a. Scenario file (NS-006)

As shipped (v0.1.55): `--scenario PATH` loads a YAML file (read with
`serde_yaml_ng`); without it the simulator uses the checked-in
`fixtures/scenarios/sensor-fusion.yaml`, built into the binary. Version 1
holds `version: 1`, `name`, `seed` (`--seed` overrides it), the five
`nodes` (each once: `name`, `port`, `ip`, `service`, `service_name`,
`cycle_ms`) and an optional `faults` timeline (`at` seconds, `verb` and the
verb's parameters exactly as on the control channel; `--fault` adds to it).
The topology is fixed in version 1: port, address, service id and name must
match the built-in sensor-fusion network and a different value is an error
naming the expected one; the event cycles (1–60,000 ms), the seed and the
fault timeline are the file's. Every error names its field —
`nodes[3].cycle_ms: must be 1..=60000, got 0`,
`faults[0].count: required for drop_events`,
`nodes[1].ip: 10.42.0.99 differs from the radar node's 10.42.0.12` — and
YAML syntax errors their line and column; the simulator exits with status 2.

## 9. Requirements

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| SP-001 | Encode/decode the full SOME/IP header exactly; Length covers Request ID through payload end | Must | Verified | Round-trip and byte-exact header vectors are checked; malformed/truncated lengths return bounded errors, never a panic |
| SP-002 | Message-type semantics: 0x00/0x01/0x02/0x80/0x81; event method ids carry the high bit | Must | Superseded (by SP-019, SP-020) | Type/id inconsistencies are flagged in Trace, not dropped |
| SP-003 | Simulator SOME/IP session ids increment 1→0xFFFF per ECU stream and wrap to 1; 0 is skipped | Must | Verified | Unit coverage proves wrap behavior; monitor generation uses the same helper for events and SD offers |
| SP-004 | Payload decode against the catalog: big-endian default with per-service override, base types at fixed offsets, MSB0 bit slices, physical = raw × factor + offset in f64 | Must | Superseded (by SP-021, SP-022) | Core and UI decoders agree bit-for-bit on the shared vector corpus (floats, signed widths, bit slices, byte straddles) |
| SP-005 | Payload shorter than a field's extent → signal missing; never partial, never panic | Must | Verified | Truncated vectors decode with the field absent; decoded emitted payloads remain finite |
| SP-006 | Classification never drops: every delivered frame gets exactly one protocol class (SOME/IP, SD, gPTP, ARP, UDP, TCP, ICMP, IPv6, IPv4, Other, Malformed) and is retained for dissection | Must | Verified | Mixed fixtures and runt frames render one Trace row per frame with the expected class |
| SP-007 | 802.1Q / 802.1ad tags are peeled (one or two); outer VLAN id carried, inner EtherType classified; dissection shows the tag layer with correct downstream offsets | Must | Verified | Tagged and double-tagged vectors retain the outer VLAN id and classify/dissect against the inner EtherType offsets |
| SP-008 | SOME/IP is recognized by header plausibility on any UDP port; 30490 is a fast path, never a gate | Must | Verified | Events on a non-30490 port classify as SOME/IP; a random 16-byte UDP payload does not |
| SP-009 | Direction is relative to RadEAU's host: Rx observed, Tx originated by RadEAU, unknown when the source cannot say — never guessed | Must | Verified | Simulator frames render Rx; a source without direction metadata renders "—" |
| SP-010 | Capture statistics (received, emitted, accumulator drops, gaps, malformed, kernel drops, per-class counts) are emitted at 1 Hz and at stop, and rendered in the UI | Must | Verified | A forced accumulator overflow shows a non-zero drop count in the Trace chip and the Network connection panel |
| SP-011 | DoIP header and payload codec per ISO 13400-2 (SRS_protocols §6): version / inverse-version validation, the listed payload types decoded, length sanity cap, bounded and panic-free | Must | Verified | Checked-in vectors for every listed payload type round-trip; a mismatched inverse version dissects as malformed, never panics |
| SP-012 | DoIP classification on UDP 13400 and boundary-aligned TCP 13400; identity columns carry logical addresses and the UDS SID; mid-stream TCP segments stay honest `TCP` | Must | Verified | Simulator discovery and diagnostic frames render as `DoIP` rows with named payload types; a TCP segment without a DoIP header renders as `TCP` |
| SP-013 | UDS sub-layer for 0x8001 messages: SID name, positive / negative response mapping with NRC names, sub-function and DID where applicable | Must | Verified | TesterPresent and ReadDataByIdentifier dissections show the named SID, sub-function / DID and the response pairing |
| SP-014 | The simulator carries a deterministic diagnostic session (announcements, routing activation, TesterPresent, ReadDataByIdentifier VIN) so DoIP is observable in the default demo and assertable by the E2E | Must | Verified | The E2E finds DoIP rows for discovery and diagnostic types within 15 s of a seeded run |
| SP-015 | IPv6 extension-header walk with transport dispatch identical to IPv4 (UDP/TCP application classes, SOME/IP and DoIP over IPv6); ICMPv6 and ICMPv4 rows name their types; IGMP and SCTP classified | Must | Verified | Fixtures for RS/RA/NS/NA, MLD, echo, a SOME/IP datagram over IPv6, a fragmented IPv6 packet, IGMPv3 and SCTP INIT render with the expected class, name and layer fields |
| SP-016 | UDP application classes (DHCPv4/v6, DNS/mDNS/LLMNR, NTP, SSDP, PTP over UDP, TFTP, SNMP) classified by port with a format check and dissected per SRS_protocols §7 | Must | Verified | One fixture per class round-trips; a random payload on each port stays `UDP`; DNS name compression and SNMP BER are bounded (random-prefix no-panic sweep) |
| SP-017 | L2 classes (LLDP, AVTP, MACsec, EAPOL) classified by EtherType and dissected (TLVs, AVTP subtypes, SecTAG, EAPOL-Key) | Must | Verified | One fixture per class; LLDP TLV walk stops at End-of-LLDPDU or truncation with a named partial layer |
| SP-018 | TCP application classes (HTTP request/status lines + headers, TLS record/handshake with SNI and ALPN, SSH banner) classified by port or by content signature, never by port alone for HTTP/TLS | Must | Verified | ClientHello with SNI, a GET with Host, an SSH banner render; a TCP segment with random bytes on port 443 stays `TCP` |
| SP-019 | Message-type semantics as shipped: 0x00/0x01/0x02/0x80/0x81 are preserved in the Trace type columns; simulator event method ids carry the high bit | Must | Verified | Known message types map to stable Trace type codes; generated event frames carry high-bit method ids |
| SP-020 | Type/method-id inconsistencies (an event type without the method high bit, or a request type with it) are flagged in Trace, not dropped | Must | Verified | A crafted inconsistent frame renders with a visible flag and stays in the trace |
| SP-021 | Whole-byte payload decode against the catalog: big-endian base types at fixed offsets; physical = raw × factor + offset in f64 | Must | Verified | Catalog and simulator tests cover signed and float vectors plus the sensor-fusion catalog payload decode |
| SP-022 | Per-service byte-order override and MSB0 bit slices in payload decode, core and UI decoders bit-identical. Bit slices: byte offset + bit offset + width, MSB0 for big endian and LSB0 (Intel) for little endian, straddling up to 8 bytes; an extract declares them as integer base types of 1–63 bits, packed in order (plan v0.1.57). Byte order: transformation props mapped onto the event win over props mapped onto the service interface or deployment, which win over the big-endian default | Must | Verified | Core decoder (`decode` and `decode_scaled`) agrees bit-for-bit on the shared vector corpus `fixtures/decode-vectors.json` (bit slices, byte straddles, little-endian override, sign boundaries, truncation); the UI no longer decodes payloads (GR-009), so the core is the only decoder. Unit: synthetic adaptive extract with MSB0 and Intel slices and a per-service override decodes to hand-computed values; the rest-bus encodes the bound slices to the same bytes |
| SP-023 | AUTOSAR UdpNm on the UDP ports a loaded rest-bus config names: source node id, control bit vector with named bits, user data | Should | Verified | Unit: the example rest-bus NM frame dissects as node 0x21, CBV 0x10 (Active Wakeup); without the config it stays data |
| SP-024 | SoAd PDU containers (id 4 + length 4 + data, repeated, tiling the datagram exactly) on the ports a loaded rest-bus config names: one layer per PDU | Should | Verified | Unit: container tiling, rejection of a non-tiling datagram; the example container dissects as two PDUs |
| SP-025 | SecOC on container PDUs, SOME/IP event payloads and UDP ports a loaded rest-bus config declares: authentic PDU, truncated freshness and MAC split out, MAC verified with the configured key (freshness reconstructed from the last verified value, else searched over 1,024 windows) | Should | Verified | Unit: every SecOC PDU of the example verifies; a corrupted byte reports MAC FAILED |
| SP-026 | Every SOME/IP header field is shown with names: method vs event, protocol and interface version, message type and return code names | Must | Verified | Unit: an ERROR with E_UNKNOWN_METHOD renders both names |
| SP-027 | Adaptive extracts: C++ implementation data types (structures, fixed arrays, type-reference chains) become signals at their SOME/IP serialized offsets, named by element path; variable-size members end the fixed layout with a warning; event ids carry the notification bit (field ids from the NOTIFIER) | Must | Verified | Unit: the adaptive fixture lays out nested struct/array leaves at hand-computed offsets with zero error diagnostics; a cyclic type reference stops with an error |
| SP-028 | Compu methods: identical, linear (single or first scale), rational of degree ≤ 1, text table, scale-linear-and-text-table and bitfield text table; unsupported categories keep raw values with a warning | Must | Verified | Unit: the adaptive fixture's linear, text-table and bitfield signals decode to scaled values and labels |
| SP-029 | Per-event SOME/IP serialization from the mapped SOME/IP transformation props: byte order and struct length fields | Must | Verified | Unit: a little-endian mapped event decodes little endian; a 2-byte struct length field shifts the layout |
| SP-030 | Per-event E2E protection (profile P04–P07, data id, transformer offset, header offset/length) kept in the catalog; the header becomes leading E2E_* signals and the event's payload length covers header and data | Must | Verified | Unit: P04 and P06 events of the adaptive fixture expose their settings and header signals; a P05 header at offset 96 lands at payload byte 4 |
| SP-031 | Catalog decode honours each signal's byte order and labels bitfield values | Must | Verified | Unit: little-endian and bitfield vectors from the adaptive fixture |
| SP-032 | A C++ fixed-width type (`uint8_t`…`uint64_t`, `int8_t`…`int64_t`, optionally `std::`; also `bool`, `float`, `double`) declared without a base type, or referenced but not declared in the file, takes its size and sign from its name; an exact path to a declared type still wins | Must | Verified | Unit: `adaptive-fixed-width.arxml` (adaptive-r19 with no SW-BASE-TYPE, three std types declared without base type and two only referenced) imports with no errors and the same signals, offsets, sizes and signs as adaptive-r19; name table test |
| SP-033 | SOME/IP-TP (message type with the TP flag 0x20): segments are reassembled per (addresses, ports, service, method, client, session) from the TP header (offset in 16-byte units, More flag); each segment row names its offset and More flag; the last segment's detail carries the reassembled message and signals decode from it; bounds 1 MiB per message, 64 open reassemblies (LRU), 2 s timeout; gaps, overlaps and timeouts are counted and never decoded (plan v0.1.52) | Must | Verified | Unit: in-order, out-of-order, duplicate, gap and timeout vectors; a 5-segment event decodes the same signals as the unsegmented one; ecu-netsim emits one TP event so the running app shows it |
| SP-034 | SOME/IP over TCP: messages are read from each TCP connection's reassembled byte stream (the bounded reassembly of DG-049), several per segment or one split over segments; magic cookies are recognised and skipped; a segment starting on a message boundary classifies as SOME/IP, a mid-message segment stays `TCP` with a note naming the message it continues; signals decode from TCP events like UDP ones (plan v0.1.52) | Must | Verified | Unit: two messages in one segment, one message over three segments, a retransmission, a magic cookie; ecu-netsim TCP event stream plotted in the running app |
| SP-035 | Variable-size members no longer end the layout: a `VECTOR` / variable `ARRAY` with its array length field, a `STRING` with its length field (and BOM) and dynamic-length structs are laid out per message at decode time using the length-field sizes of the SOME/IP transformation props (default 4 bytes); members after them decode at their per-message offset; elements beyond 64 are not expanded (info); a length field pointing past the payload makes the rest missing, never partial (plan v0.1.57) | Must | Verified | Unit: synthetic adaptive extract with a vector of structs then a scalar, a UTF-8 string and an empty vector; decoded values at the shifted offsets; `layoutComplete: true`; also: a vector of structs that each hold a string (walked per element), a length past the payload (the rest missing), a dynamic struct passed by its length field, signal_samples over JSON-RPC on a synthetic recording |
| SP-036 | Classic-platform System Description ingest: a SoAd PDU route (`SOCKET-CONNECTION-IPDU-IDENTIFIER` in a `SOCKET-CONNECTION-BUNDLE`, or `SO-CON-I-PDU-IDENTIFIER` in a `SOCKET-CONNECTION-IPDU-IDENTIFIER-SET`) whose `HEADER-ID` is the SOME/IP message id leads through its `PDU-TRIGGERING` to an `I-SIGNAL-I-PDU`, which becomes one event (or a method without the event bit) of the same catalog model; each `I-SIGNAL-TO-I-PDU-MAPPING` becomes a signal from `START-POSITION` (LSB of a little-endian, MSB of a big-endian signal), `PACKING-BYTE-ORDER` and the I-signal's `LENGTH`, with sign/float/boolean from its base type and the compu method and unit of its network representation or system signal; names, instance ids, versions, event groups and endpoints come from `PROVIDED-SOMEIP-SERVICE-INSTANCE` → `SOMEIP-SERVICE-INTERFACE-DEPLOYMENT` (in a `SERVICE-INSTANCE-COLLECTION-SET`) or the R4.0–4.4 `PROVIDED-` / `CONSUMED-SERVICE-INSTANCE` of an `APPLICATION-ENDPOINT` (event groups and endpoints as one info diagnostic per service); constructs not read (secured / container PDUs, transformer-serialized I-signals, signals over 64 bits, unrouted I-PDUs, SD routes, signal groups) are diagnosed per element; a file holding both flavours imports both (plan v0.1.58) | Should | Verified | Unit: `classic-gateway-system.arxml` (synthetic, two services, four events, packed signals in both byte orders) imports with the expected ids, offsets, bit slices and scaling and no error; hand-packed PDUs decode to hand-computed values; adaptive-r19 plus the classic package imports both; unreadable mappings diagnosed one by one; ecu-netsim `--profile classic` traffic (packed independently of the importer) decodes to its documented values; over JSON-RPC `catalog_import`, `catalog_status`, `signal_samples` and `trace_frame` on live netsim traffic agree with an independent decode |
| SP-037 | Signal-based serialization of adaptive SOME/IP events: a `SOMEIP-EVENT-DEPLOYMENT`, or a field deployment's `NOTIFIER`, whose `SERIALIZER` is `SIGNAL-BASED` (R22-11+) is laid out from the `I-SIGNAL-I-PDU` its data elements are mapped to, not from its data type: a `SERVICE-INSTANCE-TO-SIGNAL-MAPPING` naming an instance of the deployment maps each element (`DATA-PROTOTYPE-IN-SERVICE-INTERFACE-REF`, as a `DATA-PROTOTYPE-IREF` or `ELEMENT-IN-IMPL-DATATYPE`) through a `SIGNAL-BASED-EVENT-ELEMENT-TO-I-SIGNAL-TRIGGERING-MAPPING` (or `SIGNAL-BASED-FIELD-TO-I-SIGNAL-TRIGGERING-MAPPING`, `NOTIFIER-SIGNAL-TRIGGERING-REF`) to an `I-SIGNAL-TRIGGERING` and its I-signal; the PDU placing those I-signals is the payload, laid out as SP-036 (start position, length, packing byte order, base type sign/float/boolean, compu method and unit of the I-signal or its system signal); a mapped signal is named by its element path inside the event (`Climate.Temp`, the event's name when the whole event is one signal), other PDU signals by their I-signal; the event reports the PDU (`pdu` in the catalog and `catalog_status`/`catalog_signals`); a signal-based event without mapping or PDU is listed with no signals and a warning, never with a guessed SOME/IP layout; a mapping without the explicit `SERIALIZER` changes nothing (signal-to-service translation); E2E props on a signal-based event are warned and not applied (plan v0.1.74) | Should | Verified | Unit: `adaptive-signal-based.arxml` (synthetic, hand-written from the AUTOSAR schema) imports the signal-based event with the expected names, offsets, bit slices and scaling next to a SOME/IP-serialized event; a hand-packed payload decodes to hand-computed values; 500 random payloads packed by an independent Intel/Motorola bit packer decode to their raw values (signed included); without `SERIALIZER`, or with the mapping on another deployment's instance, nothing changes; broken triggerings are diagnosed per element; running app: the fixture loaded with `catalog_import` and a pcap of the event opened with `replay_open` decode the same values in `trace_frame`, `signal_samples` and the Trace detail |
| SP-038 | Several ARXML files picked or dropped together import as one description, references resolving across files, and come back together at the next start; one file may be 256 MiB and a set 512 MiB | Must | Verified | Cargo `files_imported_together_resolve_across_each_other_sp_038`; two files imported and restored in the running app |
| SP-039 | A description that yields no service is refused in plain words: a CAN description is told to use its DBC, others that a split delivery is selected together | Must | Verified | Cargo `a_can_description_is_refused_in_plain_words_sp_039` |
| SP-040 | A packet carrying several SOME/IP messages keeps one Trace row, which says `+n more`; each message counts in message statistics and matches filters by its own service, method and type (`trace_query` rows list them under `also`) | Must | Verified | Cargo `bundled_someip_messages_are_each_matched_and_counted_sp_040`; checked in the running app |
| SD-001 | Server lifecycle: initial delay → doubling repetition → cyclic main phase; StopOffer via TTL 0 | Must | Superseded (by SD-006, SD-007) | Offer cadence on the monitor stream matches configured phases within jitter bounds |
| SD-002 | TTL bookkeeping: no re-offer within TTL → service down | Must | Verified | Killing a node marks its services down within TTL + one cycle in the SD monitor (Protocols view, NV-002) — cargo `killed_or_stop_offered_node_is_down_within_ttl_plus_one_cycle_sd_002` (netsim `--fault pause_node` / `stop_offer` fed to RadEAU's `sd_state` model) and `sd_state` unit tests; running-app check v0.1.53 |
| SD-003 | Subscribe / Ack handshake precedes event flow; Nack surfaces as an error state | Must | Verified | No event frames toward a subscriber precede its Ack on the monitor stream — cargo `no_event_precedes_the_subscribe_ack_sd_003`, `events_stop_with_the_subscription_or_the_offer_sd_003`; the configured bad eventgroup (fusion → lidar eventgroup 2) is Nacked and shown `nacked` |
| SD-004 | Reboot detection (flag + session-id regression) discards learned state | Must | Verified | `reboot_node` → offers and subscriptions relearned; no stale subscription edges — cargo `reboot_is_detected_and_state_relearnt_sd_004` (netsim `--fault reboot_node:lidar@6`) and `reboot_by_flag_and_session_regression_sd_004` |
| SD-005 | RadEAU's SD model is derived passively from observed traffic only | Must | Verified | Network view converges to identical state whether RadEAU attached before or after scenario start (within one TTL) — cargo `late_attach_converges_to_the_same_state_sd_005` (netsim stream, attached at 0 s vs 4 s) and `late_attach_converges_sd_005` |
| SD-006 | Shipped SD server traffic: cyclic OfferService every 1 s with TTL 3; the shared SD codec preserves StopOffer as OfferService with TTL 0 | Must | Verified | Simulator tests assert the cyclic monitor cadence; codec vectors assert TTL 0 StopOffer preservation |
| SD-007 | SD server initial-wait and doubling-repetition phases before the cyclic main phase | Must | Verified | Offer cadence on the monitor stream matches the configured phases within jitter bounds — cargo `offer_and_find_cadence_follows_the_configured_phases_sd_006_sd_007`: seeded initial wait 10–100 ms, repetitions 30/60/120 ms, cyclic 1 s, TTL 3; clients Find on the same cadence until offered |
| SD-008 | Trace shows the SD flags (reboot, unicast), every entry type (Find, Offer/StopOffer, Subscribe/StopSubscribe, SubscribeAck/Nack) with its option runs, and every option (IPv4/IPv6 endpoint, multicast and SD endpoint, configuration, load balancing) | Must | Verified | Unit: an offer + subscribe-ack with an IPv4 endpoint option renders both entries and the endpoint at its byte offset |
| PT-001 | Two-step gPTP: Sync/Follow_Up 125 ms, Pdelay 1 s, Announce 1 s, EtherType 0x88F7, domain 0, static GM | Must | Superseded (by PT-005, PT-006) | Cadence and field contents match checked-in vectors; correction fields consumed |
| PT-002 | Per-node clock model (offset, drift ppm) converges through the servo | Must | Verified | 500 µs initial offset + 50 ppm drift converges below 5 µs within 30 simulated seconds (seeded, accelerated) — cargo `offset_500us_with_50ppm_drift_converges_below_5us_within_30s_pt_002` (±500 µs × ±50 ppm on four nodes, seeds 1/7/42: last sample outside ±5 µs at 8.8–9.1 s; RadEAU's wire-derived offset agrees) and `seeded_default_clocks_converge_within_30s_pt_002` (seeds 1–20: 8.5–9.1 s). PI servo on every Sync/Follow_Up (KP 0.1, KI 0.005 per 125 ms), plan v0.1.54 |
| PT-003 | Sensor payload timestamps use PTP-corrected node time | Must | Verified | Post-convergence, payload-stamp-derived input latency is stable within the configured jitter bounds — cargo `payload_stamp_latency_is_stable_after_convergence_pt_003`: the last 8 bytes of every sensor event carry the sample time (u64 ns) in the node's disciplined clock; after 30 s switch time − stamp stays within the node's configured latency ± 20 µs jitter (+ the 5 µs bound), at the start it is off by the clock's offset (plan v0.1.54) |
| PT-004 | Every monitored frame carries a switch-time ns stamp; recordings persist it; replay preserves it | Must | Superseded (by PT-007, PT-008) | Recording lines include the stamp; a replayed session shows identical network timestamps |
| PT-005 | Direct-Ethernet two-step gPTP Sync/Follow_Up every 125 ms (EtherType 0x88F7, domain 0, static GM); codec support for Pdelay and Announce headers | Must | Verified | Simulator tests assert the Sync/Follow_Up cadence; codec vectors cover Sync, Follow_Up, Pdelay and Announce headers |
| PT-006 | Simulator Pdelay (1 s) and Announce (1 s) cadence on Ethernet with correction fields consumed | Must | Verified | Cadence and field contents match checked-in vectors; correction fields consumed — cargo `pdelay_and_announce_cadence_and_fields_match_the_vectors_pt_006` (Pdelay both ways on every link each second, Announce each second, byte-exact Announce and Pdelay_Req frames), `correction_fields_are_consumed_pt_006` (preciseOrigin + correction = the Sync's switch time; node and RadEAU path delays within 20 ns of the true delay, which ignoring the PHY-latency corrections misses by ≥ 80 ns) and the codec vectors `pdelay_resp_follow_up_vector_is_byte_exact_pt_006`, `full_messages_round_trip_with_their_lengths_pt_006` (plan v0.1.54) |
| PT-007 | Simulator monitor records carry a switch-time ns stamp; the accelerated pcap export persists epoch + switch time | Must | Verified | Unit coverage checks serialized monitor record timestamps and generated pcap timestamps |
| PT-008 | RadEAU recordings persist the network (switch) timestamp and replay preserves it | Must | Verified | A recorded then replayed session shows identical network timestamps (PLAN v0.1.14) |
| PT-009 | Trace shows gPTP message bodies (Announce priorities, clock quality, grandmaster, steps removed; Pdelay timestamps and requesting port; log message interval) and TLVs: 802.1AS Follow_Up information (rate ratio, GM time base, phase and frequency change), path trace, unknown TLVs as data | Must | Verified | Unit: a Follow_Up TLV with a 2^21 rate offset renders ratio 1.000000954; Announce renders the grandmaster identity |
| PT-010 | AUTOSAR Time Synchronization over Ethernet: the AUTOSAR TLV (organization 0x1A75FB) after the 802.1AS TLV is decoded with its sub-TLVs per PRS_TimeSyncProtocol — Time Secured (CRC_Time_Flags coverage), Status (SyncToGTM / SyncToSubDomain), UserData, OFS (offset time domain), each secured or not, and Time Authenticated | Should | Verified | Unit: a Follow_Up with four sub-TLVs renders each with its fields and byte offsets |
| PT-011 | A PTP-over-UDP row names its message type and domain, in the app and in `trace_query` | Must | Verified | Cargo `ptp_over_udp_rows_name_the_domain_pt_011` |
| NS-001 | Shipped simulator SOME/IP events, SD offers, and background IPv4/UDP traffic are serialized as Ethernet II / IPv4 / UDP with valid checksums | Must | Verified | Monitor and accelerated-pcap tests reparse generated frames and assert IPv4, UDP, and TCP checksums are valid |
| NS-002 | Determinism: same seed in accelerated pcap/export mode → byte-identical monitor stream | Must | Verified | Two accelerated exports with the same seed compare equal and records are monotonic in switch time |
| NS-003 | Monitor-client queues are bounded; overflow emits explicit gap records instead of silently losing frames | Must | Verified | A forced full writer queue test produces a gap record with the dropped count and time span |
| NS-004 | Real-time pacing accuracy at default scenario rates | Should | Verified | Event jitter ≤ ±2 ms p99 over 60 s on a development laptop. v0.1.63 (`real_time_pacing_jitter_within_2_ms_p99_ns_004`, `NETSIM_PACING_S=60`, cloud container, 4 cores, debug build): interval deviation from the cycle p99 1.03–1.13 ms per node (camera 33 ms 1,848 events, radar 50 ms, lidar 100 ms, dynamics 10 ms 6,093 events, fusion 50 ms), max 2.9–4.3 ms, grid drift ≤ 0.73 ms over the minute. A timing test, run alone (`-- --ignored`): among the workspace's parallel tests the same loop measured p99 3.4 ms |
| NS-005 | Every fault verb (§7) is exposed on the control channel with an observable effect | Must | Verified | One E2E per verb asserts its consequence on the monitor stream or Network view — cargo `stop_offer_verb_ns_005`, `resume_offer_verb_ns_005`, `drop_events_verb_ns_005`, `delay_events_verb_ns_005`, `clock_step_verb_ns_005`, `clock_drift_verb_ns_005`, `reboot_node_verb_ns_005`, `pause_node_verb_ns_005`, `resume_node_verb_ns_005`, `link_flap_verb_ns_005` (each fault built by the channel's own parser and landed in a seeded accelerated stream: StopOffer then no events; offers and events back; exactly `count` events missing; events `ms` late; stamp step then reconvergence; offset excursion then reconvergence; session 1 + reboot flag; port silent; offer at once and events back; port gap), `control_channel_drives_the_live_simulator_ns_005` (TCP 5561 on the wall-clock simulator: listings, StopOffer seen on the monitor link, no event after, resume, field-named errors), `verb_parameters_are_checked_ns_005`, `control_bind_and_token_discipline_ns_005`; running-app check v0.1.55 (SD monitor) |
| NS-006 | Scenario config is versioned, seeded YAML validated with precise errors | Must | Verified | Invalid configs are rejected with field-level messages; the default scenario is checked in and referenced by E2E — cargo `invalid_scenarios_name_the_field_ns_006` (15 invalid files, each refused with its field: version, name, seed, node name, IP, cycle, unknown field, fault parameter, verb, `at`, a missing and a duplicate node, YAML syntax with its line), `checked_in_scenario_is_the_default_ns_006` (`fixtures/scenarios/sensor-fusion.yaml` is the built-in default; its example timeline, one fault per verb, parses), `scenario_file_drives_the_simulation_ns_006` (seed, a 20 ms cycle and a stop_offer from the file shape the stream; the same as seed and fault from the command line) |
| NS-007 | The monitor link's handshake names the control channel's port (`controlPort`) when the channel listens on 127.0.0.1 without a token; otherwise the field is absent. The link version stays 1: older clients ignore it, and older simulators connect without it | Must | Verified | Cargo `control_channel_drives_the_live_simulator_ns_005` (the port in the handshake is the bound one), `control_bind_and_token_discipline_ns_005` (none with a token), `handshake_accepts_pinned_contract` (with and without the field) |
| NS-008 | The fused lead range and speed come from the radar events delivered to the fusion ECU; without them the lead coasts for 0.5 s and is then lost (0), and it returns with the radar. Each sensor that stops delivering lowers the track count and quality (§6) | Should | Verified | Cargo `fused_lead_follows_the_radar_ns_008` and `sensor_faults_reach_the_fused_signals_ns_008` (`stop_offer`, `pause_node`, `link_flap` and `drop_events` on the radar; one lost event and a camera fault leave the lead alone). Desktop app on Linux (2026-12-22): with the Try demo plots, `stop_offer` on RadarTargets made LeadRange coast and then read 0 about 0.6 s later; `resume_offer` brought it back 3.6 m above NearestRange |
| NV-001 | Topology view: ECUs, offered services, subscription edges from passive observation | Must | Verified | Matches the scenario definition after convergence; reflects changes within one SD cycle — delivered by NV-005..NV-008: a netsim session shows every simulated ECU (scenario name, IP, offered services) and the gPTP grandmaster within one SD cycle |
| NV-002 | SD monitor: per-service state machine with TTL countdown, correlated to Trace | Must | Verified | Selecting a state transition selects its frame in the Trace view — vitest `SdStatePanel.render.test.tsx` (a transition's click / Enter asks the Trace for its frame, TR-024), `sd_state` over the automation endpoint and MCP; running-app check v0.1.53 |
| NV-003 | PTP status: sync tree and per-node offset/rate charts through the standard chart stack | Must | Verified | A `clock_step` fault is visible as an offset step followed by reconvergence — cargo `clock_step_is_an_offset_step_then_reconvergence_nv_003` (netsim `--fault clock_step:lidar@32.3` fed to RadEAU's `ptp_state` model: +500 µs seen, `converging`, back within 5 µs; tree fusion → RadEAU-Switch → each node by port), `paused_node_goes_silent_nv_003`, engine `ptp_state` unit tests; vitest `PtpStatePanel.render.test.tsx`, `ptpStateStore.test.ts`; `ptp_state` over the automation endpoint and MCP; running-app check v0.1.54 |
| NV-004 | Until NV-002..003 ship, the SD monitor and PTP panels (Network view; Protocols view from v0.1.36) show honest empty states — no fabricated ECUs, services, counters or offsets | Must | Verified | Empty-state tests reject fabricated strings and the copy names the future live decode |
| NV-005 | The core folds every captured frame of every source (live NIC, simulator, pcap file or stream, replay, rest-bus virtual bus) into a per-session topology: one node per MAC address (kind station, switch, multicast or broadcast), one directed edge per (source MAC, destination MAC) pair; nodes carry IPv4 addresses (from source and unicast destination headers), VLAN ids, frames/bytes sent and received, first/last time, protocols, SOME/IP services offered (notifications, responses, SD OfferService with instance) and consumed (requests, SD Find/Subscribe), and roles (gPTP master from Sync/Announce, DoIP, bridge from LLDP capabilities, with LLDP system name and port); edges carry frames, bytes, protocols, VLANs and SOME/IP services. Bounded: 1,024 nodes, 8,192 edges, 8 addresses / 16 VLANs / 64 services per node, everything past a cap counted; reset when a session starts | Must | Verified | Unit (`topology.rs`): unicast SOME/IP yields two nodes and one directed edge with service and IPs; group MACs become named multicast/broadcast nodes; caps count drops; clear keeps the revision monotonic |
| NV-006 | `topology_snapshot` returns the session's topology with node names from the scenario's endpoint names (by IPv4), then LLDP system name, then the well-known group name, and SOME/IP service names from the loaded catalog; a `revision` that changes only when structure (node, edge, address, name, role, service) changes, not on counters | Must | Verified | Unit: scenario and catalog names enrich the snapshot; a repeated frame leaves the revision unchanged, a reverse-direction frame bumps it |
| NV-007 | The Network view's Topology panel draws the topology as a canvas: node boxes (name over address, GM badge for a gPTP master, dashed pills for group addresses), one link per peer pair with an arrow for each direction that carried traffic, width by bytes, `info` colour for traffic in the last 2 s; deterministic incremental force layout (a new MAC moves its neighbours locally, never reshuffles the diagram); pan, Ctrl + wheel and button zoom (plain wheel keeps scrolling the view), drag to pin, Fit, Relayout, a multicast/broadcast toggle; selecting a node shows MAC, name and its source, IPs, VLANs, roles, LLDP port, services offered/consumed, protocols, counters, peers and time span. Polled once a second while a session runs and the view is visible, once when it stops and whenever the view is shown | Must | Verified | Unit + render: layout determinism, spacing, incremental stability, pinning; links merged per pair with both directions; details panel; group toggle; running-app check on the simulator |
| NV-008 | `topology_snapshot` over the automation endpoint and MCP returns the same snapshot the canvas draws | Must | Verified | The method list test matches SRS_automation §2; running-app check: the JSON-RPC answer and the canvas show the same nodes |
