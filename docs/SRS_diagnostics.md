# SRS — Diagnostics: DoIP tester, UDS, diagnostic databases

RadEAU becomes a DoIP **tester**: it opens DoIP connections to ECUs or to a
DoIP edge node (gateway), activates routing, and sends raw UDS requests that
agents write in hex, reporting every acknowledgement, response, pending
response and timeout with timestamps that line up with the capture. It keeps
diagnostic sessions alive with a cyclic TesterPresent that can be switched
off with a guarantee of silence, notices when a connection or an ECU goes
away, reconnects by itself and measures how long the ECU took to answer
positively again. It imports diagnostic databases (ODX-D, AUTOSAR Diagnostic
Extract) so agents can list what an ECU supports. Everything is reachable
over MCP first; the Protocols view (SRS_visual_ui §5.6) shows the same state.

Requested by Constantin on 2026-12-06 (PLAN v0.1.32–v0.1.34). This narrows
the PRD v1 non-goal "DoIP transmission / tester roles"; SRS_protocols §6
stays the display side. Owns the `DG-` prefix
([REQUIREMENT_IDS.md](REQUIREMENT_IDS.md)).

**Design history:** round 1 written 2026-12-06, reviewed independently the
same day (the user asked for a design round and a separate review round
before building). §12 lists what the review changed. Values marked
"(ISO)" come from ISO 13400-2:2019 / ISO 14229-1/-2 and must be checked
against the standard text by the builder before they are frozen in tests.

---

## 1. Scope and non-goals

In scope: DoIP over TCP (protocol version 3 by default, 2 selectable), one
UDP vehicle discovery call, several named tester connections, physical and
functional UDS requests as raw hex, UDS response handling (P2 / P2\* / NRC
0x78), TesterPresent, connection supervision, reconnect, ECU recovery
measurement, ODX-D and DEXT import with agent listing.

Not in scope: producing or checking service 0x29 authentication material —
the agent talks to its own backend and gives RadEAU raw bytes (§7). DoIP
over TLS (port 3496; a 0x07 "TLS required" refusal is reported by name).
Flashing as a feature (0x34/0x36/0x37 work as raw requests). Decoding
responses with the database (later, see §10).

**Safety:** RadEAU changes from a passive analyser into something that can
reset or flash a vehicle. DoIP methods are allowed to loopback automation
clients and the UI; a client on a non-loopback automation bind (AU-002) is
refused unless Settings › Automation › "Allow diagnostics from remote
clients" is on (DG-007).

## 2. Architecture

```
agent ─MCP─ radeau-mcp ─JSON-RPC─ core: automation/methods.rs ─┐
UI (Protocols › DoIP) ─Tauri commands──────────────────────────┤
                                                                ▼
     crates/radeau-engine/src/doip.rs   DoipState: named connections, settings, event log
          │ one tester thread per connection (mio poll loop)
          ▼
     crates/radeau-doip      pure, sans-I/O: codec, routing activation, UDS
                             client per target, TesterPresent, supervision,
                             recovery measurement; driven by a fake clock in tests
     crates/radeau-diagdb    ODX-D / PDX / DEXT importer → DiagDb
     crates/doip-ecu-sim     scripted DoIP entity (gateway + ECUs) for tests
```

- `radeau-doip` takes bytes, deadlines and "now" in and gives bytes out and
  events: every timing rule is unit-tested with a fake clock. Encoders reuse
  the constants of `radeau-proto::doip`; header checks are applied to the
  entity's messages too.
- **Tester thread:** a non-blocking TCP socket polled with `mio`; the poll
  timeout is the next deadline minus now (no fixed tick). Connects are
  non-blocking too, so the loop never stalls. `TCP_NODELAY` on, every DoIP
  message written with one write, TCP keepalive off. Windows: 1 ms timer
  resolution (`timeBeginPeriod(1)`, as `restbus.rs` does). One thread per
  connection owns the socket, so no two writers race and silence is a
  property of one loop.
- **Clocks:** durations are measured on the monotonic clock (`Instant`); the
  wall clock is read alongside only to place events on the capture's time
  axis (§9). An NTP step never changes a measured latency.
- **doip-ecu-sim** listens on TCP/UDP 13400 as an edge node with ECUs behind
  it and plays scripts: positive, negative, N×0x78 then answer, never
  answer, ack late, drop the connection, reset after a positive 0x11
  response and come back after N ms (TCP down, or TCP kept while the ECU
  behind is gone), go half-open, send alive checks, refuse routing activation
  with each code, hold an old socket, close after 5 min idle, NACK a target,
  dummy 0x29 challenge/proof. It is the bench for every DG test in the cloud
  and runs in a network namespace with a veth pair for link tests.

## 3. Connections

`doip_connect {conn?, …config}` opens a named connection (default name
`"default"`); every DoIP method takes the optional `conn`. Config is stored
in settings per name and restored at start (not auto-connected).

| Field | Default | Note |
|---|---|---|
| `entity.ip`, `entity.port` | — , 13400 | IPv4 or IPv6 |
| `localIp` | OS choice | bind to one NIC (bench laptops have several) |
| `protocolVersion` | `3` | `2` allowed |
| `testerAddress` | `0x0E80` | |
| `targets` | — | named ECUs: `{name?, address, p2Ms?, p2StarMs?}`; first one is the default target |
| `functionalAddress` | `0xE400` | |
| `activationType` | `0x00` | `0x01` WWH-OBD, `0xE0` central security, any u8 |
| `oemData` | none | optional 4 bytes |
| `timings` | §5 | |
| `testerPresent` | off | §6 |
| `reconnect` | on | §8 |
| `silent` | off | §6 |

**Opening (DG-001..004):** non-blocking TCP connect (`connectMs`, default
2000) → routing activation 0x0005 at once (well inside the entity's 2 s
initial inactivity timer (ISO)) → wait for 0x0006 up to `routingResponseMs`
(default 3000: an entity that already has this tester address registered
first alive-checks the old socket and waits A_DoIP_Ctrl = 2 s (ISO) before
answering).

Routing activation response codes (ISO), with ISO names in every report:
`0x10` active; `0x11` confirmation required (wait for the final response);
`0x01` all sockets in use and `0x03` source address already active on
another socket → **retry** (the entity is still holding a dead socket) at
the reconnect interval until `routingRetryMs` (default 10 s); `0x00` unknown
source address, `0x02` different source address on this socket, `0x04`
missing authentication, `0x05` rejected confirmation, `0x06` unsupported
activation type, `0x07` TLS required → **fail** with the name.

**Header checks (DG-004):** generic header NACK codes (ISO) `0x00`
incorrect pattern and `0x04` invalid payload length close the socket;
`0x01` unknown payload type, `0x02` message too large, `0x03` out of memory
discard the message. The tester applies the same checks to what it receives
and reports violations as events. A diagnostic NACK `0x02` (invalid source
address) closes the socket (ISO).

**Alive check (DG-005):** an alive check request 0x0007 is answered with
0x0008 + tester address by the tester thread immediately (the entity waits
only ~500 ms, T_TCP_Alive_Check (ISO)), whatever is pending and whether or
not TesterPresent or `silent` is on. Each answer is logged.

**Discovery (DG-006):** `doip_discover {address?, timeoutMs?}` sends one
vehicle identification request (0x0001, version 0xFF) to the broadcast or
given address and returns the announcements (VIN, logical address, EID, GID,
source IP).

## 4. UDS requests (DG-010..018)

`uds_request {conn?, hex | hexFile, target?, addressing?:
"physical"|"functional", p2Ms?, p2StarMs?, giveUpMs?, wait?: true}`.

**Per target queue (DG-010):** UDS allows one outstanding request per server,
so requests queue per (connection, target address); different targets behind
one gateway run in parallel. Queue cap 64 per target, refused beyond.
Functional requests queue on the connection's functional address.

