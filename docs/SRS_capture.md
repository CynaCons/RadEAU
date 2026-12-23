# SRS — Capture Sources and Backends

**Scope:** The channel layer between a frame source and the single capture
reader — the backend enumeration, the pcap/pcapng file and stream source, the
buffered-frame export, the on-disk log, and the dependency/diagnostics probes
that make a bench test debuggable from a pasted report. Product context:
[PRD.md](../PRD.md) §3.5 (channel abstraction), decision D6. Classification
and the batch contract live in [SRS_protocols.md](SRS_protocols.md) §2/§2b;
the streaming bounds in [SRS_streaming.md](SRS_streaming.md). ID prefix: `CP-`.

## 0. Requirements

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| CP-001 | One channel enumeration with static dispatch (no trait object on the read path), one generic reader loop for every backend, per-backend capability flags (direction, timestamp source, transmit) and stable selection ids | Must | Verified | devgen and sim behave identically before and after the refactor (E2E unchanged); a stub backend keeps driverless CI green |
| CP-002 | pcap and pcapng files are read in both byte orders, µs and ns resolution, link types Ethernet, Linux SLL/SLL2, raw IP, loopback (CP-038, v0.1.45) and SocketCAN (CN-005, v0.1.92); an interface of any other link type is skipped and counted, never a garbage trace; a truncated tail delivers every complete record and reports the cut | Must | Verified | Fixture corpus (classic µs, classic ns, swapped, pcapng with `if_tsresol`, truncated tail, Linux SLL) reads or refuses exactly as specified |
| CP-003 | A pcap/pcapng record stream over TCP uses the same parser; backpressure is TCP flow control; end of stream ends the session like end of file | Must | Verified | `tcpdump -w -` piped through a socket renders in Trace with the remote wire timestamps |
| CP-004 | File replay never drops a frame: real-time pacing by record timestamps (50 ms sleep cap) or as-fast-as-possible throttled by the accumulator high-water mark | Must | Verified | A 100k-frame fixture replayed fast yields exactly 100k rows and zero accumulator drops in `capture:stats` |
| CP-005 | End of file/stream ends the session honestly: final stats, link `closed` with the detail `end of file · n frames`, the run control returns to stopped, the trace and frame ring stay inspectable | Must | Verified | E2E: after the fixture ends the app-bar shows Start, rows remain, a row still dissects |
| CP-006 | Buffered-frame export writes the frame ring as classic pcap (ns magic, link type 1, absolute timestamps from the session epoch); reading the export back through the pcap source reproduces the same frames byte for byte | Must | Verified | Round-trip test: sim session → export → pcap source → identical wire bytes and relative timestamps |
| CP-007 | The core writes `radeau.log` (JSONL, rotated) through a buffered writer thread; session lifecycle, link transitions, stats at stop, catalog results, dependency probes and command errors are logged; the reader thread never blocks on the log | Must | Verified | Log lines appear for a start/stop cycle; a write stall on the log file does not change batch cadence |
| CP-008 | Read-only dependency probes report installed / missing / incompatible / blocked with version, path and an official download URL; a diagnostics report command bundles them with build, OS, last session and recent log warnings | Must | Verified | On a machine without Npcap the Npcap row is `missing` with the npcap.com URL; the report copies as plain text |
| CP-009 | Direction comes from pcapng EPB flags when present (inbound → Rx, outbound → Tx) and is `unknown` otherwise; `capture:session` carries the session epoch and the timestamp source | Must | Verified | A pcapng fixture with flags renders Rx/Tx; a classic pcap renders "—" |

## 1. Channel layer (CP-001)

The capture reader owns exactly one **channel** per session. Backends are
variants of one enum with static dispatch — PRD §3.5 forbids per-read virtual
dispatch — behind a single generic reader loop (open → session event → timed
reads polling the stop flag → classify → retain/push → batch cadence → stats
→ close). The devgen and simulator readers become variants of this loop; their
behavior is unchanged and pinned by the existing E2E.

