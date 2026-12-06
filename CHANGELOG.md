# Changelog

All notable changes to RadEAU. Versions follow the iteration numbers in
[PLAN.md](PLAN.md); each release ships `RadEAU-<version>-win64.zip` (Windows,
portable) and `RadEAU_<version>_amd64.AppImage` plus
`RadEAU-<version>-linux-x64.tar.gz` (Linux), built by the release workflow.

## Unreleased

- **Live capture keeps DoIP and AVTP.** The default live capture filter (used when the filter field is empty) now also keeps TCP and AVTP: `udp or tcp or ether proto 0x88f7 or ether proto 0x22f0 or arp or vlan`. Before, DoIP, SOME/IP over TCP and every AVTP stream were missing from a live trace and from its recording, without any count of them, while a remote capture of the same interface showed them (CP-033). Enter a filter in Settings › Interface to narrow it again.
- **Recordings folder.** When the system names no documents folder (Linux without XDG user folders), recordings now go to `~/RadEAU/recordings` instead of a `recordings` folder wherever RadEAU was started from. The folder and rotation size chosen in Settings › Recording are kept between starts (CP-033).
- **Replay speed before play.** `replay_set_speed` is accepted between `replay_open` and the first `replay_play`, so an agent can replay a file at `null` (as fast as possible) from its first frame (CP-033).
- **Recorder check.** `scripts/recorder-check.py` records a source in the running app (simulator, live, remote, virtual rest-bus), replays the file at max and 1× and compares the trace row for row; the max-speed replay is recorded again and compared block for block (CP-033).

## v0.1.30 — 2026-12-05

One build for PLAN iterations v0.1.24 to v0.1.29, the 15 requests of
2026-12-05. v0.1.17 to v0.1.23 were never published as a build (the last
published build is v0.1.16), so this is also the first release with their
changes: see the v0.1.23 and v0.1.17 sections below. `radeau-relay` speaks
relay protocol version 2 from this release on: use the relay and the app from
the same release.