**One request (DG-011..014):**
1. One 0x8001 is written (source = tester, target); `tx` stamped.
2. The DoIP diagnostic ack 0x8002 is awaited for `ackMs` (default 2000 — a
   tolerant tester value; ISO's A_DoIP_Diagnostic_Message is far shorter,
   and `ackLatencyMs` is reported so a slow gateway is visible). A 0x8003
   NACK ends the request with the NACK name (invalid source, unknown target,
   message too large, out of memory, target unreachable, unknown network,
   transport protocol error). No ack within `ackMs` → the connection is
   declared lost (§8).
3. The UDS response is matched by **source address and SID**: `SID+0x40`
   positive, `7F SID NRC` negative. P2 runs from `tx` (not from the ack —
   behind a gateway the ack comes before the CAN transfer). Defaults per
   target: `p2Ms` 1000, `p2StarMs` 5000 + 200 margin, taken from the
   database when one is loaded (§10). `7F SID 78` restarts the wait with
   P2\* and is logged with its own stamp.
4. **Late answers are measured, not lost:** when P2/P2\* passes, the request
   is reported `p2Exceeded` with `p2ExceededByMs` once the answer arrives,
   and keeps waiting until `giveUpMs` (default none — the request ends when
   answered, on connection loss, or on `uds_cancel`). The verdict
   (`positive`/`negative`) and the timing measurement are separate fields.
   A response that arrives after a request was given up is logged
   `unsolicited` and never credited to the next request.
5. **Suppress positive response** applies only to services that have a
   sub-function (per-SID table: 0x10, 0x11, 0x19 (subfunction services),
   0x27, 0x28, 0x29, 0x31, 0x3E, 0x83, 0x84, 0x85, 0x86, 0x87, …) with bit 7
   of byte 2 set. Such a request waits P2 for a negative answer and ends
   `noResponse` (success) if none comes; after a 0x78 it always waits for
   the final response, positive or not.
6. Functional requests collect every response for P2 (each responder that
   sends 0x78 extends its own wait) and return them keyed by source.

**Result (DG-015):** `{id, conn, target, state: "pending"|"done", outcome:
"positive"|"negative"|"noResponse"|"nack"|"connectionLost"|"cancelled",
request: {hex, tNs, epochNs}, ack: {tNs, code, latencyMs}?, pending: [{tNs}],
responses: [{source, hex, positive, nrc?, nrcName?, tNs, frameIdx?}],
latencyMs, latencySource: "wire"|"host", p2Exceeded, p2ExceededByMs?}`.
NRC names from the ISO 14229-1 table. Large `hex` can be written to the dump
directory with the AU filter's `dump` (§3 of SRS_automation).

**Long requests vs MCP timeouts (DG-016):** `radeau-mcp` gives up on a call
after 30 s. `uds_request` with `wait:true` returns when done **or after 20 s
with `state:"pending"` and the `id`**; `uds_result {id, waitMs ≤ 25000}`
long-polls. So a routine with minutes of 0x78 never makes the agent lose
the request.

**Sizes (DG-017):** requests and responses up to `maxMessageBytes` (default
64 KiB, configurable), checked against the entity's max data size when the
entity status (0x4001/0x4002) has been read; `hexFile` reads a request from
a file so certificates do not pass through the agent's context.

**Cancel (DG-018):** `uds_cancel {id}` stops waiting (nothing is sent to the
ECU) and frees the target's queue.

## 5. Timing defaults

| Name | Default | Meaning |
|---|---|---|
| `connectMs` | 2000 | one TCP connect when opening |
| `routingResponseMs` | 3000 | wait for 0x0006 (≥ A_DoIP_Ctrl + margin) |
| `routingRetryMs` | 10000 | keep retrying 0x01/0x03 refusals |
| `ackMs` | 2000 | wait for 0x8002/0x8003 |
| `p2Ms` / `p2StarMs` | 1000 / 5200 per target | or from the database |
| `retryMs` | 200 | reconnect attempt and probe interval |
| `giveUpMs` | 60000 | reconnect gives up |

## 6. TesterPresent and silence (DG-020..024)

`doip_tester_present {conn?, enabled, periodMs (default 2000, 100..4000),
addressing: "functional"|"physical", target?, suppressResponse (default
true)}`.

