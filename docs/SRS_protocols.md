# SRS — Protocol Codecs and Decode

**Scope:** Wire formats and decode rules — Ethernet/IPv4/UDP parsing, the
SOME/IP header, protocol classification, the service catalog, and the
dual-decoder contract. Runtime behavior of the simulated network lives in
[SRS_ecu_netsim.md](SRS_ecu_netsim.md); the SP- requirement rows live there too
and this document is their normative elaboration. Product context:
[PRD.md](../PRD.md) §3.4. ID prefix: `SP-` (shared with SRS_ecu_netsim.md; one
allocator).

---

## 1. Frame representations

Two frame representations, never conflated:

- **Storage frame** (internal + recordings): arrival timestamp (u32 ms), optional
  network timestamp (u64 ns), channel, direction (rx/tx), raw frame bytes up to a
  snap length (default 1,522 — full frame with one VLAN tag), optional decoded
  service/method names, optional source label (`capture` default | `replay` |
  `simulation` | `injection` | `remote`), optional originating client id/name.
  Recordings stay self-describing.
- **Wire frame** (IPC only): arrival ms, channel, direction, one-byte protocol
  classification (SOME/IP, SOME/IP-SD, gPTP, ARP, other-UDP, other), compact
  endpoint tuple (src/dst IPv4 + ports), the parsed SOME/IP header when present
  (service, method, length, client, session, message type, return code), payload
  bytes (omitted when empty), optional network timestamp. Names are dropped; the
  UI reconstructs them from a memoized (service id, method id) → name map.
  Recording format and wire format evolve independently.

## 2. Protocol classification

Performed once, in the reader, for every frame a source delivers.
Classification **never drops** (SP-006): each frame receives exactly one
protocol class and is retained in the frame buffer (§3b) so it can be
dissected. Order:

1. Ethernet II header — fewer than 14 bytes → `Malformed` (the frame is still
   retained and shown).
2. 802.1Q / 802.1ad tags peeled, one or two (SP-007): the outer VLAN id is
   carried; the inner EtherType classifies.
3. EtherType 0x88F7 → `gPTP`, message type from the PTP header (Sync,
   Follow_Up, Pdelay_Req/Resp/Resp_Follow_Up, Announce, Signaling);
   0x0806 → `ARP` (opcode); 0x86DD → `IPv6` (next header); 0x0800 → IPv4
   by protocol: 17 → UDP (step 4), 6 → `TCP` (ports, flags), 1 → `ICMP`
   (type, code), anything else → `IPv4` (protocol number); any other
   EtherType → `Other` (EtherType carried).
4. UDP: `SD` by the fixed identity 0xFFFF / 0x8100; otherwise `SOME/IP` when
   the payload is **plausible** on **any** port (SP-008) — at least 16 bytes,
   protocol version 0x01, Length between 8 and (datagram payload − 8), message
   type in {0x00, 0x01, 0x02, 0x80, 0x81}; port 30490 is a fast path, never a
   gate, because real stacks carry events on SD-announced ports. Anything else
   → `UDP` (ports). Port 13400 is reserved for `DoIP` (v0.1.9).

A failure inside an upper header keeps the outer class (an unparseable
SOME/IP header on UDP classifies as `UDP`) and the dissection states where
parsing stopped. Several SOME/IP messages in one datagram classify on the
first; the dissector walks the rest.