`SourceSpec` (the UI's tagged union) grows: `{kind:"devgen", profile}`,
`{kind:"sim", addr}`, `{kind:"pcap", path, pace: "realtime" | "fast"}`,
`{kind:"pcapStream", addr}`, `{kind:"stub"}`; later `{kind:"live",
interfaceId}` and `{kind:"vector", channelId}`.

Each backend declares **capabilities**: `direction` (whether Rx/Tx is known),
`timestampSource` (`host` | `switch` | `file` | `hardware`), `transmit`
(reserved for v0.7). `capture:session` gains `sessionEpochMs` (wall-clock ms
of relative time 0 — host time at start for devgen/sim/live, the first record's
timestamp for a file) and `timestampSource`, so the Time column can offer a
session/wall toggle and the export can write absolute timestamps.

Channel reads yield one of: a frame (absolute ns timestamp, direction code,
wire bytes), a gap (dropped count, span), idle (timeout, poll the stop flag),
end (of file/stream). Status is one of connecting / up / reconnecting / down
(reason) / ended; the reader maps these onto the existing `capture:link`
states. The **stub** backend answers "no link available" to everything so the
pipeline builds and tests without any driver.

## 2. pcap / pcapng file and stream source (CP-002..005, CP-009)

A pure-Rust reader (`radeau-pcap` crate, no libpcap dependency) recognizes:

- **Classic pcap:** magic `0xA1B2C3D4` (µs) or `0xA1B23C4D` (ns), either byte
  order; 24-byte global header (version 2.4, snaplen, link type); 16-byte
  record headers (ts seconds, ts fraction, captured length, original length).
- **pcapng:** Section Header Block (byte-order magic), Interface Description
  Blocks (link type, snaplen, `if_tsresol`, `if_name`), Enhanced Packet Blocks
  (interface id, 64-bit timestamp in the interface's resolution, captured and
  original length, `epb_flags` direction bits), Simple Packet Blocks (no
  timestamp — the previous frame's timestamp is reused and the record is
  flagged), unknown blocks skipped by their declared length. Multiple
  interfaces are allowed; each becomes a channel label in the endpoint title.
- **Link type:** Ethernet (1) only. Linux cooked (113/276), raw IP, and every
  other type are refused with a diagnostic naming the type — never dissected
  as Ethernet. Frames longer than the declared snaplen are delivered as
  captured and marked truncated in the dissection.
- **Robustness:** a record whose declared length exceeds 256 KiB or the file
  end is treated as the end of usable data; every complete record before it is
  delivered and the cut is reported in the link detail. No panic on any byte
  sequence (fuzz-style test over random prefixes of the fixtures).

**Timestamps:** the first record's absolute timestamp becomes the session
epoch; relative time is computed from it exactly like the simulator's switch
time. **Direction** follows CP-009. **Endpoints** are keyed by address like
every other source (SRS_protocols §2).

**Pacing (CP-004):** `realtime` sleeps to the next record's timestamp with a
50 ms sleep cap so stop stays responsive and clock jumps in the file do not
stall the reader (a gap larger than 5 s is collapsed to 5 s and reported);
`fast` reads as quickly as the accumulator allows — the reader waits when the
accumulator holds more than 3,000 frames (75% of its cap) instead of letting
it evict, so a file replay never drops. A gap record in the source (none in
pcap; possible in a stream forwarder) is passed through as a gap.

**Stream (CP-003):** `pcapStream` connects to `host:port` (the same connect /
timeout / link-state discipline as the simulator link, but no reconnect — a
stream is one session) and feeds the socket bytes to the same parser; TCP flow
control is the backpressure. Stdin is not a source (the binary has no console).

**End (CP-005):** at end of file or stream the reader emits the final stats,
`capture:link {state:"closed", detail:"end of file · n frames"}`, and ends
the session; the UI treats a `closed` link on a running session as the
session having stopped itself: the run control returns to Start, the trace
keeps its rows, the frame ring stays inspectable.

**Fixtures:** `fixtures/pcap/` holds small checked-in files exercising every
branch above, plus `fixtures/pcap/sensor-fusion-5s.pcap` generated
deterministically by `ecu-netsim --write-pcap <path> --duration 5` (seeded,
accelerated, no sockets) — the E2E replays it unconditionally.

## 3. Buffered-frame export (CP-006)

Command `export_ring(path) → {frames, bytes, firstTsMs, lastTsMs}` writes the
current frame ring (SRS_protocols §3b: up to 65,536 frames / 96 MiB, retained
after stop) as classic pcap, ns magic, link type 1, snaplen 65,535, timestamps
`sessionEpochNs + relative`. It runs on a worker thread with a
`capture:export` progress event and refuses while a session is starting;
it may run during a live session (it snapshots the ring under the lock in
bounded chunks). Reading an export back through the pcap source yields the
same frames byte for byte. The UI offers it from the Trace rail (a fifth rail
button, Download glyph, "Export buffered frames as pcap", disabled with the
reason when the ring is empty) and from the Recorder view's Record panel.

## 4. On-disk log (CP-007)

`radeau.log` in the platform app-log directory (`%LOCALAPPDATA%\com.cynacons.radeau\logs`
on Windows, `~/.local/share/RadEAU/logs` on Linux): one JSON object per line —
`{"ts": RFC 3339 ms, "level": "info"|"warn"|"error", "area": "session"|
"link"|"stats"|"catalog"|"deps"|"export"|"cmd", "msg": …, plus fields}` —
through a dedicated writer thread fed by a bounded channel (drop-oldest at
4,096 lines with a counter, so the reader never blocks), 256 KB / 2 s flush,
rotation at 5 MB keeping three files. Logged: startup (version, OS, log path),
every `capture_start` with its `SourceSpec` and outcome, every link
transition, the final stats of every session, catalog import results and
diagnostics count, dependency probe results, export results, command errors.
Log content is also what the Diagnostics report quotes (last 20 warn/error
lines). This file is the seed of the v0.6 core event log; it is not the frame
recording.

## 5. Dependency probes and diagnostics report (CP-008)

`dependency_probe() → [{id, name, enables, status, version, path, detail,
downloadUrl}]` with `status ∈ installed | missing | incompatible | blocked |
not-applicable`, read-only, never loading a capture driver as a side effect:

| id | Windows probe | Linux probe | downloadUrl |
|---|---|---|---|
| `npcap` | `wpcap.dll` under `System32\Npcap`, file version; registry `HKLM\SOFTWARE\Npcap` (`AdminOnly` = 1 → `blocked`, detail names the installer option) | not-applicable | `https://npcap.com/#download` |
| `libpcap` | not-applicable | `libpcap.so.1` / `.so.0.8` resolvable (`ldconfig -p` or library search), version from `pcap_lib_version` when loadable | distro package named in detail; `https://www.tcpdump.org/` |

`diagnostics_report() → string`: app version and build profile, OS, log path,
the dependency rows, the interface list (once live capture lands), the last
session (source, link state, final stats), catalog state (source, services,
diagnostics), and the last 20 warn/error log lines — plain text, ready to
paste. Both commands feed the Settings Dependencies and Diagnostics groups
([SRS_visual_ui.md](SRS_visual_ui.md) §5.7).

## 6. Live capture backend — Npcap / libpcap (CP-010..013)

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| CP-010 | The live backend binds libpcap **dynamically at runtime** (`wpcap.dll` from `System32\Npcap` on Windows, `libpcap.so.1` / `.so.0.8` on Linux) through a hand-written FFI over the functions it uses — no SDK at build time, no link-time dependency, the app launches without the library and every failure is a diagnostic | Must | Verified | Build succeeds on a machine without the Npcap SDK; with the DLL renamed the app starts, the Dependencies row reads Missing, and `capture_start(live)` returns "Npcap not installed" |
| CP-011 | `capture_list_interfaces()` enumerates devices with stable ids (`\Device\NPF_{GUID}` / ifname), friendly descriptions, addresses, up/loopback flags; the loopback device is listed when the library offers it; devices that carry no network frames (D-Bus, Bluetooth, netfilter, USB monitors) are left out | Must | Verified | The list is stable across calls; on this machine it contains the Npcap loopback device |
| CP-012 | A live session opens promiscuous with snaplen 65,535, immediate mode, a 100 ms read timeout (so stop stays responsive), nanosecond precision when negotiable (achieved precision recorded), and a default BPF filter aligned with the classifier that can be widened; every frame is Rx; `capture:stats.kernelDropped` carries `ps_drop` | Must | Verified | Real UDP SOME/IP traffic sent to 127.0.0.1 by the simulator renders as SOME/IP rows through the loopback device; a deliberately tiny snaplen test shows truncated frames flagged in the dissection |
| CP-013 | Privilege and access failures (admin-restricted Npcap, missing CAP_NET_RAW on Linux, device busy) surface as `capture:link {state:"error", detail}` naming the exact remedy, never a crash or an empty trace | Must | Verified | Each failure class is mapped from the library's error string to a remedy sentence with a unit test |

**Design.** A `radeau-livecap` crate wraps `libloading`: it resolves
`pcap_lib_version`, `pcap_findalldevs`, `pcap_freealldevs`, `pcap_create`,
`pcap_set_snaplen`, `pcap_set_promisc`, `pcap_set_timeout`,
`pcap_set_immediate_mode`, `pcap_set_tstamp_precision`, `pcap_activate`,
`pcap_next_ex`, `pcap_stats`, `pcap_compile`, `pcap_setfilter`,
`pcap_freecode`, `pcap_geterr`, `pcap_close` (and `pcap_statustostr`) once,
keeps the library handle for the process lifetime, and exposes a safe
`Device` list and a `LiveCapture` reader. The channel variant `Live` feeds
the generic reader loop with host timestamps (`ts_ns` from `pcap_pkthdr`,
µs or ns per the achieved precision) and `DIR_RX`; the endpoint table keys by
address as for every source. The default filter is `udp or tcp or icmp or icmp6 or igmp or arp or ether proto 0x88f7 or ether proto 0x22f0 or ether proto 0x88cc or ether proto 0x88e5 or ether proto 0x888e or vlan`
(CP-046: ICMP, IGMP, LLDP, MACsec and EAPOL added in v0.1.99, and Settings
says what is left out; TCP and AVTP added in
v0.1.37, CP-033: DoIP, SOME/IP over TCP and AVTP streams were missing from
live traces and their recordings; the DoIP tester matches its messages to captured frames, DG-034); Windows NIC drivers may
strip 802.1Q tags before Npcap sees them — documented in the Dependencies
row detail. `SourceSpec` gains `{kind:"live", interfaceId, filter?}`. The
dependency probe may call `pcap_lib_version` through the same loader (it
opens no device). Verification on this laptop uses the Npcap loopback device
with `ecu-netsim --udp-target 127.0.0.1` emitting real datagrams. The Npcap
loopback device presents BSD loopback framing (`DLT_NULL`: a 4-byte
address-family header before the IP packet); the live source synthesizes an
Ethernet II header for those frames so classification is unchanged; any
other unsupported data link is refused with a diagnostic naming it.

## 7. Continuous pcap recording (CP-014..016)

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| CP-014 | While the record switch is armed, every frame the reader classifies is appended to a classic pcap file (ns magic, link type 1, absolute timestamps from the session epoch) by a dedicated writer thread fed by a bounded queue (8,192 frames, drop-oldest, counted) with a 256 KB / 2 s flush discipline; the reader never blocks on disk | Must | Superseded (by CP-017) | A 60 s simulator session records a file that replays through the pcap source with the same frame count as `capture:stats.received` minus `recordingDropped` |
| CP-015 | Recording is a sub-state of a running session: arming while stopped stores the intent and starts the file with the next session; stopping the session closes the file; the file name is `radeau-<session start yyyyMMdd-HHmmss>.pcap` in the recordings directory (Settings › Recording, default the platform documents dir / RadEAU); the app-bar indicator shows `error` only while bytes are actually being written | Must | Superseded (by CP-018) | Indicator color follows real writes; a write failure surfaces as an inline alert and disarms recording |
| CP-016 | `capture:stats` gains `recordingFrames`, `recordingBytes`, `recordingDropped`; the Recorder view's Record panel shows the active path, frames and bytes live and lists this session's recordings when stopped (true files only) | Must | Verified | E2E: arm, run the sim 5 s, stop → a file exists whose size matches `recordingBytes`; the Recorder list shows it |

Recording writes pcap because it is the format the bench engineer can open
anywhere; §8 moves it to pcapng (decision D10) and §9 adds the replay
transport. Commands: `recording_arm(bool)`,
`recording_dir_set(path)`, `recording_list() → [{path, bytes, frames,
startedMs}]`; events: `recording:state {armed, active, path, frames, bytes,
dropped, error}`.

## 8. pcapng recordings (CP-017..019; decision D10)

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| CP-017 | While recording, every frame the reader classifies is appended to a **pcapng** file by a dedicated writer thread fed by a bounded queue (8,192 frames, drop-oldest, counted) with a 256 KB / 2 s flush discipline; the reader never blocks on disk. The file holds one Section Header Block (`shb_userappl` = `RadEAU <version>`, a comment with source kind, source detail, session start in UTC RFC 3339, timestamp source, and scenario/seed when known), one Interface Description Block per source (link type 1, `if_tsresol` 9, `if_name` = source label) and one Enhanced Packet Block per frame (ns timestamp, captured and original length, `epb_flags` inbound/outbound when the direction is known) | Must | Verified | A simulator session records a file that `tshark -r` reads with zero errors and that replays through the pcap source with `capture:stats.received − recordingDropped` frames |
| CP-018 | Recording is a sub-state of a running session: arming while stopped stores the intent and opens the file with the next session; arming while running opens a file immediately; disarming or stopping closes it. Names are `radeau-<session start yyyyMMdd-HHmmss>.pcapng`, and a file is rotated to `…-001.pcapng`, `…-002.pcapng` when it reaches the rotation size (default 512 MiB, Settings › Recording) — each rotated file is a complete pcapng. The indicator shows `error` only while bytes are being written; a write failure surfaces inline and disarms | Must | Verified | Arm/disarm mid-session produce a closed, valid file; a rotation size of 1 MiB over a stress session yields several valid files whose frame counts sum to the recorded total |
| CP-019 | The EPB timestamp is the session's network timestamp at ns resolution — simulator switch time, NIC capture time, or the original record time when the session itself replays a file — so replaying a recording reproduces every frame's timestamp exactly (PT-008) | Must | Verified | Record a simulator session, replay the file: per-frame timestamps and wire bytes are identical |

## 9. Replay transport (CP-020..023)

A replay is a capture session whose source is a pcap/pcapng file; it emits
through the same batch path, ring and recording rules as live capture, with
transport control on top.

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| CP-020 | Opening a file for replay (`replay_open(path)`) prepares it in one bounded pass off the UI thread: metadata `{path, frames, firstTsNs, lastTsNs, durationNs, interfaces, comment}` and a sparse seek index (one checkpoint per 5,000 frames: byte offset, timestamp, frame number); memory is O(frames / 5,000); progress events for large files | Must | Verified | A 100k-frame fixture opens with frames, duration and 20 checkpoints; a truncated file reports its cut like CP-002 |
| CP-021 | Transport: `replay_play`, `replay_pause`, `replay_step` (exactly one frame while paused), `replay_seek(tNs)`, `replay_set_speed(x)` with x ∈ {0.1, 0.25, 0.5, 1, 2, 5, 10} or `max`; pacing runs against an absolute schedule anchored at (wall clock, file time) and re-anchored on every play, speed change and seek — no accumulated drift; sleeps cap at 50 ms so commands apply within 50 ms; `max` never drops (CP-004) | Must | Verified | At 1× a 5 s fixture plays in 5 s ± 2%; at 10× in 0.5 s ± 10%; pause holds the frame count steady; step adds exactly one row |
| CP-022 | Seek binary-searches the index to the checkpoint at or before the target, skips forward to the target without emitting, clears the UI trace and the core frame ring (one `replay:seek {tNs, frame}` event), then continues in the current state (playing or paused) | Must | Verified | Seek to the middle of a fixture: the first row after the seek is the first frame at or after the target; no earlier frame is emitted |
| CP-023 | `replay:position {state: playing \| paused \| ended, tNs, frame, frames, durationNs, speed}` is emitted at ≈10 Hz while playing and immediately on play, pause, step, seek, speed change and end | Must | Verified | Position events arrive at 8–12 Hz at 1×; one event follows each transport command within 100 ms |

## 10. Decoded JSONL export (CP-024)

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| CP-024 | `export_jsonl(path, from)` writes one JSON object per frame — `{idx, tNs, dir, len, protocol, name, type, key, layers: [{protocol, summary, fields: [{name, value}]}], payloadHex}`, the same dissection as `frame_detail`, catalog-decoded signals when a catalog is loaded — from the core frame ring (`from: "ring"`) or a recording file (`from: {file}`); a streaming buffered writer with bounded memory and `export:progress` events | Must | Verified | Export of the 5 s fixture yields one valid JSON line per frame whose protocol/name match the Trace rows and whose layers match `frame_detail` |
| CP-025 | Window close requested, window destroyed, exit requested, exit and panics are written to `radeau.log` before the call returns (wait for the writer's flush, at most 1 s), in order with the lines queued before them; the app-bar close button logs itself first. (The writer flushes every 2 s, so the reason for an exit was lost.) | Must | Verified | Unit: a `log_now` line and the lines queued before it are on disk when it returns, in well under the 2 s flush; cloud run: closing the app leaves close/destroy/exit lines in the log. v0.1.63 cloud run (debug build, Xvfb): app-bar close with a capture running logged `close button clicked`, `close requested` (held), `close confirmed`, `close requested`, `window destroyed`, `exit requested`, `exit` within 9 ms; without a capture the same five lines; `app_shutdown` logged `exit requested` / `exit`. A SIGTERM, SIGINT or SIGHUP used to end the app with nothing logged; it now logs `signal received` with the signal, then `exit requested` / `exit` (all three checked) |

## 11. Original packet length (CP-026..028)

A capture taken with a short snap length (or a remote capture that cuts bulk
streams to their headers, PLAN v0.1.29) holds fewer bytes per frame than were
sent. RadEAU keeps both lengths: `wire` is the captured bytes, `orig_len` the
length on the wire (pcap `orig_len`, pcapng EPB original length, libpcap
`pkthdr.len`).

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| CP-026 | Every frame keeps its captured length and its length on the wire, from pcap and pcapng files (EPB and SPB), TCP streams, live capture (also after the null/loopback header rewrite) and replay; frame sizes, byte counts and data rates (trace length, `capture:batch` `l`, analysis, topology) use the length on the wire | Must | Verified | Unit: pcap/pcapng readers return `orig_len`; the 5 s fixture rewritten with every frame cut to 64 bytes analyses to the same total bytes, per-sender bytes, conversations and duration as the full file |
| CP-027 | A frame cut by the capture is decoded from the bytes it has: Ethernet, VLAN, IPv4, IPv6, UDP, TCP, AVTP, SOME/IP and DoIP headers parse when the header itself is complete although the declared length runs past the captured bytes; declared lengths are shown as declared. Strict parsing (Truncated on a short buffer) stays for frames captured whole | Must | Verified | Unit: `parse_cut` of IPv4, UDP, SOME/IP keeps header and captured payload; every frame of the fixture cut to 64 bytes keeps its addresses, endpoints and length, SOME/IP/UDP/TCP/AVTP/ARP frames classify identically, and Ethernet, IPv4, IPv6, UDP, TCP and SOME/IP fields inside the 64 bytes dissect to the same values |
| CP-028 | Recordings (pcapng) and the buffered-frame export (pcap) write each frame's length on the wire next to its captured bytes, so reading them back gives the same two lengths | Must | Verified | Unit: both writers round-trip a cut record (`write_cut_record`); a recording of cut and whole frames reads back with their original lengths |

## 12. Remote capture through radeau-relay (CP-029..032)

`radeau-relay` (RB-030..038, [relay.md](relay.md)) also captures: RadEAU
picks **Remote relay** as the capture source, the relay captures on its own
host's interface and streams the packets back over the same kind of TCP
connection. A busy vehicle network carries more than the link to the PC (a
VPN, a shared lab switch, Wi-Fi), so the relay can drop chosen streams and cut
chosen bulk streams to their headers before sending; a cut packet keeps its
length on the wire (CP-026), so sizes and data rates in RadEAU stay true.

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| CP-029 | A live capture read returns within 100 ms when no packet arrives, so stopping a capture on a quiet interface ends at once. (On Linux, libpcap's TPACKET_V3 ring let `pcap_next_ex` block until the next packet whatever the read timeout; the handle is now non-blocking and polled with a 100 ms wait, where libpcap offers a selectable descriptor) | Must | Verified | Unit: three reads on loopback with a filter nothing matches each return none in under 600 ms (before: the first read never returned) |
| CP-030 | Capture source `remote {address, interface, filter?, rules?}` in the app (Settings › Interface › **Remote relay**), automation and MCP: RadEAU connects to the relay, the relay opens `interface` on its host (libpcap, 64 MiB kernel buffer, optional BPF filter) and streams every packet as timestamp, length on the wire and captured bytes in CRC-checked batches (≤ 256 KiB, sent when 64 KiB full or 5 ms old); the trace shows the same frames as a direct capture of that interface. The relay accepts one capture client at a time next to its rest-bus client, stops capturing when the session ends (close, 5 s silence, `CaptureStop`), refuses capture when started with `--no-capture`, and a refused open names the interface and the remedy; protocol version 2 | Must | Verified | Integration: through an in-process relay on loopback, 50 frames equal byte for byte and in order those of a direct capture of the same interface; refusals (`--no-capture`, bad rule, unknown interface, second capture client) are readable; a relay record split at every byte reassembles |
| CP-031 | Reduction rules, one per line, first match decides: `drop <terms>` leaves a stream out, `headers <terms>` keeps Ethernet + VLAN tags + IPv4/IPv6 (with extension headers) + UDP/TCP + a SOME/IP header when one follows (AVTP: its 24-byte stream header; PTP: 34 bytes), `keep N <terms>` keeps N bytes. Terms (all must hold): `udp`, `tcp`, `proto N`, `avtp`, `ether N`, `vlan N`, `host`/`src`/`dst` address or prefix (IPv4 or IPv6), `port`/`sport`/`dport N`, `greater N` (length on the wire ≥ N). A rule that does not parse is refused before connecting, naming its line; packets no rule matches are sent whole | Must | Verified | Unit: parsing and every error kind; first match wins; header lengths for VLAN/IPv4/UDP/SOME-IP (62 bytes), AVTP, IPv6 with a hop-by-hop header, a non-first IPv4 fragment; integration: a dropped stream never arrives, a cut stream arrives as 58 of 1,258 bytes with its length on the wire |
| CP-032 | Losses are counted, never silent: the relay reports, four times a second and once at stop, packets and bytes captured, forwarded, dropped by rule, cut, per-rule packets and bytes, and lost packets — link (its 16 MiB send queue overflowed because the link is slower than the reduced stream), kernel (`ps_drop`) and interface (`ps_ifdrop`). RadEAU shows them under the source in Settings, counts the relay's losses in the Trace **Dropped** chip (as kernel drops) and returns them in `capture_status` (`stats.remote`). A 400 Mbit/s source is followed over a 100 Mbit/s link with no lost packets when the rules bring the stream under the link rate | Must | Verified | Bench (`scripts/relay-capture-bench.sh`, Linux namespaces, tbf 100 Mbit/s): 400 Mbit/s for 20 s, 1,389,338 packets; with `drop udp dport 50000` and `headers udp dport 30501` every kept packet arrived (1,042,599) at ≈ 53 Mbit/s on the link, 0 lost; without rules 1,038,960 lost, all counted as link losses |

Commands and events of §8–§10 are UI verbs and therefore also automation
verbs (PRD §8.1): the MCP tools of PLAN v0.1.15 call exactly these.

## 13. Recorder and replayer check, replay onto the network (CP-033..037)

Requested 2026-12-06 (priority 4): "in case it's not done yet, I want the
recorder to work". Recording (§7–8) and in-app replay (§9) exist since
v0.1.14; this section re-verifies them on current main with the features
added since (cut frames, remote capture, rest-bus and DoIP tester traffic)
and adds **replay onto the network** — sending a recording back out on a
NIC or through radeau-relay with its original timing, the usual meaning of
a replayer on a bench. On 2026-12-06 Constantin answered that in-app replay is enough:
CP-034..037 are superseded (not built) and CP-033 stands alone.

**CP-033 check, 2026-12-06** (debug build, Linux, `scripts/recorder-check.py`;
live and remote through a veth pair fed with `fixtures/pcap/sensor-fusion-5s.pcap`
plus one 1,442-byte UDP frame every 200 frames):

| Source | Live rows | Recorded EPBs | Recorder drops | Replay max: rows, equal, re-recorded identical | Replay 1×: rows, equal, time | DoIP / AVTP / TCP rows | Cut frames kept |
|---|---|---|---|---|---|---|---|
| Simulator (`ecu-netsim`) | 1,564 | 1,564 | 0 | 1,564, yes, yes (0.10 s) | 1,564, yes, 5.08 s | 13 / 505 / — | — |
| Virtual rest-bus (example config) | 1,017 | 1,017 | 0 | 1,017, yes, yes (0.09 s) | 1,017, yes, 5.07 s | — | — |
| Live (`vrec0`, default filter) | 1,564 of 1,569 sent | 1,564 | 0 | 1,564, yes, yes (0.09 s) | 1,564, yes, 5.04 s | 11 / 500 / 9 | — |
| Remote (relay on loopback, `vrec0`) | 1,569 | 1,569 | 0 | 1,569, yes, yes (0.09 s) | 1,569, yes, 5.02 s | 11 / 500 / 9 | 7 of 7 (64 of 1,442 bytes) |

Defects found and fixed: (1) the live source's default BPF (`udp or ether proto
0x88f7 or arp or vlan`) left out TCP and AVTP, so a live trace and its
recording silently lacked DoIP, SOME/IP over TCP and every AVTP stream (533 of
1,569 frames on the first run) while a remote capture of the same interface
had them; (2) with no documents folder (Linux without XDG user dirs) the
recordings folder was the relative path `recordings`, i.e. wherever the app
was started from (`/` from a desktop entry, where writes fail), and a folder
chosen in Settings › Recording was forgotten at restart; (3) `replay_set_speed`
answered "no replay session" between `replay_open` and the first play, so an
agent could only reach `max` after frames had started at 1×. DoIP tester
traffic (v0.1.32) is not on this branch yet; the DoIP frames of the simulator
and of the fixture take the same path and replay equal. Frames the live
default filter still leaves out (LLDP, ICMPv6: 5 per pass of the fixture) are
absent from live and replay alike.

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| CP-033 | Recorder and in-app replay work on current main for every source (simulator, live, remote, virtual rest-bus) and keep original lengths of cut frames; DoIP tester traffic recorded and replayed like any frame. The live default filter keeps TCP (DoIP, SOME/IP over TCP) and AVTP; the recordings folder is never a relative path (documents, else home, else app data) and, with the rotation size, is kept between starts; `replay_set_speed` is accepted between `replay_open` and the first play | Must | Verified | Running app (`scripts/recorder-check.py`, 2026-12-06): each source recorded about 5 s, replayed at max and 1×; every row (time, direction, length, protocol, name, type, key, addresses) equal to the live trace; the max-speed replay recorded again gives the same EPBs (timestamp, direction, lengths, bytes); a remote capture with `keep 64 udp greater 1000` replays its 7 cut frames as 64 of 1,442 bytes. Unit: default folder never relative, folder and rotation restored, speed before play |
| CP-034 | Replay onto the network: a pcap/pcapng recording is sent on a chosen interface (or a radeau-relay) with its original inter-frame timing, at a speed factor, once or looped | Should | Superseded | veth pair: replayed frames byte-identical, inter-frame error p99 < 1 ms on Linux |
| CP-035 | Replay onto the network takes the reduction rule syntax of CP-031 to choose which streams are sent (`drop` / `keep`) | Should | Superseded | Unit + veth |
| CP-036 | Frames cut at capture (CP-026) are refused or padded by an explicit choice, never sent short silently; counters for sent, skipped, late | Should | Superseded | Unit |
| CP-037 | Replay onto the network over MCP (`replay_tx_start {path, target, speed?, loop?, rules?}`, `replay_tx_stop`, `replay_tx_status`) and from the Recorder view | Should | Superseded | Running app over MCP |

## 14. Wireshark captures (CP-038..041)

Requested 2026-12-10 (Constantin): "we have to support Wireshark traces, not
just our own format … someone gives me a Wireshark trace, and I can load
it and replay it." RadEAU's own recordings are pcapng (D10) and the reader
already handles classic pcap and pcapng in both byte orders with
`if_tsresol`. What a Wireshark file from another machine brings that it does not:

- **Link types.** Wireshark on Linux "any" writes Linux cooked capture (SLL,
  113; SLL2, 276 since Wireshark 3.x on newer libpcap); a VPN or tunnel
  adapter writes raw IP (101, 228, 229); loopback writes NULL/LOOP (0, 108).
  CP-002 refuses all of them. Each gets a synthesised Ethernet II header
  (zero MACs unless the cooked header carries one, EtherType from the
  protocol field or the IP version) so classification and every decoder run
  unchanged; the frame detail's first layer names the original link type and
  the synthesised bytes are not counted in lengths. An interface of any other
  link type (802.11, USB, Bluetooth) is skipped; its frames are counted
  in the open summary, the file is not refused.
- **pcapng variety.** Several sections and several IDBs per file,
  `if_tsresol` and `if_tsoffset` per interface, Name Resolution, Interface
  Statistics, Decryption Secrets and custom blocks skipped, EPB comments kept
  for the detail. A frame above 256 KiB (a capture with segmentation offload
  shows 64 KiB "frames") is cut to 256 KiB with its original length kept
  (CP-026) instead of ending the file.
- **Compressed files.** Wireshark saves `.pcapng.gz`; gzip is detected by
  magic, not name, and read as a stream (seek through the checkpoint index
  of §9 restarts the stream).
- **Open summary.** Opening a file shows (and `replay_open` returns) frames,
  interfaces with link type and name, first and last timestamps, skipped
  frames by reason, comments; like capinfos.
- **Fixtures.** Real files written by Wireshark's tools in a cloud run
  (dumpcap/tshark on `any`, on a veth with VLAN 10, `editcap` to nanosecond
  and gzip, `mergecap` of two interfaces) from ecu-netsim traffic; each is
  under 200 KiB, committed in `fixtures/pcap/wireshark/` with the commands
  that made it, and decodes to the same rows as the Ethernet original.

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| CP-038 | Link types Ethernet (1), Linux SLL (113), SLL2 (276), raw IP (101, 228, 229) and BSD loopback (0, 108) are read with a synthesised Ethernet header and their original link type in the detail; interfaces of other link types are skipped and counted, never refuse the file | Must | Verified | Wireshark fixtures for each link type decode to the same protocol rows as the Ethernet original; a file mixing an Ethernet and an 802.11 interface opens with the 802.11 frames counted as skipped |
| CP-039 | pcapng with several sections and IDBs, `if_tsresol` and `if_tsoffset` per interface, NRB/ISB/DSB/custom blocks, EPB comments; frames above 256 KiB cut with the original length kept, not ending the file | Must | Verified | Unit corpus; `mergecap` and offload fixtures |
| CP-040 | gzip-compressed pcap/pcapng read by magic; seek works; the open dialog lists `*.pcap *.pcapng *.cap *.gz` | Should | Verified | Unit; `editcap`-made `.pcapng.gz` replays and seeks |
| CP-041 | Opening a file returns and shows a summary: frames, interfaces (link type, name), time span, skipped frames by reason, comments | Should | Verified | Unit; running app |

### 14a. As built (v0.1.45)

- **Lengths.** The synthesised Ethernet header is 14 bytes; the original
  length of a cooked or raw-IP frame becomes its Ethernet-equivalent length
  (`orig_len - link header + 14`) so Length and cut-frame logic (CP-026)
  agree with an Ethernet capture of the same traffic. Wireshark shows the
  cooked length (2 bytes more for SLL, 6 more for SLL2, 14 less for raw IP).
- **Direction.** SLL/SLL2 packet type 4 (outgoing) is TX, every other is
  RX. Destination MAC is ff:ff:ff:ff:ff:ff for packet type 1 (broadcast),
  else zero; source MAC is the cooked address when its ARPHRD is Ethernet.
- **VLAN.** Linux "any" in SLL2 carries no 802.1Q tag (the kernel strips it
  and libpcap does not put it back; Wireshark shows none either), so VLAN
  columns are empty for such files. SLL v1 files keep the tag.
- **gzip.** Inflated once into `<temp>/radeau-gunzip/<hash of path, size,
  mtime>.pcap` and read from there (the replay index needs real seeks); not
  a stream as §14 planned. Wireshark 4.2's tools cannot write gzip, so the
  `.gz` fixture is `gzip -9` of a dumpcap file.
- **Skipped frames.** Frames of a skipped interface are not numbered, so
  file-mode numbers differ from Wireshark's after the first skipped frame;
  the open summary counts them per link type.
- **Oversize.** A record above 256 KiB is cut to 256 KiB with its original
  length kept; the summary counts the cuts.
- **Index.** Replay checkpoints every 256 frames (was 5,000), each with the
  section header it belongs to; seeking into the second section of a merged
  file used the first section's interfaces before.
- **Fixtures.** `fixtures/pcap/wireshark/` (README lists each file, its tool
  and command line), made by `scripts/wireshark-fixtures/make.sh` with
  dumpcap 4.2 on veth, VLAN 10, `any` and a tun device.

## 15. Recorder and replayer check, second pass (CP-042)

Requested 2026-12-10 (Constantin): "for recorder, replayer, make sure it
works. It's a very important feature." CP-033 (§13) passed on 2026-12-06, but
before the DoIP tester, headless mode and the plot methods landed, and DoIP
tester traffic was never recorded. The second pass runs after v0.1.42–v0.1.45
on main.

**CP-042 check, 2026-12-10** (main at de8562b plus this iteration's fixes,
Linux debug build under Xvfb, fresh settings folder; `scripts/recorder-check.py`,
which gained the modes `doip`, `rotated` and `reopen`; live and remote through
the veth pair `vrec0`/`vrec1` fed with `fixtures/pcap/sensor-fusion-5s.pcap`
plus one 1,442-byte UDP frame every 200 frames, remote with `keep 64 udp
greater 1000`):

| Source | Live rows | Recorded EPBs | Recorder drops | Replay max: rows, equal, re-recorded identical | Replay 1×: rows, equal, time | DoIP / AVTP / TCP rows | Cut frames kept |
|---|---|---|---|---|---|---|---|
| Simulator (`ecu-netsim`) | 1,553 | 1,553 | 0 | 1,553, yes, yes | 1,553, yes, 5.06 s | 6 / 505 / — | — |
| Virtual rest-bus (example config) | 1,017 | 1,017 | 0 | 1,017, yes, yes | 1,017, yes, 5.09 s | — | — |
| Live (`vrec0`, default filter) | 1,564 of 1,569 sent | 1,564 | 0 | 1,564, yes, yes | 1,564, yes, 5.04 s | 11 / 500 / 9 | — |
| Remote (relay on loopback, `vrec0`) | 1,569 | 1,569 | 0 | 1,569, yes, yes | 1,569, yes, 5.00 s | 11 / 500 / 9 | 7 of 7 |

- **DoIP tester traffic** (`doip`: doip-ecu-sim on 127.0.0.1:13400, live
  capture on `lo`, RadEAU's tester 0x0E80 sends `22 F1 90`, `10 03`, `3E 00`,
  `22 12 34` (NRC 0x31), `11 01` (then its recovery probes get four NACK 0x06
  and a positive), and a raw second tester 0x0E81 sends three requests on its
  own connection): 5 of 5 runs after the fixes, the recording replays equal to
  the recorded part of the live trace (201–213 frames, 39 DoIP), the DoIP
  console lists all 13 requests of both testers, the same from the ring and
  from the file read whole. Wireshark (tshark 4.2) counts the same 39 DoIP
  frames in the recording.
- **Rotated recording** (`rotated`, `recording.rotateMib` 1, simulator 50 s):
  three parts (1,048,548 + 1,048,448 + 425,924 bytes; 6,415 + 6,413 + 2,608
  frames); each part opens and replays alone, and the parts in order equal the
  live trace row for row (15,436 of 15,437; the last frame arrived after
  `recording_stop`). The replayer opens one file at a time: playing a rotated
  set as one recording was not built then (it is since v0.1.60, CP-043).
- **Wireshark reads RadEAU recordings**: capinfos reports Ethernet,
  nanosecond resolution, capture application RadEAU, the section comment, and
  the same frame counts as the EPBs; tshark reads every file without a file
  error. Its only expert errors are in the content: 40 gPTP Follow_Up frames
  from ecu-netsim that lack the 802.1AS Follow_Up information TLV (44 instead
  of 76 bytes), already in the committed fixture, and the JSON-RPC traffic on
  port 5555 in a loopback capture, which Wireshark decodes as another protocol.
- **Reopen after a restart** (`reopen`, new app process): `replay_open` of the
  DoIP recording without playing lists all 201 frames in the Trace file mode
  from No. 1 (39 DoIP), the console shows its 13 requests, and the simulator
  recording gives 505 VehicleSpeed samples through `signal_samples`.

Defects found and fixed: (1) **a live capture lost frames on loopback**: the
kernel buffer was libpcap's default of 2 MiB, which in immediate mode holds
about 30 frames on `lo` (64 KiB slots); an agent's large `trace_query` answer
on the same host filled it, and `kernelDropped` was 8–60 per 8 s run; once the
lost frames were the tester's first request and its answer. Live captures now
ask for 16 MiB (`LIVE_BUFFER_BYTES`): 0 kernel drops in 5 of 5 runs. (2) **the
DoIP console stopped at the first lost segment**: a hole in a TCP stream was
only given up once 64 KiB had piled up behind it, which a diagnostic session
never reaches, so every later request of that connection was missing (3 of 13
listed). A hole is now skipped as soon as the other side acknowledges past it
(the bytes reached it, so the capture lost them) and when the connection
closes; a message released from behind a hole keeps the capture time it
became whole, so latencies stay true. The same file now lists 12 of 13 (the
lost request cannot be shown). Seen, not fixed: the gPTP Follow_Up layout of
ecu-netsim above, and one simulator session in which the window took 1,552 of
15,426 frames (`accumulatorDropped` 9,874) right after a restart while the
recording and the core ring kept all of them.

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| CP-042 | `scripts/recorder-check.py` passes on main for simulator, live, remote and virtual sources and for DoIP tester traffic against doip-ecu-sim; a recording rotated into several files replays across them; RadEAU recordings read in tshark and capinfos without warnings; a recording reopened after a restart shows in the Trace file mode, the DoIP console and the Signals view without playing | Must | Verified | Check table in this section with real numbers, including failures |
| CP-043 | A rotated recording plays as one: opening any part of a set (`radeau-<start>.pcapng`, `…-001.pcapng`, `…-002.pcapng` in one folder, `.gz` allowed, same session comment) opens the whole set in order; replay, seek, the time bar, Trace file mode, the Signals whole-file read, the DoIP console, `sd_state`/`ptp_state`/analysis/export on a path treat it as one file with continuous times and frame numbers (the parts are chained as the sections of one pcapng stream); a missing, unreadable or foreign (other session comment) part is named in `set.gaps` and the set ends before it — the parts on each side of a gap are never spliced; `replay_open {path, set?}` (default true; false reads that path alone for every reader until it is opened with set true) returns `set: {parts: [{path, firstFrame, frames}], gaps}`; the Recorder lists the parts and the Trace file strip shows `N parts` and the gap (plan v0.1.60) | Must | Verified | Unit: a 3-part set recorded through the recorder (rotation 1 MiB) from the simulator fixture gives, opened from any part, the same rows, frames, duration, whole-file frames and VehicleSpeed samples as the same frames recorded unrotated; seek across a part boundary; a missing middle part is named and ends the set on both sides; a foreign part is named; `set: false` reads one part. Running app (`scripts/recorder-check.py rotated`, 2026-12-10): a 50 s simulator recording rotated into 5 parts (19,892 frames) opened from its middle part replays as one equal to the live trace (times included), lists No. 1 to 19,892 in the Trace file mode and gives the 5,004 VehicleSpeed samples of its parts read alone |
| CP-044 | An opened capture file can be closed: **Close file** on the replay time bar, or on the Trace file strip while the bar is not shown, (and `replay_close` for agents) stops a replay of that file, leaves the Trace file mode, points the Signals view and the DoIP console back at the frame ring, and selects again the capture source used before the file was opened (else a physical interface when one is configured, else the simulator link); a capture from another source keeps running; the button's tooltip names the source it goes back to (plan v0.1.69, Constantin 2026-12-14: "it wasn't possible to get rid of it and reconnect to a normal stream") | Must | Verified | Unit: `replay::tests::cp_044_close_stops_the_replay_and_drops_the_file` (session stopped, Signals file cleared, `replay:closed` and `capture:state` emitted, play refused after), `replayStore.test.ts` CP-044 (source restored, running replay stopped first, agent close mirrored, fallback to simulator link), `ReplayTimeBar.render.test.tsx` CP-044, `captureSource.test.ts` closeFileTooltip. Running app (2026-12-14, Xvfb): source Simulator link, file opened, Play, **Close file** → session stopped, `replay_status` `{info:null}`, bar gone, Start runs `sim` again and saves `sim`; `replay_close` during a sim capture keeps it running (`stopped:false`); agent `replay_open` + `replay_play` + `replay_close` returns the UI to Simulator link |
| CP-045 | A Linux permission failure gives a command that works for the running program: `setcap` on the binary, or for an AppImage (whose mount drops file capabilities) a start through `setpriv` with ambient capabilities | Must | Verified | Cargo `the_capture_rights_command_names_this_program_cp_045`; the `setpriv` start checked as a normal user on loopback |
| CP-046 | The default live filter includes ICMP, IGMP, LLDP, MACsec and EAPOL, and the filter field says what an empty filter captures and that the rest is left out | Must | Verified | Vitest and cargo on the filter text; captured ICMP on loopback in the running app |
| CP-047 | A capture file cut off inside a frame says so on the Trace file strip and in the Recorder's file summary, also when no whole frame is left | Must | Verified | Checked in the running app with a cut pcap |
| CP-048 | While a capture file is listed and no session runs, the CAN, SD and PTP pages, the Network view's topology and CAN buses, and Analyze read that file, as the Trace and Signals views do; what another source showed is dropped at once, and the last session's counters go | Must | Verified | Unit: the model store drops old data and ignores a late answer; in the running app, open a second file without playing it |