- **C++ fixed-width types import without a base type.** An ARXML extract that declares `uint8_t`, `int16_t`, `uint32_t`, `int64_t` (and `bool`, `float`, `double`) as standard C++ implementation types with no `BASE-TYPE-REF`, or only references them under a path the file does not contain (`/AUTOSAR/StdTypes/uint16_t`), now imports with no errors and all its signals: size and sign come from the type name. Before, each such type was an error and the events using it lost their signals (SP-032). Checked with a synthetic extract, `fixtures/arxml/adaptive-fixed-width.arxml`, not with a real project extract.
- **Cut frames keep their real length.** Every frame now carries both its captured length and its length on the wire, from pcap and pcapng files, TCP streams, live capture and replay. Frame sizes, byte counts and data rates (Trace length column, analysis, topology) use the length on the wire, so a capture taken with a short snap length shows the true data rate instead of the snap length's (CP-026). Recordings and pcap exports write the original length back out, so a recording of a cut capture stays cut but correct (CP-028).
- **Cut frames still decode.** A frame cut by the capture is decoded from the bytes it has: Ethernet, VLAN, IPv4, IPv6, UDP, TCP, AVTP, SOME/IP and DoIP headers, addresses, ports and service/method ids are shown as for the whole frame, with the lengths the frame declares (CP-027). Its detail starts with a **Frame** layer, `64 of 1514 bytes captured` (TR-021). Content past the cut (SD entries, catalog signals beyond the captured bytes, PTP over UDP) is not invented: those frames keep their transport and ports.
- **Resizable Trace columns.** Drag the right edge of any Trace column header to resize it (double-click restores the default, arrow keys step 10 px); widths are kept between starts. When the columns are wider than the window the table scrolls sideways, and an open frame detail stays pinned to the visible width. Resizing never redraws the table, so expanded frame details stay open while you drag (TR-022, TR-023).
- **Maximum frame rate.** Settings › Performance has a **Maximum frame rate** setting: 30, 60 or 120 fps or unlimited, default 60, kept between starts. Plots and the frame-rate clock obey it, so on a 144 Hz or faster screen the window draws at about 60 fps instead of the panel rate. The app-bar fps tooltip and `ui_stats` add the display's own rate (`displayHz`) and the cap in force (`maxFps`). On a screen at or just above the cap (a 60 Hz panel under the default 60) every frame draws, so the cap never costs frames there. The capture feed is not slowed by the cap (LM-005).
- **Search the signal list.** A search box above the signal list keeps the signals whose name contains every typed word, in any order and ignoring case (`speed front` finds `VehicleSpeedFrontLeft` and `FrontRightWheelSpeed`). Matching events open, the header shows `n of N`, and Escape or the clear button restores the full list. Above 500 matches the first 500 rows show, with a note to type more (GR-011).
- **Resizable side lists.** The signal list and the plotted signals list each have a drag handle on their right edge (220–720 px and 180–560 px; arrow keys step 16 px, double-click resets), so long names can be shown in full. The widths come back after a restart (GR-010).
- **Drop a signal on the plotted signals list.** The list highlights while a signal from the catalog is dragged over it, and the drop plots the signal in the first pane. Drops on the plot work as before (GR-012).
- **Move a signal between plot panes.** With the plot split in two, dragging a row of the plotted signals list onto the other pane moves the signal there. This did nothing before: the row offered only a move and the panes only accepted a copy, so the drop was refused (MG-005).
- **No wrapping in a narrow signal list.** Ids, event counts and units keep their width; long service, event and signal names are shortened with an ellipsis and shown in full on hover, so every row stays one line high (GR-013).
- **Sample markers show every captured sample.** With the Sample markers option on, both chart engines draw a dot at every captured sample at every zoom level (4 to 8 px, always wider than the line); before, dots disappeared above 2 samples per pixel, so with real traffic they were almost never visible. Rows where a signal only holds its previous value (another event's frame) get no dot, and an isolated sample between gaps now gets one (GR-014).
- **Measurement cursors on the Signals plot.** Press on the plot to set cursor 1, drag and release to set cursor 2. Each pane shows both times, Δt, and every visible signal's value at both cursors with the difference; Escape clears them. Panning moves to the middle mouse button or Shift + left drag; wheel zoom, the hover cursor, double-click Fit All and drops are unchanged (GR-015, GR-016).
- **Settings stick between starts.** RadEAU now keeps the capture source, the rest-bus target of the last start and the last rest-bus config in `settings.json` in its config folder, and brings them back at start: after a restart, Start works without setting anything again. A config opened from a file is reloaded from that file; one built from the catalog, sent inline or edited comes back as it was left. The last network description imported from a file is imported again. Anything that cannot come back (a moved file, an interface that is gone) is named on the Rest-bus page instead of failing silently (VU-031).
- **Rest-bus presets.** Simulation → Presets lists saved rest-bus configurations with their message and node counts and save time; save the current rest-bus (edits, signal values and catalog-added messages included), load one back, delete one. **Save as preset…** and **Export…** are also on the Rest-bus page; Export writes the current rest-bus to a config file of your choice. A saved rest-bus, reloaded after a restart, sends the same frames byte for byte (RB-024, RB-025).
- **Add from catalog: sender and destination.** The form now sets the sending station (a node of the loaded rest-bus, or a new one by MAC, IP and name), the source port, and the destination IP, port and MAC (required for a unicast IP). `restbus_catalog_add` takes the same `sender` (RB-026).
- **Dock icon on Linux.** At its first start, the AppImage installs `radeau.desktop` and the RadEAU icon (32 to 512 px) in `~/.local/share` when they are missing, so docks show the right icon. A moved AppImage is followed; a user's own entry or a package's entry is never touched. `RADEAU_DESKTOP_ENTRY=0` turns it off (VU-032).
- Automation and MCP: `settings_get`, `restbus_presets`, `restbus_preset_save`, `restbus_preset_load` (AU-014).
- **Capture another host's network through radeau-relay, reduced to fit the link.** Pick **Remote relay (another host)** as the capture source (Settings › Interface, or `capture_start {"kind":"remote"}`): the relay captures on its host's interface and streams the packets to RadEAU, where they show like any capture. Rules, one per line, run on the relay before sending: `drop udp dport 50000` leaves a stream out, `headers udp greater 1000` or `headers avtp` cuts bulk streams to their headers, `keep 128 host 10.0.0.7` keeps a fixed length. Cut packets keep their length on the wire, so sizes and data rates stay true. Counters under the source show what the relay captured and sent (now and peak Mbit/s), what the rules left out, and what was lost, by the link, the kernel or the interface; losses also count in the Trace **Dropped** chip. Measured in Linux namespaces: a 400 Mbit/s source followed over a 100 Mbit/s link with 0 lost packets once the camera stream was dropped and point clouds cut to headers. The relay protocol is now version 2, so RadEAU and radeau-relay must come from the same release; `--no-capture` turns capture off (CP-029..032, AU-015). See `docs/relay.md`.
- **Stopping a live capture on a quiet interface no longer hangs.** On Linux the capture read waited for the next packet whatever its timeout, so Stop hung until traffic arrived. Reads now return within 100 ms (CP-029).

## v0.1.23 — 2026-12-04

One build for PLAN iterations v0.1.18 to v0.1.22. v0.1.17 was never published
as a build, so this is also the first release with the v0.1.17 changes: the
rest-bus simulation, the deeper automotive decode, the full-width Trace and the
movable window (see the v0.1.17 section of CHANGELOG.md).

- Rest-bus messages built from the catalog: **Add from catalog** binds a SOME/IP event of the loaded network description; its payload is encoded from named signal values with the catalog layout and byte order, the interface version comes from the catalog, and an E2E Profile 6 header (CRC-16/CCITT-FALSE, length, counter) is stamped on every send. Messages without signals keep their raw hex (RB-018, RB-019, RB-022).
- Live signal editing on the Rest-bus page (slider and field, value-table choice, bitfield flags) and through automation and MCP: `restbus_catalog_add`, `restbus_signals`, `restbus_set_signal`, `restbus_export`. Edits apply on the next send; alive counters, session, E2E counter and SecOC freshness carry over (RB-020, RB-023).
- UdpNm layout options: node id and CBV at byte 0, byte 1 or off, with NodeId, ControlBitVector and PNC bits as named signals; the trace decodes NM with the same layout instead of assuming the node id at byte 0 (RB-021, SP-023).
- **Real adaptive AUTOSAR extracts import with signals.** C++ implementation data types (structures, fixed arrays, type-reference chains) become signals at their SOME/IP serialized offsets, named by element path (`Objects[1].PosX`); linear, text-table and bitfield compu methods; per-event byte order from the SOME/IP transformation props; event ids from deployments and field notifiers; E2E profile 4–7 headers become leading `E2E_*` signals. Each event keeps its E2E profile, data id, transformer offset and payload length, so the rest-bus can build a protected PDU from the extract alone.
- **Tool-shaped adaptive extracts import cleanly.** A second, larger synthetic extract (three services, 79 signals) written from the AUTOSAR schema the way tools export it found six importer defects, all fixed: events typed by application data types now get their signals through the data type mapping (scaling and units from the application types); `AP-SOMEIP-TRANSFORMATION-PROPS` set byte order and struct length fields (they were ignored, so little-endian events decoded as big endian); E2E event protection props without a `SHORT-NAME` are read (they were skipped); a data type's own `UNIT-REF` names the unit; a service that is only required takes its instance id from the required instance; methods take the interface operation's name. No project data went into the fixture, and it is not a substitute for a real extract.
- **E2E Profile 6 checked against an independent reference.** The frames the rest-bus sends for a P06-protected catalog event equal, byte for byte, reference messages built from the profile's specification with a separate CRC implementation (`fixtures/e2e/gen_p06_reference.py`). Profiles 4, 5 and 7 are decoded but still not stamped.
- **Large frame details scroll smoothly.** Expanding a Trace row whose detail (protocol layers and signals) is taller than the view no longer makes the list jump and drop the open row once its header scrolls out. The table kept fixed 32 px rows after a row opened and never counted the detail row, so the open row was dropped as soon as its first line left the view. Rows are now always measured with the detail included, and a detail that scrolls fully away comes back with the same layers open (TR-020).
- **The logo is in color.** The raft is wood (brown planks and logs), the wave is dark red and the R stays near-black, in the app bar, the About dialog and every app, window and installer icon. `scripts/recolor-logo.py` paints it from the black ink master kept in `design/radeau-logo-ink.png`; `npx tauri icon app-icon.png -o src-tauri/icons` regenerates the icon set.
- **Catalog over MCP.** `catalog_import`, `catalog_status` and `catalog_signals` let an agent load a network description and look up signal layout without the UI. A failed import names its first errors and keeps the active catalog.
- **Signals view plots real data.** The Signals view lists the signals of the loaded catalog; drag one onto a pane and it plots live from the decoded SOME/IP events of the running capture or replay. One or two stacked panes share the time axis and cursor; wheel zoom (X, Y or both), drag pan, Fit All, autoscale, live follow with a 5 s to 300 s window, pause, and point markers when zoomed in. Charts draw with WebGL2 and fall back to Canvas automatically.
- **Readable frame detail.** An expanded Trace row now opens with every protocol layer folded to one line (protocol and summary); click a layer for its fields. Decoded signals stay open, and a value-table signal shows its label (e.g. `Drive`) beside the scaled value.
- **Frame-rate readout.** While a capture or replay runs, the app bar shows the renderer's fps; the tooltip and the new `ui_stats` automation/MCP method add long frames, batches per second and the last batch's age, so a renderer falling behind a fast capture is visible. A frame counts as long when it exceeds 1.5× the median of its 1 s window.
- **Exit reasons are always logged.** Window close, window destroyed, exit and panics reach `radeau.log` before the call returns, and the app-bar close button logs itself first. Before, the 2 s background flush often lost the last lines.
- **Close asks first while running.** Closing the window while a capture or the rest-bus runs asks before stopping it.
- **Network topology from traffic.** The Network view's Topology panel draws the network RadEAU sees as a live diagram: one node per MAC address with its name (scenario, LLDP or well-known group), IPs, VLANs, SOME/IP services offered and consumed and roles (gPTP grandmaster, DoIP, bridge), and a link with direction arrows for every pair that talks. It builds up while a capture or replay runs, from any source. Pan, zoom, drag to pin, select a node for its details. Agents get the same data with the new `topology_snapshot` MCP tool.
- **Rest-bus on another host's network.** `radeau-relay`, a ~1 MB sidecar shipped with the app, runs a rest-bus on a host on a lab network the PC is not on. Pick **Remote relay** on the Rest-bus page (or `restbus_start {"kind":"remote"}`): RadEAU hands the relay the config and live edits over TCP, the relay sends on its own clock, and its counters show in the table. UDP mode needs no root; raw mode injects the frames exactly as configured (VLAN tag, MACs) with `cap_net_raw`. The relay listens on loopback only (use an SSH tunnel), refuses multicast and broadcast unless allowed, and stops as soon as RadEAU disconnects. See `docs/relay.md`.

## v0.1.17 — 2026-12-03

### Highlights

- **Rest-bus simulation.** Load a rest-bus config (JSON; an example ships with the app) and RadEAU sends its PDUs cyclically: SOME/IP events, SOME/IP-SD offers, AUTOSAR UdpNm, SoAd PDU containers, plain UDP and raw Ethernet, from named nodes with their own MAC, IP and VLAN. Alive counters, SOME/IP sessions and SecOC (AES-128-CMAC) are updated on every send; frames are built once and patched in place, so thousands of messages cost little CPU. Transmit on a NIC through Npcap/libpcap, or on a virtual bus that shows straight in the Trace. Enable, retime, edit payloads and send once while running, from the Simulation view's **Rest-bus** page or through six new MCP tools (`restbus_*`).
- **Deeper automotive decode.** Every SOME/IP header field named; SOME/IP-SD entries and options in full; gPTP message bodies with the 802.1AS Follow_Up TLV and the AUTOSAR Time Synchronization sub-TLVs (time/status/user-data CRCs, offset time domains); UdpNm, PDU containers and SecOC (with MAC verification) on the ports and PDUs a loaded rest-bus config declares.

### Fixes

- **The Trace fills large screens.** On wide windows (e.g. 2560×1440) the trace table stopped at about 1,600 px and left the rest of the window empty. It now spans the full width at any size: columns keep their widths, Payload takes the extra room, and Δ global / Δ per key / Ch / Pin sit at the right edge. Narrow windows still scroll horizontally.
- **The window can be moved again.** Only a few pixels of padding in the title bar started a window drag, so on Ubuntu (and elsewhere) grabbing the title bar did nothing. The whole bar, including the RadEAU title, logo and the empty space around the session title, now moves the window and double-click maximizes; buttons, the session title field and the record switch still act as controls.

## v0.1.16 — 2026-10-13

RadEAU becomes AI-first: an agent can drive everything the operator can and see every frame.

### Highlights

- **Agent access (MCP).** `radeau-mcp`, shipped next to `radeau`, is an MCP stdio server: an agent (Claude Code, Codex, any MCP client) starts and stops capture on any source, records, opens and replays recordings, queries the trace (filters, paging), fetches any frame's full dissection, gets statistics and analysis, and exports decoded JSONL. The app serves the matching loopback JSON-RPC endpoint (`127.0.0.1:5555`; a non-loopback bind requires a token and an allowlist). Everything an agent does shows in the UI — run control, record switch, replay bar — and an **Agent** chip marks a connected agent. See the README, "Agent access (MCP)".
- **Trace analysis.** One bounded pass over the buffered trace or a recording: protocols, endpoints and conversations; SOME/IP per service/method with per-sender cadence (mean, p50, p99, jitter), gaps and request/response latency; SD offer lifecycles with reboot detection; gPTP Sync cadence and grandmaster; traffic bursts. Available to agents (`trace_analyze`, `service_summary`, `timing_report`) and in the Network view (**Analyze buffered trace**).
- **pcapng recordings and a replay transport.** Recordings are pcapng (session metadata in the section comment, direction flags, network timestamps at ns resolution, size-based rotation, arm/disarm mid-session). Replays open with a seek index and play at 0.1×–10× or as fast as possible, with pause, single-step and seek from the replay time bar. Any recording or the buffered trace exports as decoded JSONL.
- **Faster, leaner UI.** Hidden views do no work, only the Trace table follows the stream, and Trace ingestion and projection cost scales with what arrived instead of the 200,000-row history (Trace script time at 5,000 frames/s cut from 365 to 140 ms/s in the development build, long tasks gone). The core's frame path runs 26% faster with the same output. Performance budgets are enforced (`npm run test:perf`).
- **Engineering base.** Strict TypeScript, ESLint, clippy (pedantic on the codec crates), rustfmt, cargo-deny (a quick-xml advisory fixed), an independent code review with every finding fixed or answered (`docs/reviews/v0.1.13-code-review.md`), coverage raised (UI 49% → 82%, core 75% → 81%), and requirement traceability enforced in CI (`docs/TRACEABILITY.md`, 168 requirements).

## v0.1.12 — 2026-08-30

First published build.

RadEAU is an automotive Ethernet network analyzer: a native Rust core with a WebView user interface (Tauri 2, React, TypeScript) that captures, classifies, dissects and records SOME/IP, SOME/IP-SD, gPTP and DoIP traffic alongside the standard protocols a bench NIC carries. It ships with `ecu-netsim`, a deterministic simulator of a sensor-fusion network with a gPTP grandmaster, used for demos, fixtures and end-to-end tests.

v0.1.12 is a bench build for Windows laptops, with a CI-built Linux AppImage: everything needed to capture from a NIC, a pcap file or the simulator, read the trace like Wireshark, decode SOME/IP payloads against an AUTOSAR extract, and bring a capture home as a pcap. Charting, live topology, transmission and automation are not yet functional (see Known limitations).

### Highlights

- **Trace view.** Every frame a source delivers becomes exactly one row; the classifier never drops silently. Two table modes: *Fixed* (default, rewrite-in-place per key with a pin column and a live per-key cycle time) and *Sequential* (append, follows the tail, configurable history window). Per-column filters for Service:Method, Name, Protocol and Direction with a `Filtered · shown/total` chip. Session or wall-clock time column. A Dropped chip appears whenever frames were lost, with an accumulator / gap / kernel / recording breakdown in its tooltip; a Recording chip shows while a pcap is being written. Received, emitted, dropped, gap and malformed counters and a per-class line live in Network › Connection.
- **Layered dissection.** Expanding a row fetches the frame from a bounded raw-frame ring (65,536 frames / 96 MiB, retained after stop) and renders a per-protocol layer tree with field rows and a hex dump with offsets. Parse failures keep the transport layer and show the payload as data.
- **Catalog-driven decode.** An AUTOSAR Ethernet communication extract (ARXML, adaptive-platform flavour) is imported at runtime through a file picker, preloaded from the `RADEAU_CATALOG` environment variable at startup, or embedded from `catalog/sensor-fusion.arxml`. Service, event and field names appear on trace rows; the dissection shows a decoded signal table (name, raw hex, raw decimal, scaled value, unit) using COMPU-METHOD scaling and TEXTTABLEs. Every skipped element is a visible diagnostic; a failed import reports its error and leaves the previously active catalog in place rather than switching silently.
- **Four capture sources** behind one static-dispatch channel layer: simulator link, pcap/pcapng file, pcap record stream over TCP, and a live interface via Npcap/libpcap bound at runtime (no SDK, no link-time dependency).
- **pcap in, pcap out.** Continuous pcap recording while capturing (armed record switch, bounded drop-oldest writer thread, 2 s flush, live counters in the Recorder view; a writer error disarms the switch). Recordings default to `Documents\RadEAU\recordings` as `radeau-YYYYMMDD-HHMMSS.pcap`; the directory is editable in the Recorder, which lists the 50 newest files (frame counts omitted above 64 MiB). Export of the buffered frame ring to pcap at any time, and replay of any recording through the pcap source. Exports and recordings are classic pcap with the nanosecond magic.
- **Bench diagnostics.** Settings › Dependencies probes Npcap, libpcap, the Vector XL Driver Library and the Vector driver package (Installed with version, Missing, Blocked when Npcap was installed admin-only, N/A for the other platform's library; a button opens the official download page). Settings › Diagnostics produces a copyable plain-text report (version, build profile, OS, log path, dependency probe results, catalog source and service count, and the last 20 warning/error lines of the log). The core writes a JSONL log to `%LOCALAPPDATA%\com.cynacons.radeau\logs\radeau.log`, rotated at 5 MiB with `radeau.log.1` to `.3` kept; if the log queue overflows, a "log lines dropped" line records the count.
- **Bounded streaming.** Frames flow core → UI as columnar batches on a 16 ms deadline cadence with 3-credit backpressure and a 4,000-frame drop-oldest accumulator; drops are counted and displayed, never hidden.
- **Honest UI.** Views and settings whose backend has not landed show an explicit empty state or a disabled control labelled with the version it arrives in. Two exceptions remain in this build: the Signals view explorer lists a static placeholder catalog (not the imported ARXML), and the Transmit-only switch in Settings › Interface is a visual stub with no effect.

### Protocols decoded

29 protocol classes, each with its own row identity, Name/Type tables, fixed-mode key and dissection layer.

**Automotive**
- SOME/IP — header, message types (notification, request, request-no-return, response, error), session id; classified on any port by header plausibility, VLAN-tagged, over IPv4 and IPv6
- SOME/IP-SD — Offer / Find / StopOffer / Subscribe / StopSubscribe / SubscribeAck / SubscribeNack, entries (options are length-checked but not decoded)
- gPTP (IEEE 802.1AS over Ethernet 0x88F7) — Sync, Follow_Up, Pdelay_Req, Pdelay_Resp, Pdelay_Resp_Follow_Up, Announce, Signaling
- PTP over UDP 319/320 (IEEE 1588, any transportSpecific)
- DoIP (ISO 13400-2) over UDP and TCP 13400 — header NACK, vehicle identification requests and announcement (VIN, logical address, EID, GID), routing activation, alive check, entity status, power mode, diagnostic message and ACK/NACK, with a UDS service-id sub-layer (session control, DIDs, DTC read, security access, routine control, download set, TesterPresent, positive responses, NRC)

**Network and transport**
- Ethernet II, 802.1Q and QinQ (0x88A8) VLAN tags, ARP
- IPv4, ICMPv4 (named types and codes), IGMP v1–v3
- IPv6 with extension-header walk (hop-by-hop, routing, fragment, destination options; AH/ESP terminate), ICMPv6 including NDP (RS/RA/NS/NA with options) and MLD
- UDP, TCP, SCTP (common header and chunk walk)

**Applications**
- DHCPv4 (options) and DHCPv6
- DNS, mDNS, LLMNR (compression-safe names, questions and answers)
- NTP, SSDP, TFTP, SNMP v1/v2c (bounded BER walk)
- HTTP (request/status line, headers), TLS (record and handshake; ClientHello SNI and ALPN, ServerHello cipher suite), SSH (banner and packets)

**Layer 2**
- LLDP (TLV walk), AVTP / IEEE 1722 (subtypes, stream id, sequence, timestamp, AAF format fields), MACsec SecTAG, EAPOL and EAPOL-Key

**Fallback classes** — other UDP, other TCP, other IPv4 protocol, other EtherType, malformed (runt) frame. Every decoder is bounded and panic-free on arbitrary input.

### Capture sources

Chosen in Settings › Interface; the app-bar run control starts and stops the session everywhere. The release build defaults to Physical interface when Npcap is installed and to pcap file otherwise.

- **Simulator link** — TCP client to `ecu-netsim`'s monitor link (default `127.0.0.1:5560`): JSON handshake carrying node names and addresses, then length-prefixed binary records with switch nanosecond timestamps; gap records on simulator overflow; reconnect with backoff. Records and the handshake are each capped at 64 KiB, so a misbehaving peer cannot exhaust memory.
- **pcap file** — pure-Rust reader for classic pcap (both byte orders, µs and ns) and pcapng (SHB/IDB/EPB/SPB, per-interface resolution); Ethernet link type only, other link types refused with a diagnostic. Paced by record timestamps (*realtime*: inter-record gaps honoured up to 5 s, longer gaps collapsed and counted in the end-of-file summary) or *fast* (throttled by the accumulator so nothing drops). Records over 256 KiB end the file as a truncated tail; oversized unknown pcapng blocks are skipped. End of file ends the session with a summary (frames, collapsed gaps, truncation) and returns the run control to Start; rows and dissection stay available.
- **pcap stream** — the same parser over a TCP connection to `host:port` (for example a remote `tcpdump -w -` piped through a socket), preserving remote wire timestamps.
- **Physical interface** — runtime-bound `wpcap.dll` (Npcap) on Windows or `libpcap.so` on Linux: interface picker with stable ids and refresh, editable BPF filter (default `udp or ether proto 0x88f7 or arp or vlan`), promiscuous and immediate mode, nanosecond precision when negotiable, kernel drop counters from `pcap_stats`, and privilege/access failures mapped to a remedy sentence. The Npcap loopback device (BSD `DLT_NULL` framing) is supported.
- **Dev generator** — seeded synthetic SOME/IP/SD/gPTP frames at idle/normal/stress/burst rates; debug builds only, absent from the release build.

Timestamps are host time for live capture, switch time for the simulator, and file time for pcap. Direction is Rx for live and simulator frames (live capture labels every frame Rx, including frames the host itself transmitted); pcapng files with EPB direction flags show Rx/Tx, classic pcap files show `—`.

### Simulator (ecu-netsim)

`ecu-netsim` generates a fully serialized sensor-fusion network on a nanosecond-stamped virtual switch and serves it over the monitor link on `127.0.0.1:<port>`.

- **Cast:** camera 10.42.0.11 (CameraObjects 0x1101, ObjectList every 33 ms), radar 10.42.0.12 (RadarTargets 0x1102, 50 ms), lidar 10.42.0.13 (LidarClusters 0x1103, 100 ms, 802.1Q VLAN 10 on UDP port 30501), dynamics 10.42.0.14 (VehicleDynamics 0x1104, 10 ms), fusion 10.42.0.20 (FusedObjects 0x1201: FusedTrackList 50 ms, FusionStats 1 s; gPTP grandmaster), a DoIP tester at 10.42.0.99 and a second PTP clock candidate at 10.42.0.30.
- **Traffic:** cyclic SOME/IP events with payloads encoded per the checked-in ARXML extract (deterministic waveforms), SD offers, gPTP Sync/Follow_Up, ARP request/reply pairs, ICMPv6 NDP (RS/RA/NS/NA), a periodic runt frame, a DoIP vehicle announcement plus a tester session (routing activation, TesterPresent cycle, periodic ReadDataByIdentifier), and standard background traffic on fixed schedules: mDNS, DHCPv4/v6, NTP request/response, LLDP every 30 s, an AVTP AAF stream at 100 Hz, PTP-over-UDP Announce and Sync from the second clock candidate, an HTTP GET/response and a TLS handshake.
- **CLI:** `--monitor-port N` (default 5560), `--seed N` (deterministic traffic), `--udp-target IP` (additionally emits the SOME/IP, SD and DoIP discovery datagrams from real host sockets bound to source ports 30490 / 30501 / 13400, falling back to ephemeral ports with a warning, so a live NIC or the loopback device sees real traffic; raw-Ethernet classes and DoIP over TCP stay monitor-only), `--write-pcap PATH --duration SECONDS` (accelerated, socket-free fixture generation), `--version` / `-V`, `--help` / `-h`.

### Known limitations

- **Windows x64 portable zip is the bench-tested artifact.** The Linux AppImage and tarball are built by CI from the same sources; the libpcap binding's platform-independent parts are unit-tested, but the Linux build has not yet been exercised on a bench, and there is no macOS build or capture backend.
- **Live capture requires Npcap**, installed separately from npcap.com with "Restrict Npcap driver's access to Administrators only" left unchecked. RadEAU never bundles a driver and never elevates. Windows NIC drivers may strip 802.1Q tags before Npcap sees them (noted in the Npcap dependency row).
- **The default live BPF filter** keeps UDP, gPTP, ARP and VLAN-tagged frames; widen or clear it in Settings › Interface to capture TCP-based classes (DoIP over TCP, HTTP, TLS, SSH) and untagged L2 classes (LLDP, AVTP, MACsec, EAPOL) on a live NIC.
- **Vector XL (VN56xx) attach is not available.** The backend needs the XL Driver Library header, which is not part of this build; the Dependencies panel already probes `vxlapi64.dll` and the driver package. No hardware timestamping on any source; live timestamps are host time.
- **Signals view is a placeholder**: the chart engine has not landed, the plot area is an empty drop target, and the signal explorer shows a static placeholder catalog rather than the imported ARXML. Network view shows a truthful Connection panel only; Topology, SD monitor and PTP status are empty states. Simulation and Automation views are empty states. Settings groups Performance (v0.8), Automation (v0.7), Memory (v0.8) and the two Diagnostics switches (v0.6) are disabled and labelled; the Transmit-only switch is a stub that toggles nothing.
- **DoIP over TCP** is dissected per segment without per-connection reassembly; mid-stream segments are labelled as such. SOME/IP-TP segmentation, SOME/IP over TCP and multicast eventgroup handling are not decoded. gPTP BMCA state is not tracked.
- **ARXML import** covers adaptive-platform Ethernet communication extracts (service interfaces, SOME/IP deployments, events, fields, linear COMPU-METHODs, TEXTTABLEs). Classic System Descriptions are detected and refused with a diagnostic. Nested records, arrays, strings, bitfields and per-service byte-order overrides are not decoded. Import is through the file picker; drag-and-drop is pending.
- **Recording is pcap only** (no decoded recording format, no paced replay controls beyond the pcap source's realtime/fast pacing). Recording is unavailable when the capture source is itself a pcap file. Because exports and recordings are classic pcap, they carry no direction when replayed. Bounds: frame ring 65,536 frames / 96 MiB, accumulator 4,000 frames, recording queue 8,192 frames; overflow is counted and displayed. The endpoint table holds 255 addresses per session, after which new addresses share an overflow bucket.
- **Line-rate behaviour is not yet validated** on a 1000BASE-T1 bench; the Fixed-mode collapse is rebuilt per publish and is a known hardening item.
- **Nothing persists across launches:** capture source, addresses, BPF filter, trace filters and the recording directory all return to defaults; no automation server, no node plane, no transmission.

### Portable build contents and how to run

`npm run build:portable` produces `dist-portable/RadEAU-<version>-win64.zip` (`tauri build --no-bundle` with the UI embedded, plus a release `ecu-netsim`). The zip contains:

| File | Purpose |
|---|---|
| `radeau.exe` | RadEAU release app (embedded UI, no dev server) |
| `ecu-netsim.exe` | Companion ECU network simulator for a local demo |
| `sensor-fusion-5s.pcap` | Short fixture for Settings › Interface › pcap file replay (1,578 frames; SOME/IP, SD, gPTP, ARP, DoIP over UDP and TCP, TCP, ICMPv6, DHCP, DNS, NTP, PTP, LLDP, AVTP, HTTP, TLS) |
| `sensor-fusion.arxml` | Sensor-fusion service catalog extract |
| `README-portable.md` | Target-machine instructions |

**Prerequisites (Windows 10/11):** the WebView2 runtime (present on updated Windows); Npcap for live NIC capture. Vector VN hardware is not supported yet; the Dependencies panel only reports whether the XL Driver Library and driver package are installed.

**Linux:** `chmod +x RadEAU_<version>_amd64.AppImage` and run it; the tarball carries `ecu-netsim`, the fixture and the catalog extract. Live capture binds the distribution's `libpcap` at runtime and needs the usual packet-capture privileges.

**Run:**
1. Unzip and double-click `radeau.exe`. No Node, Rust or Visual Studio is required on the target machine. The app never opens a console window; all diagnostics go to the log file and the Diagnostics report.
2. Optional local demo without a bench: in a terminal next to the files, `ecu-netsim.exe --monitor-port 5560 --udp-target 127.0.0.1`, then Settings › Interface › Simulator link at `127.0.0.1:5560` and Start from the app bar.
3. Optional live demo through Npcap: with the Npcap loopback adapter installed, run the same `ecu-netsim.exe --udp-target 127.0.0.1` command, choose Settings › Interface › Physical interface, pick the loopback adapter and Start; the SOME/IP, SD and DoIP UDP traffic arrives as real captured frames.
4. Or replay the bundled fixture: Settings › Interface › pcap file, browse to `sensor-fusion-5s.pcap`, pace *fast*, Start.

**First-run checklist:** Settings › Dependencies (confirm Npcap) → Settings › Interface (Physical interface / Simulator link / pcap) → Start → Export buffered frames as pcap from the Trace rail or the Recorder view when a capture is worth keeping.

**Reporting a problem:** copy the Settings › Diagnostics report, attach `%LOCALAPPDATA%\com.cynacons.radeau\logs\radeau.log`, and attach a pcap export of the buffered frames when useful.

### Verification

- **Unit tests.** 220 Rust test functions across the workspace (app core 91, `radeau-proto` 89, `ecu-netsim` 15, `radeau-pcap` 9, `radeau-livecap` 8, `radeau-catalog` 8; counted from source, one of them ignored by default) covering codec round-trip vectors, random-prefix no-panic tests, a byte-exact regression vector recorded from a live simulator session, the ARXML fixture corpus (`fixtures/arxml/`) and the pcap fixture coverage test; 217 vitest cases in 25 files on the UI side, including a test that pins the Rust and TypeScript protocol-code tables against each other. `npm run ci` runs typecheck, unit tests, theme-token sync, colour-literal and requirement-ID lints, and the unused-dependency check.
- **E2E smoke (`scripts/e2e-smoke.mjs`, `npm run test:e2e`).** Launches the real debug binary hidden on a random Chrome DevTools Protocol port with a per-run WebView2 profile and drives it through the DOM. Phases: shell mounts; run gate with Fixed-mode default (rewrite-in-place verified by row fingerprints) and Sequential growth; simulator-link session with handshake-derived endpoint names and the Network Connection panel showing Connected; layer-by-layer dissection of a live frame with `frame_detail` timings and an event-loop lag sampler; catalog-driven content (names on rows, decoded signal table, no malformed layers); per-column filtering with chip counts and the filtered empty state; DoIP dissection with UDS fields; ICMPv6 Router Advertisement, DNS, TLS ClientHello and LLDP spot checks; a no-malformed sweep across every protocol class; Settings › Dependencies and Diagnostics report; pcap file replay to end-of-file with the wall-clock time toggle; live loopback capture through Npcap of `ecu-netsim --udp-target` traffic (skipped honestly when Npcap or the loopback device is absent); and continuous pcap recording (arm, run, stop, file present with matching size, Recorder list).
- **Release-bundle E2E (`scripts/e2e-release.mjs`, `npm run test:e2e:release`).** Launches the zipped `radeau.exe` with the dev server confirmed down, and asserts: window title, About dialog reporting build profile *release* and a version, no Dev generator option in the Interface select, four Dependencies rows, fixture replay producing rows including a DoIP row, the session ending itself at end of file with the run control back to Start and the rows retained, and the Network view showing Closed · end of file.