**Direction** is relative to RadEAU's host (SP-009): **Rx** — observed on the
wire and not originated here (every frame on a mirror port, a tap, or the
simulator monitor link); **Tx** — originated by RadEAU (injection/transmit,
and the dev generator's synthesized transmit share); **unknown** — the source
cannot say (a pcap file without direction metadata). The UI renders unknown
as "—", never as a guessed Rx. The simulator monitor record's direction byte
describes the virtual switch's port side, not RadEAU; every monitor frame is
Rx until RadEAU injects (v0.7).

**Endpoint identity** is by address: the reader keeps a per-session endpoint
table keyed by source IPv4 (IP frames) or source MAC (non-IP frames),
assigning indexes on first sight and re-emitting `capture:session` whenever
the table grows; the last index is an overflow bucket once the table is full.
Names come from the source when it knows them (simulator handshake port
names), otherwise the address itself. The dev generator keeps its fixed table.

### 2b. Wire columns (IPC contract)

The columnar `frames:batch` event, the per-class meaning of the identity
columns, and every code table are pinned in `crates/radeau-engine/src/codes.rs`,
mirrored byte-for-byte by `src/runtime/wireCodes.ts`; a unit test reads the
Rust file and pins both sides. Beyond the original columns the batch carries
source/destination IPv4, source MAC, VLAN id, and the payload offset, so the
UI never re-derives header lengths.

**Capture statistics** (SP-010): a `capture:stats` event at 1 Hz while a
session runs and once at stop — frames received from the source, emitted to
the UI, dropped by the bounded accumulator, gap records and frames lost in
gaps, malformed frames, kernel-side drops (0 until the live backend), and a
per-class count vector — so a quiet bus and a discarding tool can never be
confused. Reader diagnostics never rely on stdout (the binary has no console).

## 3. SOME/IP header (normative)

Message ID = Service ID (u16) + Method ID (u16, high bit set for
events/notifications); Length (u32, covering Request ID through end of
payload); Request ID = Client ID (u16) + Session ID (u16, increments 1→0xFFFF,
wraps to 1); Protocol Version (0x01); Interface Version; Message Type (0x00
REQUEST, 0x01 REQUEST_NO_RETURN, 0x02 NOTIFICATION, 0x80 RESPONSE, 0x81 ERROR);
Return Code (0x00 E_OK, …). All multi-byte fields big-endian.

## 3b. Frame dissection service (cold path)

The core retains recent raw frames in a **bounded frame buffer** (capped by
frame count and total bytes, drop-oldest, kept across session stop until the
next start so a stopped trace stays inspectable). On demand — never on the
streaming path — the core dissects one buffered frame into an ordered layer
tree: per layer, the protocol name, a one-line summary, and the header fields
(name, display value, byte offset, length) exactly as the shared codecs parse
them, plus the full frame bytes. Malformed regions dissect as far as the
codecs reach and state the failure per layer; an evicted frame returns a
distinct "no longer buffered" error. One dissector, core-side, built on the
same codecs as classification (decision D9) — the UI never re-parses wire
bytes. The service runs on the core's worker pool, never on the thread that
delivers streaming events, and finds a frame by index in constant time
(indexes are contiguous in the buffer, so position = index − oldest index)
so a lookup under the buffer lock never stalls the reader.

## 4. Service catalog

The service catalog (native YAML, versioned schema) defines services (id, name,
interface version), their methods, events, eventgroups, cycle-time
expectations, and payload layouts with scaling and units. It is parsed once at
load into precomputed lookups — (service) → name, (service, method) → payload
schema, eventgroup maps, value-table index — built in one pass. An atomic
catalog version counter bumps per load; downstream caches compare and rebuild
without locking the read path.

**AUTOSAR Ethernet Communication Extract (first-class import).** The
sensor-fusion network ships as a real ARXML communication extract — SOME/IP
service-interface deployment, socket-address and socket-connection
configuration, PDU triggering — checked into the repo as the reference
definition of the simulated network. The ARXML importer maps it into the same
in-memory catalog model that native YAML targets, so downstream consumers
(decoders, netsim, Network view) cannot tell which format loaded the catalog.
Import diagnostics are per-element (skipped-with-reason), never
all-or-nothing. FIBEX remains a backlog importer against the same model.

**Runtime import.** The core owns one active catalog. `catalog_import(path)`
parses the file on a worker thread and, on success, replaces the active
catalog and returns `{source, services, signals, diagnostics}`; on a fatal
error (unreadable file, XML syntax error, an extract that yields zero
services) it returns the error and **keeps the previous catalog** — it never
silently substitutes the embedded demo. `catalog_reload()` re-imports the
current source; `catalog_unload()` / `catalog_load()` switch decoding off and
on without discarding the parsed model; `catalog_diagnostics()` returns the
last import's diagnostics. Every diagnostic is `{severity: "error" | "warn" |
"info", path, message}` where `path` is the AUTOSAR element path
(`/Pkg/Sub/Element`) when known and the element name otherwise; the importer
never drops silently — every skipped element yields one diagnostic. The
`catalog:state` event carries `{loaded, serviceCount, signalCount, source,
sourceKind: "embedded" | "file" | "env", errors, warnings, lastError}`; the
UI labels `sourceKind: "embedded"` as the demo catalog. Classic-platform
System Description markers (SERVICE-INSTANCE-COLLECTION-SET, SOCKET-ADDRESS,
PDU-TRIGGERING) produce one error-severity diagnostic naming the variant; the
extract flavour and the counts appear in the Diagnostics report.

**Real-extract conformance.** The importer reads schema-valid AUTOSAR 4.x:
XML attributes (`DEST`, byte-order attributes), references resolved by
absolute path with cross-package short-name collisions diagnosed rather than
last-write-wins, `EVENT-REF` / `FIELD-REF`-based deployment matching with a
diagnosed short-name fallback, decimal / `0x` / `0b` numerals, COMPU-METHODs
in their real `COMPU-INTERNAL-TO-PHYS` / `COMPU-SCALES` /
`COMPU-RATIONAL-COEFFS` form for LINEAR and SCALE_LINEAR (single scale;
multi-scale diagnosed) plus TEXTTABLE value tables, `UNIT-REF` resolved to
UNIT display names, base types keyed on `BASE-TYPE-SIZE` +
`BASE-TYPE-ENCODING` (u8–u64, i8–i64, f32, f64, boolean) instead of names,
FIELDS with their deployments (notifier → event, getter/setter → methods),
BOM / UTF-16 detection, CDATA, a file-size threshold with a clear diagnostic,
and import off the startup path with a progress event.

**Adaptive extracts (SP-027..SP-031).** Real adaptive-platform extracts
describe payloads with C++ implementation data types, not flat element
lists. The importer lays each event's data type out at its SOME/IP
serialized offsets:

- *Data types.* `IMPLEMENTATION-DATA-TYPE` and `STD-CPP-IMPLEMENTATION-DATA-TYPE`
  of category `VALUE` (base type via `SW-DATA-DEF-PROPS`), `TYPE_REFERENCE`
  (followed through `IMPLEMENTATION-DATA-TYPE-REF` / `TYPE-REFERENCE-REF`,
  any depth up to 32, cycles diagnosed), `STRUCTURE` (`SUB-ELEMENTS`, both
  `IMPLEMENTATION-DATA-TYPE-ELEMENT` and `CPP-IMPLEMENTATION-DATA-TYPE-ELEMENT`)
  and fixed `ARRAY` (`ARRAY-SIZE` with `TEMPLATE-TYPE-REF`, or the classic
  single sub-element form). Every leaf becomes one signal named by its element
  path: `Header.Status`, `Objects[1].PosX`; a primitive event type takes the
  event's name. Arrays over 64 elements keep their bytes but are not expanded
  (info diagnostic). A `VECTOR`, `STRING`, `MAP`, `VARIANT` or variable-size
  array ends the fixed layout: the signals before it stay, the event reports
  `layoutComplete: false` and a warning names the member and byte. Base types
  are only diagnosed when an event uses them.
- *Application data types.* An event typed by an application data type is
  laid out from the application side: `APPLICATION-RECORD-DATA-TYPE`
  elements and fixed `APPLICATION-ARRAY-DATA-TYPE` elements
  (`MAX-NUMBER-OF-ELEMENTS`) by their `TYPE-TREF`, and each primitive takes
  its size from the implementation type its `DATA-TYPE-MAP` names while
  keeping its own compu method and unit. A primitive without a map is an
  error that names it; when the record or array itself maps to an
  implementation type, the offsets are taken from there with a warning and
  no scaling. A variable-size application array ends the fixed layout.
- *Units (SP-028).* A data type's own `UNIT-REF` names the unit when its
  compu method names none.
- *Compu methods (SP-028).* The outermost compu method in a reference chain
  wins. `IDENTICAL`, `LINEAR` / `SCALE_LINEAR` / `RAT_FUNC` (degree ≤ 1;
  several scales: the first is used and a warning says so), `TEXTTABLE`,
  `SCALE_LINEAR_AND_TEXTTABLE` (scale plus value table) and
  `BITFIELD_TEXTTABLE` (entries `{mask, value, label}`; a label applies when
  `raw & mask == value`, labels are joined with `|`). Other categories keep
  raw values with a warning instead of dropping the signal.
- *Serialization (SP-029).* `AP-SOMEIP-TRANSFORMATION-PROPS` (adaptive
  schema) or `SOMEIP-TRANSFORMATION-PROPS` reached through a
  `TRANSFORMATION-PROPS-TO-SERVICE-INTERFACE-ELEMENT-MAPPING` (or a
  `TRANSFORMATION-PROPS-REF` on the deployment) set the event's byte order
  (`MOST-SIGNIFICANT-BYTE-LAST` = little endian, default big) and
  `SIZE-OF-STRUCT-LENGTH-FIELD` (1, 2 or 4 bytes before every structure,
  the event's own included, as a `_StructLength` signal). Fixed arrays carry
  no length field. `SIZE-OF-ARRAY-LENGTH-FIELD` and
  `SIZE-OF-STRING-LENGTH-FIELD` (1, 2 or 4; 4 when absent) size the length
  fields of vectors and strings (SP-035). Props mapped onto the event win;
  props mapped onto the service interface or its deployment set the byte
  order of every other event of that service (SP-022).
- *Variable-size members (SP-035).* A `VECTOR`, a variable-size `ARRAY`
  (`ARRAY-SIZE-SEMANTICS` `VARIABLE-SIZE` or a dynamic array size profile),
  a `STRING` and a structure that holds any of them no longer end the
  layout. A vector gets an `_ArrayLength` signal and its elements up to the
  declared maximum (`ARRAY-SIZE` / `MAX-NUMBER-OF-ELEMENTS`, at most 64; an
  info diagnostic when there is no maximum or a larger one) named
  `Name[i].Member`; a string is one signal of base `string` whose value is
  the text (UTF-8, or UTF-16 by BOM; BOM and NUL terminator dropped). Every
  member behind or inside such a member carries `steps`, the walk from the
  payload start to the base its `byteOffset` counts from: `fixed` bytes,
  `skip` a length-prefixed member, `element` i of an array (a fixed `stride`,
  or a `walk` over each earlier element when elements vary in size). A
  structure with a struct length field that holds variable-size members is
  passed by that length, so members a newer version appended are skipped.
  The walk runs per message: an element the message does not carry, or a
  length field pointing past the payload (or past its enclosing array),
  makes that signal and every later one *missing*, never partial. Maps,
  variants and unions still end the layout (`layoutComplete: false`).
  `payloadLength` is the length with every vector and string empty.
- *Bit slices (SP-022).* An integer base type of 1–63 bits
  (`BASE-TYPE-SIZE` not 8/16/32/64) is a packed bit slice: consecutive such
  members are packed in order from the MSB of the current byte (big endian,
  MSB0) or its LSB (little endian, LSB0), the run padded to a whole byte by
  the next whole-byte member or the end of the structure. The signal keeps
  the bytes it spans in `byteOffset` / `byteLen` and `bits: {bitOffset,
  bitLen, bitPosition}` (`bitPosition`: the LSB index in the container those
  bytes form in the signal's byte order, what a rest-bus encoder needs).
- *Ids and versions.* Event ids come from `SOMEIP-EVENT-DEPLOYMENT/EVENT-ID`
  and, for fields, from `SOMEIP-FIELD-DEPLOYMENT/NOTIFIER/EVENT-ID`; the
  notification bit `0x8000` is set whether or not the extract writes it.
  Field `GET` / `SET` method ids become methods `<Field>.Get` / `<Field>.Set`.
  The service's interface version comes from `SERVICE-INTERFACE-VERSION`
  (falling back to the interface's own `MAJOR-VERSION` / `MINOR-VERSION`,
  default 1.0). The instance id comes from the provided service instance,
  or from `REQUIRED-SERVICE-INSTANCE-ID` when the extract only requires the
  service. Methods carry the interface operation's name (`METHOD-REF`).
- *E2E (SP-030).* Protection records (`END-2-END-EVENT-PROTECTION-PROPS`,
  with or without a `SHORT-NAME`, `END-TO-END-PROTECTION` and similar) are
  matched to events through any
  reference they hold to the event or field prototype or its deployment.
  The profile comes from `PROFILE-NAME` (record, referenced profile
  configuration, or the `END-TO-END-TRANSFORMATION-DESCRIPTION` of that
  profile) or `END-TO-END-PROFILE/CATEGORY`, read by its trailing number
  (`PROFILE_04`, `P04`, `E2E_PROFILE_04`); the data id from `DATA-ID`; the
  transformer `OFFSET` (bits) and `UPPER-HEADER-BITS-TO-SHIFT` from the same
  places. The header starts at payload byte `(OFFSET − upper header bits) /
  8`, where the upper header (request id to return code, 64 bits) is assumed
  when `UPPER-HEADER-BITS-TO-SHIFT` is absent and `OFFSET ≥ 64`. Profiles 4
  to 7 insert their header there as leading `E2E_*` signals and shift the
  data signals behind it: P04 `E2E_Length` u16, `E2E_Counter` u16,
  `E2E_DataID` u32, `E2E_CRC` u32 (12 bytes); P05 `E2E_CRC` u16 little
  endian, `E2E_Counter` u8 (3); P06 `E2E_CRC` u16, `E2E_Length` u16,
  `E2E_Counter` u8 (5); P07 `E2E_CRC` u64, `E2E_Length` u32, `E2E_Counter`
  u32, `E2E_DataID` u32 (20). Other profiles are diagnosed and ignored. Each
  event keeps `e2e: {profile, dataId, offsetBits, headerOffset, headerLen,
  dataLengthBits?}` and `payloadLength`, the bytes its signals span (header
  included), so the rest-bus can build a protected PDU from the extract
  alone; a declared `DATA-LENGTH` that disagrees with the layout (counted
  with or without the 8 upper header bytes) is warned, and so is a layout
  longer than `MAX-DATA-LENGTH`.
- Classic System Description sections without a SOME/IP PDU route
  (`SERVICE-INSTANCE-COLLECTION-SET`, `SOCKET-ADDRESS`, `PDU-TRIGGERING`,
  `I-SIGNAL-I-PDU`) are fatal errors only when no service was found; next to
  services they are info.

**Classic System Descriptions (SP-036).** A classic extract describes an
event's payload as an I-signal I-PDU. The importer follows the SoAd PDU
routes: every `SOCKET-CONNECTION-IPDU-IDENTIFIER` (R4.0–4.4, inside a
`SOCKET-CONNECTION-BUNDLE`, whose `SERVER-PORT-REF` names the socket
address) and `SO-CON-I-PDU-IDENTIFIER` (R4.5+, in a
`SOCKET-CONNECTION-IPDU-IDENTIFIER-SET`) with a `HEADER-ID`, read as the
SOME/IP message id `service << 16 | id`, and a `PDU-TRIGGERING-REF` to the
`PDU-TRIGGERING` whose `I-PDU-REF` names the PDU. An id with the event bit
is an event, one without it a method (named only). Service ids 0xFFFF (SD)
are noted once and skipped.

- *Signals.* Each `I-SIGNAL-TO-I-PDU-MAPPING` of the `I-SIGNAL-I-PDU` is one
  signal named after its I-signal. `START-POSITION` counts bits as
  `byte * 8 + bit`, bit 0 the LSB of a byte, and names the LSB of a
  little-endian signal (`MOST-SIGNIFICANT-BYTE-LAST`) and the MSB of a
  big-endian one (`MOST-SIGNIFICANT-BYTE-FIRST`; `OPAQUE` is read as big
  endian), which runs on into the following bytes. Whole aligned bytes
  (8/16/32/64 bits) are plain values, anything else a bit slice (SP-022):
  little endian at LSB0 index `start % 8`, big endian at MSB0 index
  `7 − start % 8`. The width is the I-signal's `LENGTH`; its base type
  (`NETWORK-REPRESENTATION-PROPS`) gives sign (`2C`…), float (32/64 bits on a
  byte boundary only) and boolean; without one it is unsigned. The compu
  method and unit come from the network representation, else from the
  system signal's `PHYSICAL-PROPS`. The event's `payloadLength` is the PDU's
  `LENGTH`.
- *Services.* Name, instance id and version come from a
  `PROVIDED-SOMEIP-SERVICE-INSTANCE` (or `REQUIRED-…`) and the
  `SOMEIP-SERVICE-INTERFACE-DEPLOYMENT` it references (whose
  `SERVICE-INTERFACE-ID` matches), event names from its event deployments by
  `EVENT-ID`; else from an R4.0–4.4 `PROVIDED-SERVICE-INSTANCE` /
  `CONSUMED-SERVICE-INSTANCE` (`SERVICE-IDENTIFIER`, `INSTANCE-IDENTIFIER`,
  `MAJOR-VERSION`, `MINOR-VERSION`) inside an `APPLICATION-ENDPOINT`;
  else the service is `Service_0xNNNN` (warning) and events take the PDU's
  name. A deployment whose service has PDU routes is classic: its payloads
  are the PDUs, never its interface's data types. Event groups
  (`SOMEIP-EVENT-GROUP`, `EVENT-HANDLER`) and endpoints (`10.42.0.40 UDP
  30600`, from the application endpoints and bundle server ports) are not
  in the catalog model: they are one info diagnostic per service.
- *Diagnosed, not read.* A route to a secured, container, multiplexed or
  other non-signal PDU (the event is listed with no signals and
  `layoutComplete: false`), I-signals serialized by a transformer chain,
  signals over 64 bits, mappings without `START-POSITION` or running past
  the PDU (or past 1 MiB, the largest message read, when the PDU has no
  usable `LENGTH`), a PDU `LENGTH` over 1 MiB (ignored), misaligned floats, signal group mappings (their members map on
  their own), unrouted I-signal I-PDUs (one info naming them), a header id
  routed to two PDUs (the first kept). E2E and SecOC of classic PDUs are not
  read. A file holding adaptive deployments and classic routes imports both.

**Signal-based serialization (SP-037).** An adaptive extract (R22-11+) can
deploy a SOME/IP event, or a field's notifier, with `SERIALIZER`
`SIGNAL-BASED` on its `SOMEIP-EVENT-DEPLOYMENT` (or the field deployment's
`NOTIFIER`). Its payload is then an I-signal I-PDU, not the SOME/IP
serialization of the event's data type. The importer follows the
`SERVICE-INSTANCE-TO-SIGNAL-MAPPING`s whose `SERVICE-INSTANCE-REF` names a
provided or required instance of that deployment (a mapping whose instance
cannot be followed applies to every deployment of the event):

- each `SIGNAL-BASED-EVENT-ELEMENT-TO-I-SIGNAL-TRIGGERING-MAPPING` (a field:
  `SIGNAL-BASED-FIELD-TO-I-SIGNAL-TRIGGERING-MAPPING` with
  `NOTIFIER-SIGNAL-TRIGGERING-REF`) maps one element, named by
  `DATA-PROTOTYPE-IN-SERVICE-INTERFACE-REF` (`DATA-PROTOTYPE-IREF` or
  `ELEMENT-IN-IMPL-DATATYPE`: the event or field as root, then context and
  target elements), to an `I-SIGNAL-TRIGGERING`, whose `I-SIGNAL-REF` (or
  `I-SIGNAL-GROUP-REF`) names the I-signal;
- the `I-SIGNAL-I-PDU` whose `I-SIGNAL-TO-I-PDU-MAPPING` places those
  I-signals is the payload (when they sit in several PDUs, the one holding
  most of them, with a warning), laid out exactly as a classic PDU above:
  bit position, length, packing byte order, base type, compu method and
  unit. `payloadLength` is the PDU's `LENGTH`; the event's `pdu` names it.
- A mapped signal is named by its element path inside the event
  (`Speed`, `Climate.Temp`; the event's own name when the whole event is one
  signal); the PDU's other signals (an update bit) keep their I-signal name.
- A signal-based event with no mapping, or whose I-signals no PDU places, is
  listed with no signals and `layoutComplete: false` and a warning: the
  SOME/IP layout would decode the bytes wrongly, so none is guessed. Only the
  explicit `SERIALIZER` makes an event signal-based: signal-to-service
  translation maps SOME/IP-serialized events to the signals of another bus.
  E2E protection props on a signal-based event are warned and not applied.
  Methods have no `SERIALIZER` in the schema and are unchanged. Built from
  the AUTOSAR schema and a synthetic extract only; no tool export was seen.
- Built on a synthetic extract only (`fixtures/arxml/classic-gateway-system.arxml`);
  the shape of a real one is unknown.

**Catalog data model (for consumers).** `Service {serviceId, name,
instanceId, majorVersion, minorVersion, events, methods}`; `Event {eventId,
name, kind, signals, byteOrder, payloadLength, layoutComplete, e2e?}`;
`Signal {name, byteOffset, byteLen, base, byteOrder, factor, offset, unit,
valueTable?, bitfield?, bits?, steps?}` (`base` adds `string`, SP-035). Offsets count from the first byte after the
16-byte SOME/IP header. `Signal::is_e2e_header()` marks the `E2E_*` fields an
E2E stamper writes.

## 5. Payload decode and the dual-decoder contract

Payload decode is specified exactly because two independent decoders once had
to agree bit for bit. Since GR-009 the UI no longer decodes payloads: the
core decoder (`decode` for the detail, `decode_scaled` for the time series,
which must agree) is the only one, and the shared corpus checks it (SP-022).

v1 layout model: fixed-position fields — base types u8–u64, i8–i64, f32, f64 at
byte offsets, big-endian by default with a per-service byte-order override,
plus optional MSB0 bit slices (byte offset + bit offset + width) for packed
flags; physical = raw × factor + offset in f64. A payload shorter than a
field's extent yields *missing* for that signal — never a partial value, never
a panic. Vectors, strings and dynamic structs are placed per message
(SP-035, §4); TLV is deferred.

The decoder is driven by one shared corpus of checked-in test vectors,
`fixtures/decode-vectors.json`, covering floats, signed widths at
sign-extension boundaries, bit slices, byte straddles, the little-endian
override, truncated payloads, vector elements, skipped members and strings.

## 6. DoIP (ISO 13400-2) display (SP-011..014)

DoIP joins SOME/IP, SD and gPTP as a first-class displayed protocol; UDS is
shown as a service-id sub-layer. Transmission, tester roles and full UDS
decode stay out of scope (the PRD v1 non-goal is narrowed to those).

**Header (SP-011):** 8 bytes — protocol version (0x02 ISO 13400-2:2012, 0x03
2019, 0xFF "default" from testers), inverse protocol version (must equal the
bitwise complement of the version, else the message is a header-NACK case
and dissects as `malformed: inverse version mismatch`), payload type (u16),
payload length (u32, sanity-capped at 64 KiB — larger dissects the header and
labels the body truncated). Big-endian throughout.

**Payload types decoded:** 0x0000 generic header NACK (code); 0x0001 vehicle
identification request; 0x0002 by EID (6 bytes); 0x0003 by VIN (17 bytes);
0x0004 vehicle announcement / identification response (VIN 17, logical
address u16, EID 6, GID 6, further-action u8, optional VIN/GID sync status
u8); 0x0005 routing activation request (source address u16, activation type
u8, reserved u32, optional OEM u32); 0x0006 routing activation response
(tester address u16, entity address u16, response code u8, reserved u32,
optional OEM u32); 0x0007 / 0x0008 alive check request / response (response
carries source address u16); 0x4001 / 0x4002 entity status request /
response (node type u8, max open sockets u8, open sockets u8, optional max
data size u32); 0x4003 / 0x4004 diagnostic power mode request / response
(mode u8); 0x8001 diagnostic message (source address u16, target address
u16, UDS payload); 0x8002 / 0x8003 diagnostic message positive / negative
acknowledgement (source u16, target u16, ack/nack code u8, optional echo of
the previous message). Unknown types dissect the header and show the body as
hex. Every code maps to `DOIP_TY_*` in `codes.rs`.

**Classification (SP-012):** UDP port 13400 (source or destination) →
`DoIP`; TCP port 13400 → `DoIP` when the segment payload starts with a valid
DoIP header (version / inverse check, known payload type, plausible length),
otherwise the frame stays `TCP` with its payload labelled "mid-stream" in
the dissection. Boundary-aligned multi-message segments dissect every
complete message in wire order; a trailing partial message is labelled
"continues in next segment". No connection state is kept in this cut —
bounded per-connection reassembly is a backlog item. Identity columns: `sv`
= logical source address, `m` = logical target address (0 when the type has
none), `se` = the UDS service id of a 0x8001 message (-1 otherwise), `po` =
start of the DoIP payload.

**UDS sub-layer (SP-013):** for 0x8001 the dissector adds a `UDS` layer with
the service id and its name (0x10 DiagnosticSessionControl, 0x11 ECUReset,
0x14 ClearDiagnosticInformation, 0x19 ReadDTCInformation, 0x22
ReadDataByIdentifier, 0x27 SecurityAccess, 0x28 CommunicationControl, 0x2E
WriteDataByIdentifier, 0x31 RoutineControl, 0x34 RequestDownload, 0x36
TransferData, 0x37 RequestTransferExit, 0x3E TesterPresent, 0x85
ControlDTCSetting; SID + 0x40 = positive response to the named service; 0x7F
= negative response with the rejected SID and the NRC named), the
sub-function byte where the service has one, the DID for 0x22 / 0x2E, and
the remaining bytes as hex.

**Simulator cast (SP-014):** the sensor-fusion scenario gains a diagnostic
gateway entity on the fusion ECU and a tester node (10.42.0.99, logical
address 0x0E80): vehicle announcement ×3 at start and every 30 s, a routing
activation request / response at 2 s, TesterPresent every 2 s with its
positive response, ReadDataByIdentifier 0xF190 (VIN) every 10 s with its
response — all over real TCP-shaped frames on the virtual switch (UDP for
discovery) so the trace shows a realistic diagnostic session.

## 7. Standard protocol dissection (SP-015..018)

A bench NIC carries far more than the automotive protocols: neighbour
discovery, address configuration, name resolution, time sync over UDP,
switch discovery, streaming, and the occasional HTTP/TLS session. Each of
these is a public, stable wire format; RadEAU classifies and dissects them so
the trace reads like Wireshark rather than "IPv6 · next header 58". Every
class gets its own row token (`codes.rs` 12..28), its identity columns, a
dissection layer, and a fixed-mode key. Column rules for the application
classes: `sv` / `m` = source / destination port, `ty` = message kind, `se` =
a secondary numeric id (or -1); endpoint identity by source IPv4 when present
and by source MAC otherwise (IPv6 addresses live in the dissection).

**Transport over IPv6 (SP-015).** The IPv6 header walk consumes the
extension headers (hop-by-hop 0, routing 43, fragment 44, destination options
60; AH 51 and ESP 50 end the walk with a named layer) and dispatches on the
final next header exactly as IPv4 does: UDP and TCP payloads reach the same
application dispatch (SOME/IP by plausibility, DoIP on 13400, and every class
below), so SOME/IP over IPv6 classifies as SOME/IP. ICMPv6 (58) becomes its
own class; ICMPv4 rows name their type (Echo Request/Reply, Destination
Unreachable + code, Redirect, Time Exceeded).

| Class | Trigger | `ty` / `se` | Row Name · Type | Dissection layer fields |
|---|---|---|---|---|
| ICMPv6 | IPv6 next header 58 | ty = type; se = code | Router Solicitation / Router Advertisement / Neighbor Solicitation / Neighbor Advertisement / Redirect / Echo Request / Echo Reply / MLD Query / MLD Report / MLD Done / MLDv2 Report / Destination Unreachable / Packet Too Big / Time Exceeded / Parameter Problem · code | type, code, checksum; NS/NA target address + flags (R/S/O); RA hop limit, flags, router lifetime; options as a list (source/target link-layer address, prefix information, MTU) |
| IGMP | IPv4 protocol 2 | ty = type | Membership Query / v1 Report / v2 Report / Leave Group / v3 Report | type, max response time, group address; v3 group records (count, record type, source count) |
| DHCP | UDP 67/68 (v4), 546/547 (v6) | ty = v4 option-53 value, v6 message type + 100; se = xid (low 31 bits) | DHCP Discover / Offer / Request / Decline / Ack / Nak / Release / Inform; DHCPv6 Solicit / Advertise / Request / Confirm / Renew / Rebind / Reply / Release / Decline / Reconfigure / Information-request | v4: op, xid, client MAC, yiaddr/siaddr, options (message type, server id, lease time, subnet, router, DNS, hostname, requested address); v6: message type, transaction id, options (client id, server id, IA_NA, DNS servers) |
| DNS | UDP/TCP 53, 5353 (mDNS), 5355 (LLMNR) | ty = DNS_TY_*; se = first question type | DNS / mDNS / LLMNR query · <qtype name> (A, AAAA, PTR, SRV, TXT, CNAME, MX, NS, SOA, ANY) or response · rcode | transaction id, flags (QR, opcode, AA, TC, RD, RA, rcode), counts, questions (name, type, class), answers (name, type, TTL, rdata rendered for A/AAAA/PTR/CNAME/SRV/TXT) — name compression followed, bounded |
| NTP | UDP 123 | ty = mode; se = stratum | NTP client / server / broadcast / symmetric · stratum n | LI, version, mode, stratum, poll, precision, root delay/dispersion, reference id, reference/origin/receive/transmit timestamps (rendered as UTC) |
| SSDP | UDP 1900 | ty = SSDP_TY_* | SSDP M-SEARCH / NOTIFY / response | start line, headers (HOST, NT/ST, NTS, USN, LOCATION, SERVER, CACHE-CONTROL) |
| PTP | UDP 319/320 | ty = message type via the gPTP table; se = -1 | PTP Sync / Follow_Up / Delay_Req / Delay_Resp / Pdelay_* / Announce / Signaling / Management · domain n | the same header fields as gPTP plus the UDP transport (domain, sequence id, flags, correction, source port identity, origin timestamp) |
| LLDP | EtherType 0x88CC | ty = 0 | LLDP · <chassis id> | TLVs: Chassis ID (subtype + value), Port ID, TTL, Port Description, System Name, System Description, System Capabilities, Management Address, organisation-specific (OUI + subtype, hex) |
| AVTP | EtherType 0x22F0 | ty = subtype | AVTP <subtype name> (61883/IIDC, MMA, AAF, CVF, CRF, TSCF, SVF, RVF, AEF, VSF, control/ACF) · stream id | subtype, stream-id-valid, version, sequence number, timestamp valid + avtp timestamp, stream id, stream data length; AAF/CVF format fields when present |
| MACsec | EtherType 0x88E5 | ty = 0 | MACsec · AN n | TCI/AN flags (V, ES, SC, SCB, E, C, AN), short length, packet number, SCI when present; payload "encrypted · n bytes" |
| EAPOL | EtherType 0x888E | ty = packet type | EAPOL EAP / Start / Logoff / Key / ASF-Alert | version, packet type, body length; EAPOL-Key descriptor type + key info flags |
| HTTP | TCP 80 / 8080 / 8000 when the payload starts with a method or `HTTP/` | ty = HTTP_TY_*; se = method code or status | HTTP GET /path / HTTP 200 OK … | request line or status line, headers up to 32 (Host, Content-Type, Content-Length, User-Agent, Server…), body length |
| TLS | TCP 443 / 8443 or any TCP payload starting with a TLS record header (content type 20–23, version 0x03 0x0x) | ty = content type; se = handshake type or -1 | TLS ClientHello · <SNI> / ServerHello / Certificate / Application Data / Alert | record header (type, version, length), handshake type + length, ClientHello version, random, cipher-suite count, SNI, ALPN; ServerHello version + chosen suite |
| SSH | TCP 22 | ty = SSH_TY_* | SSH banner <version string> / SSH packet | banner text or packet length + padding |
| SCTP | IPv4/IPv6 protocol 132 | ty = first chunk type | SCTP <chunk name> (DATA, INIT, INIT ACK, SACK, HEARTBEAT, ABORT, SHUTDOWN, COOKIE ECHO, COOKIE ACK…) | ports, verification tag, checksum, chunk list (type, flags, length; DATA: TSN, stream id, PPID) |
| TFTP | UDP 69 | ty = opcode | TFTP RRQ / WRQ <file> / DATA block / ACK block / ERROR | opcode, filename + mode, block number, error code + message |
| SNMP | UDP 161/162 | ty = PDU type | SNMP GetRequest / GetNextRequest / Response / SetRequest / Trap / GetBulk / Inform / TrapV2 | version, community, PDU type, request id, error status/index, variable bindings (OID · value rendered for INTEGER/OCTET STRING/OID/NULL/Counter/TimeTicks) — ASN.1 BER walked with bounds, never recursed beyond depth 8 |

**Fixed-mode keys:** application classes over UDP/TCP key per flow (source
address:port → destination address:port) like plain UDP/TCP; ICMPv6 per
(source, type); IGMP per (source, type); LLDP per source MAC; AVTP per
(source MAC, subtype); PTP per (source, message type) like gPTP; MACsec /
EAPOL per source MAC. The UI Name/Type tables above are the display
contract; `ty`/`se` never carry strings — names come from tables keyed by
these codes, and the dissection carries the text (hostnames, SNI, paths).

**Discipline:** every decoder is bounded and panic-free on arbitrary input
(random-prefix tests), names are table-driven, unknown types render their
number, and a failed application parse leaves the transport class (UDP/TCP)
with the payload shown as data — never a silent drop or a mislabelled row.