- **Functional** TesterPresent (`3E 80` to the functional address, the
  usual way to hold every ECU's session) runs on a **fixed cadence**,
  independent of other traffic: S3 is per ECU, so a stream of requests to
  ECU A must not starve ECU B. Servers accept a functional TesterPresent
  while busy with another request (ISO 14229-2).
- **Physical** TesterPresent to one target is sent only when that target had
  no request for `periodMs` and has none outstanding.
- With `suppressResponse:false` the answer is checked like any request and
  feeds supervision (§8).
- Cadence accuracy: each send is stamped; `doip_status` reports the last
  100 periods' min/mean/max.

**Off means off (DG-021):** `enabled:false` is applied inside the tester
loop and the call returns only after the loop has cancelled the deadline —
no TesterPresent can leave after the reply.

**Silent mode (DG-022..024):** `silent:true` on a connection means
TesterPresent off, no reconnect, no recovery probe, no UDP. The tester then
writes nothing except (a) alive-check answers, which the entity asks for
and which keep the connection registered, and (b) requests an agent or the
operator sends. TCP itself may still send ACKs, retransmissions and FIN.
- The entity closes an idle connection after T_TCP_General_Inactivity, 5 min
  (ISO). That close is reported as `idleClosedByEntity` — not a loss — and
  is **never** followed by an automatic reconnect, in any mode.
- Proof: the tester thread counts every `write()` by kind; a 6-minute run
  against doip-ecu-sim asserts zero writes other than alive-check answers,
  and a capture of the same interface shows no DoIP message from the
  tester other than those.

## 7. Service 0x29 authentication (DG-025)

RadEAU does nothing 0x29-specific: the agent sends `29 01 …` / `29 03 …`
(or `29 05/06/07/08` for the challenge/proof variants) as raw hex or
`hexFile`, gets the challenge in the response, signs it with its backend
and sends the proof. RadEAU guarantees: large messages (§4), no timeout while
the ECU sends 0x78, functional TesterPresent holding the session while the
agent is away (the ECU's own authentication timeout still applies — RadEAU
cannot extend that), and an event when the session is lost (connection
loss or ECU reset), so the agent knows to authenticate again. Test: the
simulator's dummy authentication run end to end over MCP with a 10 s pause
between challenge and proof.

## 8. Supervision, reconnect and recovery measurement (DG-026..033)

Two separate things: the **connection** (TCP + routing to the entity) and
the **target** (an ECU answering UDS). Behind a gateway an ECU can reset
while TCP stays up.

**Connection loss (DG-026)** is declared on the first of: TCP close or reset
(read returns 0 or error), a write error, no 0x8002/0x8003 within `ackMs`,
a closing header NACK. Reason recorded. A half-open connection (entity gone
without a RST) is only seen when something is sent: with functional
TesterPresent on, within `periodMs + ackMs`; with nothing sent, at the next
request. `doip_status` shows `lastRxAgeMs`, so an agent can tell.

**Reconnect (DG-027..029)**, when `reconnect` is on and not `silent`:
1. Hard-close the old socket first (`SO_LINGER 0` → RST) so the entity drops
   it and the old socket can never answer an alive check for us.
2. Attempt a non-blocking connect every `retryMs`; each attempt is abandoned
   after `retryMs` and a fresh SYN is sent (no reliance on kernel SYN
   back-off, which is ~1 s on Linux and longer on Windows). `ECONNREFUSED`,
   `EHOSTUNREACH`, `ENETUNREACH`, `EADDRNOTAVAIL` (Windows removes the IP
   while media is disconnected) mean "not yet", not failure.
3. Routing activation as in §3, retrying 0x01/0x03.
4. Give up after `giveUpMs`; queued and outstanding requests already ended
   `connectionLost` at the loss (never re-sent: a repeated 0x11 or 0x31
   repeats an action).
5. An entity's idle close (§6) and an operator/agent disconnect never
   trigger a reconnect.

**Recovery measurement (DG-030..032)** — the time from an ECU going away to
its first positive answer, whether or not TCP dropped:
- Armed automatically when a request `11 xx` (ECU reset) is sent to a target
  or answered positively, or explicitly by `doip_recovery_arm {target,
  probe?}`; or automatically on a connection loss.
- After arming, once the connection is up, the **probe** (default `3E 00`
  physical to the target; any hex allowed, e.g. `22 F1 90`) is sent every
  `retryMs`, **one at a time** (the next only after the previous ended
  positive, negative or timed out at P2). NRC answers (0x21, 0x22, 0x78 from
  a booting ECU) and NACK 0x06 (target unreachable, from a gateway) are
  logged and the probing continues. The first positive answer ends it.
- The connection drop that follows a positive ECU reset is labelled
  `afterEcuReset`, not reported as a fault.
- **Report (DG-031)** carries every anchor that happened, each with `tNs`
  and `epochNs`: `resetTx`, `resetRx`, `tcpDown` (+ reason), `linkDown`,
  `linkUp` (when the OS reports them), `tcpUp`, `routingActive`,
  `firstPositive`, plus `attempts`, `probes`, and the durations
  `resetToFirstPositiveMs`, `tcpDownToFirstPositiveMs`,
  `tcpUpToFirstPositiveMs`. It states its **resolution** (the larger of
  `retryMs` and the probe's P2) so nobody reads 200 ms of quantisation as
  ECU behaviour. When wire matching is available (§9), the anchors that have
  a frame use the wire stamp.
- `doip_events` delivers the report; `doip_status.lastRecovery` keeps the
  last one per target; the UI shows it.

**Session state** (diagnostic session, security, authentication) is lost by
an ECU reset or a new connection; RadEAU reports `sessionLost` and the agent
re-establishes it (DG-033).

## 9. Timestamps on the capture clock (DG-034..036)

The user wants requests stamped on the same clock as capture frames.

- **Wire matching is the primary source (DG-034):** when a capture runs on
  the interface the tester uses, each tester message is matched to its
  captured frame (connection 4-tuple + DoIP payload bytes, within ±1 s) and
  gains `frameIdx` and that frame's `tNs`. Latencies are then computed from
  wire stamps (`latencySource:"wire"`). This is also the proof of precision.
- **Host stamps (DG-035)** otherwise: each event has `epochNs` (wall clock
  read right after the write returns / the read completes, paired with an
  `Instant` for durations). Its `tNs` on the session's axis is given only
  when the capture source stamps from **this machine's** clock: local live
  capture (libpcap software stamps are the system real-time clock; on
  Windows the Npcap timestamp type is set to host high-precision so it
  tracks system time instead of drifting). Remote (relay host clock),
  virtual, simulator and replay sources get `tNs: null` with a reason.
- **Clock offset (DG-036):** from matched pairs, `doip_status` reports the
  measured offset and spread between host stamps and wire stamps.

Accuracy target: wire latency as exact as the capture; host-stamp latency
within ±2 ms on Linux and ±5 ms on Windows of the wire value, measured
against doip-ecu-sim on a veth pair.

## 10. Diagnostic databases (DG-040..048)

One model, two importers, in `crates/radeau-diagdb`:

`DiagDb { source, kind: "odx"|"dext", ecus: [{name, variant,
logicalAddress?, functionalAddress?, timings: {p2Ms?, p2StarMs?, s3Ms?},
sessions: [{name, id}], securityLevels: [{name, level}], services: [{name,
sid, subfunction?, did?, rid?, requestTemplate (hex with named
placeholders), params: [{name, bytePos, bitPos?, bitLength, type, unit?,
compu?}], positiveResponse: [params], negativeResponses: [nrc], sessions?,
security?}], dids: [{id, name, length, params}], routines: [...]}],
diagnostics }`. Absent values are `null`, never guessed.

- **ODX-D (DG-040..042):** ODX 2.2 and 2.0.1 (ASAM MCD-2D / ISO 22901-1).
  Input a `.pdx` (zip with `index.xml`) or a bare `.odx-d`. Parsed:
  DIAG-LAYER-CONTAINER → PROTOCOL, FUNCTIONAL-GROUP, BASE-VARIANT,
  ECU-VARIANT with PARENT-REF inheritance (NOT-INHERITED-DIAG-COMMS
  honoured); DIAG-SERVICE → REQUEST / POS-RESPONSE / NEG-RESPONSE; PARAMs
  CODED-CONST, VALUE, PHYS-CONST, RESERVED, MATCHING-REQUEST-PARAM,
  TABLE-KEY / TABLE-STRUCT (DID tables via TABLE / TABLE-ROW); DOPs with
  STANDARD-LENGTH-TYPE, MIN-MAX-LENGTH-TYPE, LEADING-LENGTH-INFO-TYPE,
  PARAM-LENGTH-INFO-TYPE; STRUCTUREs; COMPU-METHOD IDENTICAL, LINEAR,
  TEXTTABLE (others kept raw, with a diagnostic); UNITs; sessions and
  security from STATE-CHARTs and PRE-CONDITION-STATE-REFs. Timings and
  addresses from the PDX's comparam refs (P2/P2\*/S3 and the DoIP logical
  address comparams of the logical link) when present.
- **AUTOSAR Diagnostic Extract (DG-043..045):** classic DEXT ARXML (R4.x):
  DIAGNOSTIC-CONTRIBUTION-SET, DIAGNOSTIC-SERVICE-TABLE and its service
  instances (session control, ECU reset, read/write DID, routine control,
  security access, authentication, IO control, read/clear DTC,
  communication control, control DTC setting, request download/upload),
  DIAGNOSTIC-DATA-IDENTIFIER with DATA-ELEMENTs, DIAGNOSTIC-ROUTINE,
  DIAGNOSTIC-SESSION / SECURITY-LEVEL / ACCESS-PERMISSION,
  DIAGNOSTIC-CONNECTION. Timings and addresses are usually in ECUC/Dcm and
  DoIP config, not in the DEXT: read when present, otherwise `null` —
  expected, not an error. Element names are checked against the R4.x schema
  by the builder. Reuses the quick-xml DOM and reference index of
  `radeau-catalog`.
- Per-element import diagnostics, never a silent skip; size and parse-time
  budgets like the catalog's. No real ODX or DEXT from the bench can be
  shared: fixtures are synthetic, generated by scripts and shaped like tool
  output.
- **Agent access (DG-046..048):** `diag_db_import {path}` (a failed import
  keeps the previous database), `diag_db_status`, `diag_services {ecu?,
  query?, sid?, limit}` (a service matches when every query word is in its
  name, short name, description or DID/RID hex), `diag_service {ecu, name}`
  (request template, params, response layout, sessions and security needed,
  addressing, timings). When loaded, per-target `p2Ms`/`p2StarMs` default to
  the database's values. Decoding responses with the database is planned
  later, not in this batch.

### 10a. As built (v0.1.34, 2026-12-06)

- **Crate:** `crates/radeau-diagdb` (`odx.rs`, `dext.rs`, `query.rs`, a
  bounded read-only `zip.rs` for PDX: stored and deflate members, CRC
  checked, no ZIP64, 256 MiB uncompressed cap, nothing written to disk).
  The DEXT importer uses `radeau-catalog`'s DOM and SHORT-NAME index, now
  public for this. App state: `crates/radeau-engine/src/diagdb.rs`.
- **Request template:** hex bytes for every constant, `{Name:N}` for an N-byte
  value the caller fills, `{Name:*}` (or `{Name:..max}`) for a variable
  length, `{A+B:N}` for bit fields sharing bytes. `requestLength` is the
  fixed length or `null`.
- **ODX:** ODXLINK references (`ID-REF`, `DOCREF` when IDs collide) across
  every document of the PDX. Effective services = parents' (minus
  NOT-INHERITED-DIAG-COMMS) then own, own overriding by short name; the same
  for comparams. `DIAG-COMM-REF` followed; single-ECU jobs listed as an Info
  diagnostic (code, not request bytes). Structures are flattened as
  `Struct.Param` with absolute byte positions; DID table rows become DIDs
  (`table` names the table); a multiplexed read is found by the names of
  its table's DIDs. Timing comparams are read in microseconds (`CP_P2Max`,
  `CP_P2Star` or `CP_P2StarMax`, `CP_S3Server` or `CP_S3Client`); addresses
  from `CP_DoIPLogical{Ecu,Functional,Gateway,Tester}Address`. Session ids
  come from the 0x10 service whose state transition enters the state;
  security `requestSeed` from the 0x27 service (send-key − 1), `level` =
  (requestSeed + 1) / 2. `ADDRESSING` absent = `physical` (schema default).
  DID byte positions are relative to the data record (after the DID).
- **DEXT:** one ECU per DIAGNOSTIC-SERVICE-TABLE (name from its
  ECU-INSTANCE, address from `DIAGNOSTIC-ADDRESS`, then from the DoIP TP
  connection that the DIAGNOSTIC-CONNECTION's physical request names).
  Sub-functions from the instance (session `ID`, `REQUEST-SEED-ID`,
  `CUSTOM-SUB-FUNCTION-NUMBER`, `DTC-SETTING-PARAMETER`) or the ISO value of
  its `CATEGORY` (HARD_RESET, DISABLE_RX_AND_TX, REPORT_DTC_BY_STATUS_MASK, …).
  Timings from the default session's `P-2-SERVER-MAX` / `P-2-STAR-SERVER-MAX`
  (seconds); S3 is not in a DEXT and stays `null`. Access permission: the
  instance's own, else its service class's. The DEXT has no NRC list.
  Request layouts for 0x29 follow ISO 14229-1 (DIAGNOSTIC-VERIFY-CERTIFICATE-*,
  PROOF-OF-OWNERSHIP, DE-AUTHENTICATION, AUTH-TRANSMIT-CERTIFICATE).
- **Schema check:** the DEXT fixtures pass an element-membership check
  against AUTOSAR_00049 generated from `autosar-data-specification` 0.24.0
  (every element is a valid child of its parent; element order and `DEST`
  values are not checked). The 0x29 instances exist only from AUTOSAR_00055
  and are tested inline. No ODX XSD was available: ODX element names follow
  ASAM MCD-2D 2.2 as the builder knows it, unchecked against the schema.
- **Shared address (DG-048):** an ODX base variant and its ECU variants
  share one logical address; `timings_for_address` returns the longest P2
  and P2\* among them so a default never turns a slow variant's answer into
  a timeout. The DoIP tester (v0.1.32) is not on this branch: it calls
  `DiagDbState::timings_for_address` when a request sets no P2.
- **Fixtures:** `fixtures/odx/gen_synthetic_pdx.py` (PDX 2.2, bare 2.0.1,
  no-comparam and broken-reference files) and
  `fixtures/dext/gen_synthetic_dext.py` (full, minimal, broken). No bench
  file has been imported: a real CANdelaStudio or DaVinci export may still
  show gaps.

## 11. MCP methods (listed in SRS_automation §2)

`doip_discover`, `doip_connect`, `doip_disconnect`, `doip_status`,
`doip_tester_present`, `doip_recovery_arm`, `doip_events {conn?, afterSeq?,
kinds?, limit?}` (the tester log: every message in and out, state changes,
recovery reports; seqs rise across connections, so `afterSeq` stays valid
after a reconnect, DG-058), `uds_request`, `uds_result`, `uds_cancel`,
`diag_db_import`, `diag_db_status`, `diag_services`, `diag_service`. All take
the response filter `view` of SRS_automation §3.

## 12. Review record (2026-12-06)

An independent review of round 1 changed: suppress bit applied only to
services with a sub-function, and always wait after 0x78; routing activation
codes corrected (retry 0x01/0x03, fail the rest by name), old socket
hard-closed before reconnecting, 3 s routing response wait; entity idle
close (5 min) never triggers a reconnect, a `silent` switch, silence proven
by a write counter over 6 minutes; functional TesterPresent on a fixed
cadence (S3 is per ECU); queues per target, responses matched by source and
SID, late answers measured instead of dropped, no total timeout, long-poll
under the 30 s MCP timeout; recovery of an ECU behind a gateway measured
separately from TCP, with every anchor and a stated resolution; repeated
fresh SYNs instead of kernel back-off; mio poll loop, TCP_NODELAY, monotonic
durations; wire matching as the primary timing source, Npcap host
timestamps, remote/virtual sources excluded from "same clock"; header NACK
close rules named; `hexFile` and a configurable size cap for 0x29; ODX
tables, length kinds and 2.0.1 added, DEXT timings expected absent, decode
deferred; maxPending, link polling and passive announcement listing cut;
remote automation clients need an explicit setting for diagnostics.

## 13. Requirements

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| DG-001 | Named DoIP connections: non-blocking TCP connect (IPv4/IPv6, optional local bind) with a timeout; failures name the OS error, on Windows too, where a refused connect is repeated once instead of four times so that it is reported before the default limit | Must | Verified | Sim: connect ok; closed port refused by name; unroutable times out at `connectMs` ±20 ms |
| DG-002 | Routing activation sent at once with tester address, activation type, optional OEM data, protocol version 3 or 2; waits `routingResponseMs`; 0x11 waits for the final answer | Must | Verified | Unit: encoded bytes; sim: success and confirmation required |
| DG-003 | Routing activation codes reported by ISO name; 0x01/0x03 retried up to `routingRetryMs`; others fail | Must | Verified | Sim refuses with each code |
| DG-004 | Header checks both ways; closing generic NACKs (0x00, 0x04) and diagnostic NACK 0x02 close the socket, the others discard | Must | Verified | Sim sends each NACK and a bad header |
| DG-005 | Alive check answered with 0x0008 + tester address within 5 ms, also during a 0x78 chain and in silent mode | Must | Verified | Sim measures answer latency |
| DG-006 | `doip_discover` sends one vehicle identification request and lists the announcements | Should | Verified | Sim announces; VIN, address, EID listed |
| DG-007 | DoIP methods refused for non-loopback automation clients unless "Allow diagnostics from remote clients" is on | Must | Verified | Unit |
| DG-008 | Connection configs stored per name and restored at start, not auto-connected | Must | Verified | Running app restart |
| DG-010 | One outstanding request per (connection, target); queue cap 64; targets behind one gateway run in parallel | Must | Verified | Sim: two ECUs answer interleaved requests |
| DG-011 | `uds_request` sends raw hex (or `hexFile`) as 0x8001 to a physical or functional target | Must | Verified | Unit: bytes |
| DG-012 | Diagnostic ack/nack: `ackMs` wait, NACK codes by name, ack latency reported; no ack → connection lost | Must | Verified | Sim NACKs each code; withheld ack |
| DG-013 | Responses matched by source and SID; positive / negative with NRC name; 0x78 restarts P2\*; each pending stamped | Must | Verified | Sim: each NRC class; 3×0x78 then positive |
| DG-014 | P2 from tx; late answers reported `p2Exceeded` with the overrun, never dropped; no total timeout by default; late answers after give-up logged `unsolicited`, never credited to the next request | Must | Verified | Sim answers at P2−10 and P2+10 ms; answer after cancel |
| DG-015 | Suppress-positive-response only for sub-function services; `noResponse` = success; after 0x78 always wait for the final answer | Must | Verified | `22 F1 90` gets its answer; `3E 80` ends `noResponse`; `31 81 …` + 0x78 + final |
| DG-016 | `wait:true` returns within 20 s with `pending` + id; `uds_result` long-polls ≤ 25 s | Must | Verified | A 90 s 0x78 chain over MCP. v0.1.63 (`crates/radeau-headless/tests/doip.rs` `dg_016_long_response_pending_chain_over_mcp`, radeau-headless through radeau-mcp against doip-ecu-sim, 45 × 0x78 every 2 s): `uds_request` answered `pending` + id after 19.59 s, `uds_result` polls 24.54 s, 24.54 s, then the positive answer at 21.43 s; 90.10 s in all, every call under radeau-mcp's 30 s. The server now waits 19.5 s / 24.5 s so the client-side answer is inside 20 s / 25 s (it was 20.09 s / 25.04 s). The workspace test runs a 50 s chain (`RADEAU_DG016_CHAIN_S` overrides) |
| DG-017 | Messages up to a configurable cap (default 64 KiB), checked against the entity's max data size when known | Must | Verified | Sim: 4 KiB certificate; over-cap refused |
| DG-018 | `uds_cancel` frees the queue without sending anything | Must | Verified | Unit |
| DG-019 | Functional requests collect every response for P2, per-responder 0x78 extension | Must | Verified | Sim: 2 responders, one pending |
| DG-020 | TesterPresent on/off, period, addressing, suppress bit; functional on a fixed cadence, physical only after `periodMs` idle on that target | Must | Verified | Fake clock unit; sim log: 2 s ±5 ms gaps while requests flow to another ECU |
| DG-021 | Switching TesterPresent off returns after the loop cancelled the deadline; none leaves after the reply | Must | Verified | 10,000 on/off toggles at random phases: 0 TesterPresent stamped after an off reply |
| DG-022 | Silent mode: TesterPresent off, no reconnect, no probe, no UDP; only alive-check answers and explicit requests are written | Must | Verified | Write counter over 6 min against the sim = alive answers only; capture agrees |
| DG-023 | An entity idle close is reported `idleClosedByEntity` and never followed by an automatic reconnect | Must | Verified | Sim closes after its idle timer |
| DG-024 | TesterPresent cadence statistics in `doip_status` | Should | Verified | Unit |
| DG-025 | Service 0x29 driven by an agent with raw frames; session held by TesterPresent across a 10 s pause; `sessionLost` event on reset or loss | Must | Verified | Sim dummy authentication over MCP |
| DG-026 | Connection loss on close/reset, write error, missing ack, closing NACK; reason; `lastRxAgeMs` | Must | Verified | Sim: kill, RST, half-open, link down on a veth |
| DG-027 | Reconnect: old socket hard-closed, fresh non-blocking connect every `retryMs`, "not yet" errors tolerated, give-up | Must | Verified | Sim reboot 3 s: reconnected; veth down/up; give-up |
| DG-028 | Outstanding and queued requests end `connectionLost`, never re-sent | Must | Verified | Unit |
| DG-029 | Operator/agent disconnect and idle close never reconnect | Must | Verified | Unit |
| DG-030 | Recovery measurement armed on ECU reset, on loss, or by `doip_recovery_arm`; one probe at a time until the first positive; NRCs and NACK 0x06 logged | Must | Verified | Sim: ECU behind a gateway resets with TCP up; ECU answers 0x22 for 1 s |
| DG-031 | Recovery report with every anchor (`tNs`, `epochNs`), the durations and its resolution; drop after a positive reset labelled `afterEcuReset` | Must | Verified | Sim reset at a known time: anchors within resolution of the sim's own log |
| DG-032 | Recovery reports in `doip_events`, `doip_status.lastRecovery` and the UI | Must | Verified | Running app. v0.1.63: `crates/radeau-headless/tests/doip.rs` `dg_032_recovery_report_in_events_and_status` (radeau-headless against doip-ecu-sim, ECU reset with TCP up, 800 ms down, 500 ms busy): `doip_status.lastRecovery["0x1001"]` `recovered` and the `recovery` event in `doip_events` carry the same report; the DoIP page renders it (`DoipPage.render.test.tsx`, DG-031/DG-032) |
| DG-033 | `sessionLost` reported after an ECU reset or a new connection | Should | Verified | Sim |
| DG-034 | Tester messages matched to captured frames (`frameIdx`, wire `tNs`, wire latency) when the capture sees them | Must | Verified | Live capture of the sim's veth: every request and response matched |
| DG-035 | Host stamps (`epochNs`, monotonic durations); `tNs` only for local live capture; Npcap host high-precision timestamps | Must | Verified | Unit by source kind; Linux veth: host vs wire within ±2 ms |
| DG-036 | Measured host/wire clock offset in `doip_status` | Should | Verified | Same run. v0.1.63: `crates/radeau-headless/tests/doip.rs` live capture of `lo` (libpcap 1.10.4) while the tester talks to doip-ecu-sim: `doip_status.captureClock.hostMinusWire` over 26 matched messages mean 0.035–0.047 ms, min 0.005–0.012, max 0.11–0.14 ms (three runs); skips where no live capture is possible |
| DG-040 | ODX-D import from `.pdx` and `.odx-d` (2.2 and 2.0.1): layers, inheritance, services, params, DOPs, tables, structures, length kinds, units | Must | Verified | Synthetic PDX: counts and one service checked byte for byte. Unit (`pdx_layers_inheritance_and_counts`, `pdx_services_byte_for_byte`, `pdx_lengths_units_compu_tables_structures`, `odx_201_bare_file_reads_the_same_services`) |
| DG-041 | ODX sessions and security from state charts; comparam timings and DoIP addresses when present, `null` otherwise | Should | Verified | Fixtures with and without comparams. Unit (`odx_sessions_security_timings_and_addresses`, `odx_without_comparams_has_null_timings_and_addresses`) |
| DG-042 | ODX per-element diagnostics; size and parse budget | Must | Verified | Broken-reference fixture; 50 MB PDX under 5 s (release). Unit (`odx_broken_references_are_reported_per_element`); 50 MB PDX in 1.7 s (`cargo test --release`, ignored in debug) |
| DG-043 | DEXT import: service table, DIDs with data elements, routines, sessions, security levels, access permissions | Must | Verified | Synthetic DEXT fixture. Unit (`dext_service_table_dids_routines_sessions_security`, `dext_authentication_services_on_newer_schemas`) |
| DG-044 | DEXT connections and timings when present, `null` otherwise | Should | Verified | Fixture. Unit (`dext_connection_and_timings_when_present_null_otherwise`) |
| DG-045 | DEXT per-element diagnostics | Must | Verified | Broken-reference fixture. Unit (`dext_broken_references_are_reported_per_element`) |
| DG-046 | `diag_db_import` / `diag_db_status`; a failed import keeps the previous database | Must | Verified | Unit (`failed_import_keeps_the_previous_database`); running app over radeau-mcp |
| DG-047 | `diag_services` word search and `diag_service` detail | Must | Verified | Unit (`word_search_and_service_detail`); running app over radeau-mcp: `diag_services {query:"read VIN"}` after `diag_db_import` |
| DG-048 | Loaded database supplies per-target P2/P2\* defaults | Should | Verified | Unit (`database_timings_by_target_address`, `dg_048_database_timings_sit_between_target_config_and_defaults`); `uds_request` over MCP with a PDX loaded |
| DG-049 | DoIP messages are extracted from captured frames on TCP and UDP 13400 (IPv4, IPv6, VLAN): per connection and direction a bounded reassembly (64 KiB per direction, 256 connections, least recently used evicted) yields messages split over segments and several per segment; retransmitted bytes are dropped; a gap or an implausible header resynchronises on the next valid header and is counted | Must | Verified | Unit: split, coalesced, retransmitted, out-of-order and gapped streams against expected messages; random-prefix no-panic (`doip_console/tests.rs`); v0.1.63 adds IPv6 and VLAN-tagged TCP and UDP, the 257th connection evicting the least recently used, and data ahead of a hole held up to 64 KiB, then the hole skipped and counted |
| DG-050 | Diagnostic messages are paired into requests: tester→ECU request with ACK/NACK, every 0x78 and the final response(s) ECU→tester matched by connection, addresses and SID; functional requests collect every responder; suppress-positive requests expect none; no final answer after P2\* (database, else 5 s) is `noResponse`; latency is capture time request → final answer | Must | Verified | Unit against doip-ecu-sim recordings: positive, NRC, 3 × 0x78 then positive, functional with 3 responders, suppressed, unanswered. v0.1.63: exactly these six captured live from doip-ecu-sim on `lo` and paired from the ring and from the recording (`crates/radeau-headless/tests/doip.rs`), on top of the synthetic-wire units (`doip_console/tests.rs`) |
| DG-051 | The console source is the frame ring while live or replaying (incremental, new rows as frames arrive) or a whole pcap/pcapng file without playing it; traffic from any tester counts, RadEAU's own included | Must | Verified | Running app: live capture with RadEAU's tester and a second scripted tester; the same file opened, not played, gives the same rows. v0.1.63 (`crates/radeau-headless/tests/doip.rs`, radeau-headless): tester 0x0E80 (RadEAU) and a hand-scripted 0x0E81 on one `lo` capture, recorded to pcapng: 8 request rows from the ring, the same 8 (tester, ECU, SID, bytes, outcome, 0x78 count, responders, latency) from the file read whole |
| DG-052 | DoIP page › Console lists the requests (time, tester, ECU, service name from the database else SID name, request bytes, outcome, latency) with filters and follow, expanded rows with every message, and **Show in Trace** on each message | Must | Verified | Unit (DoipPage); running app. v0.1.63 running app (Linux debug build, Xvfb, live capture of `lo` with doip-ecu-sim): the Console listed six requests from RadEAU's tester and a second scripted tester (time, tester, ECU, service name, decoded detail, bytes, outcome, latency, 0x78 count); an expanded RoutineControl row showed request, ack, three 0x78 and the positive answer each with its `frame N` link, and the link opened the Trace at that frame (screenshots `/mnt/project-files/v0163-verify/5-…`, `6-…`, `7-…`). v0.1.66 review: at 1440 px a request of 32 bytes kept on one line pushed Latency and the expanded rows' frame links off to the right behind a horizontal scrollbar; the request bytes now wrap at their spaces, running app at 1440 × 900 with the Protocols list open on a replayed file of 40- and 29-byte requests: no horizontal scroll, Latency and `frame N` in view |
| DG-053 | `doip_trace_history {from: {kind:"ring"} \| {kind:"file", path}, ecu?, sid?, outcome?, afterSeq?, limit?}` returns the console rows and a `nextSeq`; it takes the `view` filter | Must | Verified | Running app over radeau-mcp on a recording with two testers. v0.1.63 (`crates/radeau-headless/tests/doip.rs`): on that recording `ecu`, `sid`, `outcome`, `tester` filters, `limit` + `afterSeq` paging (`more`, `nextSeq`) and a `view` jq over the port, and `tester` + `brief` through radeau-mcp |
| DG-054 | Connection events seen in the trace (routing activation request/response and code, alive check, entity status, vehicle announcement, TCP open/close) are rows of their own kind in the same list, hidden by default | Should | Verified | Unit (`dg_054_connection_events_are_rows_of_their_own`); v0.1.63 live: hidden by default, with `events:true` the TCP open and routing activation request/response rows of both testers appear |
| DG-055 | UDS data in the Trace detail and the DoIP console is decoded: DIDs of 0x22 / 0x2E / 0x2F and RIDs of 0x31 are named and their parameters decoded with the loaded diagnostic database (name, value, unit); without a database, ISO 14229-1 identification DIDs (0xF180–0xF19F) are named and ASCII ones shown as text; several DIDs in one 0x22 are split (plan v0.1.56; §17) | Must | Verified | Unit: a 0x22 F1 90 + F1 8C multi-DID response decoded with and without the synthetic ODX fixture, in the decoder, the Trace detail and the console rows; a 0x31 01 response names its routine and result; sim: the multi-DID answer; radeau-headless `doip_trace_history` transcript |
| DG-056 | Transfer sequences: 0x34 RequestDownload / 0x35 RequestUpload, 0x36 TransferData and 0x37 RequestTransferExit are folded per connection into one transfer: address and length format, memory address and size, maxNumberOfBlockLength, block sequence counter continuity (wrap 0xFF → 0x00; a repeat or skip is flagged), bytes moved against the announced size, duration and throughput; the console shows one transfer row that expands to its blocks, `doip_trace_history` returns it (plan v0.1.56; §17) | Must | Verified | Unit: a 64-block download, a 300-block download whose counter wraps, one with a skipped and a repeated block, one aborted by NRC, one cut by the connection closing; doip-ecu-sim runs a 64-block download; console row with bytes and throughput (page render test); radeau-headless `doip_trace_history` returns the transfer row |
| DG-057 | Further services decoded with named fields: 0x10 session type and the P2 / P2* values of its response, 0x11 reset type, 0x14 group of DTC, 0x19 sub-functions 0x01, 0x02, 0x04, 0x06, 0x0A with DTC records (3-byte DTC as hex and P/C/B/U code, status bits named), 0x27 level and seed/key direction, 0x28 control and communication type, 0x85 setting type (plan v0.1.56; §17) | Should | Verified | Unit: one vector per sub-function; a 0x19 02 response with three DTCs lists them with named status bits (decoder and console row); sim: the three-DTC answer |
| DG-058 | `doip_events` seqs are unique and rising across connections: after a disconnect and a new `doip_connect` under the same name the log goes on above every seq already handed out, so a client paging with a kept `afterSeq` (the DoIP page's request history, VU-034) misses none of the new connection's events | Must | Verified | v0.1.67 review: the seqs started again at 1 for the new connection, so the page, still at the first connection's `nextSeq`, skipped the first requests after a reconnect (all of them when there were fewer events than before). `crates/radeau-headless/tests/doip.rs` `dg_058_request_history_survives_disconnect_and_reconnect` (radeau-headless against doip-ecu-sim): 3 requests, disconnect, connect, 2 requests; paging with the kept cursor returns all 5 ids (fails with the old numbering). Running app: the DoIP page's history after disconnect and reconnect lists every request |

## 14. As built (v0.1.32)

- **Code:** `crates/radeau-doip` (codec, names, config, `core` = the sans-I/O
  tester, `runner` = one mio thread per connection, `discover`),
  `crates/doip-ecu-sim` (library + binary, JSON scripts, `--control` port),
  `crates/radeau-engine/src/doip.rs` (named connections, settings, MCP methods, wire
  matching). The UI calls the same methods through one Tauri command,
  `doip_call {method, params}` (`doipCall` in `src/runtime/desktop.ts`);
  the remote-client switch is `doip_set_allow_remote`, UI only.
- **Outcome `timeout`** was added for `giveUpMs`: the outcome list of §4 had
  no name for it.
- **Not credited to the next request (DG-014):** after a request ends
  `cancelled` or `timeout` without its answer, the next request to that
  target waits until the late answer arrives (logged `unsolicited` with
  `lateAnswerOfEndedRequest`) or P2\* passes. The answer carries only the
  SID, so this hold is the only way to keep it from the next request with
  the same SID.
- **Suppress-bit table (DG-015):** 0x10, 0x11, 0x27, 0x28, 0x29, 0x2C, 0x31,
  0x3E, 0x83, 0x85, 0x86, 0x87. Builder's reading, to confirm against the
  ISO 14229-1 text: 0x19 ReadDTCInformation is left out (it has a
  sub-function but does not support the bit), 0x84 SecuredDataTransmission
  is left out (no sub-function), 0x2C DynamicallyDefineDataIdentifier is in.
- **Header checks (DG-004):** the tester reports violations in what it
  receives (incorrect pattern and invalid length close the connection,
  unknown type and too large are skipped) but sends no generic header NACK
  itself, so silence (§6) has no exception for them.
- **Time axis (DG-035):** the trace's `t = 0` is the first captured frame,
  not the moment the source opened. The frame ring now keeps that absolute
  time (`axis_zero_ns`), and `tNs` and wire stamps use it. Finding, not
  changed here: `export_ring` adds frame times to the source's open time, so
  a live export is shifted by the gap before the first frame.
- **Default live filter** gained `tcp port 13400` so the tester's own
  traffic is captured and matched (SRS_capture CP-012 text updated).
- **Reconnect:** the core already reconnects after a loss when `reconnect`
  is on (the default) and the connection is not `silent`; the old-socket
  hard close, "not yet" errors and the tests are v0.1.33's.
- **Measured (cloud, debug build):** on a veth pair with doip-ecu-sim in
  its own network namespace and a live capture of the tester's side, 35
  requests (120 messages: requests, acks, 0x78s, answers) were all matched
  to their frames; host stamp minus wire stamp 0.006 to 0.89 ms over 122
  messages, host latency minus wire latency −0.13 to +0.23 ms (target
  ±2 ms). A request whose answer is immediate can return before its frames
  have come through the capture: the result waits up to 100 ms for them
  (34 of 35 complete at return, the last one 200 ms later through
  `uds_result`). A 90 s 0x78 chain over the real radeau-mcp: `uds_request`
  returned `pending` at 20.1 s, three `uds_result` long polls of 25 s,
  final positive at 90.0 s. Not measured on Windows.

## 15. As built (v0.1.33)

- **Code:** `crates/radeau-doip/src/supervise.rs` (TesterPresent, silent
  mode, recovery measurement; part of the same `Tester` state machine and
  loop), reconnect and idle-close changes in `core.rs`/`runner.rs`. MCP:
  `doip_tester_present`, `doip_silent`, `doip_recovery_arm`; `doip_status`
  gained `silent`, `reconnect`, `testerPresent`, `recovering`,
  `lastRecovery`.
- **Off means off (DG-021):** the off call runs in the tester loop; it
  clears the schedule and drops any TesterPresent still queued on the
  socket (logged `writeDropped`). One already partly written must finish or
  the stream would break; with 8..14-byte messages that never happened in
  the runs below.
- **First TesterPresent at once** when switched on (functional), then a
  fixed cadence from that moment; after an outage the cadence restarts
  from the reconnect. Physical: first at once when the target never had a
  request, then `periodMs` after the last request or TesterPresent.
- **Unsuppressed TesterPresent** (`suppressResponse:false`, `3E 00`): the
  answers are counted (`positiveAnswers`, `negativeAnswers`, `lastNrc`) and
  logged `testerPresentAnswer`, not as unsolicited.
- **Silent mode** can be switched at run time (`doip_silent`) as well as in
  the connection config. Switching it on cancels running recoveries and a
  pending reconnect.
- **Idle close (DG-023)** is recognised as a clean close (FIN) after at
  least 90 % of `timings.entityIdleMs` (default 300000, ISO
  T_TCP_General_Inactivity) without a write from us. The connection goes to
  `idle`, `lastError: "idleClosedByEntity"`, event `idleClosedByEntity`;
  `doip_connect {conn}` opens it again.
- **Reconnect (DG-027):** each attempt is abandoned after `retryMs` and
  attempts start `retryMs` apart (a refused attempt waits for the slot).
  Any connect error counts as "not yet" until `giveUpMs`. The socket is
  hard-closed (RST) on every loss, including after a FIN.
- **Recovery (DG-030..033):** armed by a physical `11 xx` when it leaves
  (probing starts `retryMs` after a positive answer, at once after a
  suppressed one; a negative answer disarms), by `doip_recovery_arm`, and
  for every configured target on a loss when reconnect is on. A 0x78 to a
  probe ends that probe (counted as an NRC); a probe without an answer
  ends at its P2 (`probeTimeouts`). Any positive answer from the target
  ends the measurement, whichever request it answers, except the reset's
  own answer. Anchors carry `epochNs` and `tNs`, and the tester event
  `seq`, so wire stamps (`frameIdx`, `wireTNs`) appear where matched;
  durations are from host stamps. `linkDown`/`linkUp` are not recorded (no
  OS link events read). Probes are internal: they appear in `doip_events`
  (`tx`/`rx`, kind `probe` when they end) but not in `uds_result`.
- **DG-032:** the report is in `doip_events` and `doip_status.lastRecovery`;
  the UI part is the Protocols › DoIP page (VU-034), not built here.
- **DG-048:** `uds_request` takes P2/P2\* from the loaded diagnostic
  database when neither the request nor the connection's entry for that
  target sets them; order: request, connection target, database,
  connection `timings`. The result then carries `timingSource:"database"`.
- **Measured (cloud, debug build, real radeau-mcp):**
  - Functional TesterPresent at 2000 ms while 117 requests went to another
    ECU: gaps at the simulator 1999.71..2000.52 ms; `doip_status` 1999.72 ..
    2000.59 ms.
  - Off: 10,000 random-phase toggles in the runner test and 500 over MCP:
    no TesterPresent written after an off reply (writes counter unchanged
    5 s and 2 s later).
  - 0x29 with a 10 s pause (simulator S3 5 s): positive with functional
    TesterPresent on, `7F 29 24` with it off.
  - ECU behind the gateway resets with TCP up (down 800 ms, then 0x22 for
    1 s): recovered after 1807.6 ms, 3 NACK 0x06, 5 NRC 0x22, 9 probes,
    1 TCP connection throughout.
  - Entity reboot of 3 s: `afterEcuReset` loss, 16 attempts, recovered
    3009.4 ms after the reset; simulator listener back at +3000.1 ms, tester
    `tcpUp` +8.3 ms after it, first positive +0.7 ms after `tcpUp`;
    `sessionLost` ecuReset then newConnection.
  - RST: back in one attempt. Half-open with TesterPresent 500 ms: loss seen
    after 2.50 s (bound 2.5 s), back after the simulator's 2 s alive check
    of the old socket. veth link down 3 s: loss after 2.41 s, 16 refused
    attempts, active 0.24 s after link up. `kill -9` of the simulator: loss
    in 0.09 s, active 0.19 s after it was restarted.
  - Silent mode + RST: `failed`, 0 attempts.
  - Silent mode, 6.5 minutes against the simulator (alive check every
    60 s): the tester wrote 1 routing activation and 6 alive-check answers,
    nothing else; an independent raw capture of the loopback saw exactly
    those DoIP messages (1 × 0x0005, 6 × 0x0008) and one SYN from the
    tester. A second, non-silent connection with no traffic was closed by
    the simulator after 300 s: `idleClosedByEntity` (quiet 300006 ms), no
    reconnect in the following 90 s (one SYN in the capture).

## 16. Diagnostic console from the trace (DG-049..054)

Requested 2026-12-10 (Constantin): "I would have a trace running, and at some
point I need to see what were the DoIP requests and responses that took place
in that trace … not just send a request and read the response, but, like the
diagnostic console, see the overview of all the requests and responses that
have happened." The tester's own history (§11, `doip_events`) knows only what
RadEAU sent. The console is built from the captured frames instead, so it
shows any tester on the bench (CANoe, a flashing tool, a script) and works
on a recording or a Wireshark file after the fact.

**Extraction (DG-049).** Today a TCP segment is dissected on its own
(SP-011: a message that starts in one segment and ends in the next shows as
a prefix). The console keeps a per-connection, per-direction byte stream:
sequence numbers place each payload, bytes already seen are dropped,
out-of-order data waits within the 64 KiB window, a hole that is never filled
skips forward and the parser looks for the next plausible header (`plausible`
in radeau-proto). Streams are keyed by the 4-tuple; at most 256 are held,
least recently used evicted; a FIN or RST closes one. Amended 2026-12-10 (CP-042): a
hole is also given up as soon as the other direction acknowledges past it
(the peer received those bytes, so the capture lost them and no
retransmission will come) and when the connection closes; a message released
from behind a hole keeps the time of the latest frame that carried its bytes. Bounded work per frame,
on the analysis thread, never on the capture reader.

**Pairing (DG-050).** A request is a Diagnostic Message (0x8001) from a tester
address to an ECU or functional address. Its answers are the ACK (0x8002) or
NACK (0x8003) and the Diagnostic Messages back from the ECU addresses with the
same SID + 0x40 (positive) or `7F SID NRC` (negative); `7F SID 78` extends the
wait to P2\* and stays on the row. One outstanding request per (connection,
tester, target, SID); a new request with the same key closes the old one as
`superseded`. Timings come from the loaded diagnostic database by target
(DG-048), else P2 50 ms / P2\* 5 s for the `noResponse` verdict only; the
latency shown is always measured, never a timeout.

**Row.** `{seq, tNs, epochNs, conn, tester, target, functional, sid, service,
requestHex, outcome: positive|negative|pending|noResponse|superseded|nack|suppressed,
nrc?, nrcName?, pendings, latencyMs?, messages: [{kind, tNs, frameIdx,
hex}]}`; request bytes shown up to 64, full bytes in the detail. Service names
come from the database (`diag_service` match on the request prefix), else the
SID name table.

**Sources (DG-051).** While a session runs (live or replay) the console
follows the ring: new frames extend it, rows are final once answered or timed
out. With a file opened and not playing it reads the whole file once (the
GR-017 pattern, a background pass with progress). A ring that wrapped keeps
console rows already built (up to 20,000 rows, oldest dropped, counted).

**As built (v0.1.44).** `crates/radeau-engine/src/doip_console/` holds the
pure core (`core.rs`: reassembly, pairing, event rows; no clock, only capture
time) and the two sources (`mod.rs`). Decisions taken while building:

- *Tester side* is the TCP client (the side not on port 13400): its
  diagnostic messages are requests, the entity's are answers. No address
  list is needed, so any tester on the bench counts.
- *Matching an answer*: the open request on the same connection from that
  tester with the same SID, the one addressed to the answering ECU first,
  else one to another address (a functional request, or a gateway answering
  for its ECUs), which marks the row functional and adds the responder.
- *Verdict wait*: `noResponse` after P2\* from the request or the last 0x78
  (database value by target, else 5 s); P2 alone never closes a row, so a slow
  but valid answer is not split from its request. An answer that comes later
  is counted as `unmatched`.
- *Suppress-positive* requests (bit 7 of the sub-function, DG-015) that get
  nothing within P2\* end as `suppressed` (a seventh outcome), not
  `noResponse`.
- *Functional* rows stay open for the whole P2\* window to collect every
  ECU; outcome positive when any ECU answered positively, latency of the
  first answer.
- *Ring follower*: a `doip-console` thread started with the first capture
  session reads new ring frames every 200 ms in passes of 20,000 frames under
  the ring lock (only DoIP frames are copied out). A new session or a replay
  seek starts a new console (`generation` changes); `trace_clear` (AU-023)
  keeps it. Frames that left the ring before the follower saw them are
  counted (`missedFrames`).
- *File*: read whole on a thread of its own, the Signals view's recording by
  default, `progress {frames, bytes, totalBytes, done}`; frame indexes count
  from 0 in file order, the same as a replay of that file from its start, so
  **Show in Trace** finds the frame after such a replay.
- *Updates*: every row carries `rev`; `changedSince` returns rows new or
  changed since a revision, so the page updates a request in place when its
  answer lands.
- *Service name*: the database service whose request template's fixed bytes
  are the longest prefix of the request (ECUs at the target address first),
  else the ISO 14229 SID name.

## 17. Fuller UDS decoding (DG-055..057), as built (v0.1.56)

Backlog item "fuller UDS decode": the Trace detail and the console showed the
SID, a sub-function or DID byte and the NRC, and left the rest as bytes. One
decoder (`crates/radeau-engine/src/uds_decode.rs`, pure: bytes and an
optional database in, named fields out) now feeds both the Trace detail's UDS
layer and the console rows.

**DIDs and RIDs (DG-055).** A DID is named from the loaded database (the
ECUs at the message's ECU address first: the target of a request, the source
of an answer, then every ECU), else from the ISO 14229-1 Annex C.1 table
(0xF180–0xF19F, the `DataIdentifier` suffix dropped: `VIN`,
`ECUSerialNumber`), else `DID 0xNNNN`. Values: the database record's
parameters with byte and bit position, sign, LINEAR / SCALE-LINEAR factor and
offset, text tables and unit (`radeau_diagdb::decode_params`); without a
database, a record of printable characters is shown as text (NUL / 0xFF
padding dropped), anything else as hex. Several DIDs in one 0x22 answer are
split by, in order: the database record length (fixed, or a zero-terminated
string up to its maximum), the length the standard fixes (0xF190 17 bytes,
0xF186 1 byte), the position of the next DID the request asked for (the
console knows the request), or, in the Trace detail where the request is
another frame, a text run followed by a DID the database or the ISO table
knows; the last DID takes the rest. RoutineControl names its routine from the
database (else the ISO routines 0xE200, 0xFF00, 0xFF01) and decodes the
status record with the database service for that routine and control type.
A database import also becomes the Trace detail's database.

**Transfers (DG-056).** In the console, a 0x34 / 0x35 request row becomes the
transfer row (`transfer` object on the row, `kind` stays `request`, `sid`
0x34 / 0x35): the 0x36 and 0x37 requests on the same connection, tester and
ECU, their acknowledgements and answers, fold into it instead of making rows
of their own. The row carries the data format, address and size lengths,
memory address and size, `maxNumberOfBlockLength` from the 0x74 / 0x75, the
blocks, the data bytes (a repeated block counted once; upload bytes from the
0x76 answers), first and last counter, wraps (0xFF → 0x00, not a problem),
repeats (the previous counter again: a retransmission) and skips, the first
32 counter problems with block number, expected and seen counter, the
duration from the request to the latest answer, bytes per second, and
`sizeMatches` once complete. States: `requested`, `active` (the row stays
`open`), `complete` (0x77), `aborted` (an NRC other than 0x78 or a NACK on
0x34 / 0x36 / 0x37; the row's outcome and `nrc` say which), `incomplete`
(the connection closed, the file ended, or a new 0x34 / 0x35 started first).
Block messages keep 16 bytes and at most 1,024 are listed (the rest counted
in `messagesNotListed`); problems and the exit are always listed. Block
acknowledgements are not kept. The page shows the transfer in one line under
the service (`download complete · 64 blocks · 16.4 kB of 16.4 kB · 25.1
kB/s`), and the expanded row its address, sizes, counters and each counter
problem. doip-ecu-sim answers 0x34 / 0x35 / 0x36 / 0x37 itself (counter
checked, NRC 0x73 on a wrong one, 256 data bytes per block) and several DIDs
in one 0x22; `fixtures/doip-sim/uds-decoding.json` is the script for these
checks (BCM 0x1A01 as in the synthetic ODX, three DTCs for 0x19 02).

**Fields (DG-057).** Named: 0x10 session (and P2 in ms, P2\* = value × 10 ms
in the answer), 0x11 reset type (power-down time for 0x04), 0x14 group of DTC
(0xFFFFFF all groups) and memory selection, 0x19 report type with the status
mask, DTC, snapshot or extended-record number in the request and, in the
answer, availability mask, DTC format and count (0x01), DTC records with
named status bits (0x02, 0x0A and the other list reports), DTC, status and
record number with the record bytes (0x04, 0x06), 0x27 level with seed or key
and its direction, 0x28 control and communication type (message kind and
subnet), 0x2F control parameter, 0x34 / 0x35 / 0x36 / 0x37 fields, 0x3E,
0x85 setting type, the suppress-positive bit where it applies, and every ISO
14229-1 Annex A NRC by name (`reserved` for the unallocated ones;
`radeau_proto::doip::uds_nrc_name` is now the one table). A 3-byte DTC reads
`0x012345 · P0123-45`: SAE J2012 letter from bits 7–6, the two-byte code,
then the failure-type byte.

**Agents.** `doip_trace_history` rows carry `detail` (the answer's decoded
content in one line, else the request's; the text filter searches it), each
message `decoded {summary, detail, fields}` (left out with `brief`), and the
transfer row its `transfer`.
