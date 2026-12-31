# RadEAU — Implementation Plan

**Goal:** Build RadEAU, a high-performance automotive Ethernet network analysis
tool (SOME/IP, SOME/IP-SD, gPTP), per [PRD.md](PRD.md). Native Rust core + WebView
UI (Tauri 2), custom WebGL2 chart engine with Canvas2D fallback, no-decimation
rendering, bounded-everything streaming, and a companion ECU Network Simulator
(`ecu-netsim`) — a simulated sensor-fusion network (camera / radar / lidar /
vehicle-dynamics / fusion ECUs) that is the default data source, the fixture
generator, and the demo.

**Philosophy:** Plan before code. Everything bounded. Batch across IPC. Measure,
then gate in CI. Visual identity first: the shell, the views, and the chart
subsystem are reproduced to the established design before protocol work begins —
charts develop against a synthetic signal source, and live data is wired into
finished views, not the other way around. This PLAN.md is operated via the
powerplan MCP server as the single writer; append-only, one active iteration at
a time.

**Stack:** Tauri 2 (Rust core), React + TypeScript + Vite, custom WebGL2 engine +
wrapped Canvas2D fallback, `ecu-netsim` Rust simulator sharing protocol codec
crates with the core, Node/Playwright-over-CDP E2E harness, Python 3.10+ tooling.

---

## v0.1 — Foundation and visual identity

**Goal:** Repo scaffold, documentation backbone, canonical build, CI skeleton,
and the complete visual identity of the application — frameless shell, theme,
and every view — reproduced with static mock data before any protocol work.

### v0.1.0 — Project initiation (COMPLETE)
- [x] Write PRD.md (product requirements, architecture, performance bounds, methodology)
- [x] Write PLAN.md (this file) in powerplan-compatible format
- [x] Register the powerplan MCP server in project `.mcp.json`
- [x] Rework PRD.md Ethernet-first: SOME/IP + SD + gPTP domain model, ECU Network Simulator (PRD §7), Network view, CAN demoted to backlog
- [x] `git init`; `.gitignore`, `LICENSE`, `README.md` skeleton with the canonical build command
- [x] Record decisions D1–D9 from PRD §11 in `docs/decisions/`
- [x] Scaffold Tauri 2 + React + TypeScript + Vite shell and the Rust workspace (app core, `ecu-netsim`, shared protocol codec crates)
- [x] CI skeleton: typecheck, unit suite, unused-dependency check, duplicate-ID check
- [x] Create the requirement-ID index file for docs/SRS_*.md (single allocator for requirement/plan/test numbering; CI fails on duplicates)
- [x] Smoke test: `npm run tauri dev` launches without console errors
- [x] Restructure documentation: PRD slimmed to product level; software specifications split into docs/SRS_<functionality>.md (visual_ui, graphing, streaming, protocols, ecu_netsim)

### v0.1.1 — App shell + visual identity (COMPLETE)
- [x] Write `docs/SRS_visual_ui.md`: complete visual identity contract — tokens, typography, shell geometry, per-view composition, motion policy, a11y, VU-001..026
- [x] Theme token source of truth per SRS_visual_ui.md §2 (dark-only) generated into the MUI theme + CSS custom properties; raw-color-literal lint (VU-001, VU-002)
- [x] Frameless window with custom titlebar via the thin desktop-API wrapper; UI loads in a plain browser (inert no-ops, valid unsubscribe handles, bounded startup-race retries)
- [x] Docked navigation + current-view state: no router, mount-once keep-alive, two-phase navigation, suspend/resume contract scaffold for every view
- [x] Static view skeletons with representative mock data: Trace, Network, Signals, Recorder, Simulation, Automation, Settings (PRD §3.7)
- [x] Smoke test: navigate all views with zero console errors

### v0.1.2 — View visuals to parity (static + dev data) (2026-08-28 — closed on bench-proto pivot; open visual tasks deferred to backlog) (COMPLETE)
- [x] Trace view visual: virtualized protocol-aware table (arrival + network time, endpoint, protocol, service/method, message type, session, return code), column filtering UI, pause/resume, expandable payload decode rows — mock frames
- [x] Network view: Connection panel with TRUE data only (active source, link state, counters from the session store; attached node-plane clients with session states once §8.3 lands) + honest empty states for topology/SD/PTP panels until live decode feeds them (v0.5) — no mock states (SRS_visual_ui §1.5)
- [x] Dev frame generator (PRD §3.8): seeded basic Ethernet/IPv4/UDP frames, configurable rate + bursts, streamed through the single batched event shape into the Trace view — landed early with the full streaming slice: `radeau-proto` framing codecs (Ethernet II/IPv4/UDP build + bounded parse, round-trip vectors), Rust `devgen` source (seeded, idle/normal/stress/burst profiles up to 5,000 fps, compiled out of release builds), deadline cadence + 4,000-frame drop-oldest accumulator + 3-credit backpressure (PF-001..004 in SRS_streaming.md §0), columnar `frames:batch` event, browser-mode TS mirror of the generator, and the Trace view wired live via a bounded trace store (200k-row ring, adaptive 50/100 ms flush, real paused-buffered count). Mock frames removed.
- [x] Tune Trace under load with the dev generator: flush cadence, virtualization, filter responsiveness at high frame rates — first pass done: E2E smoke harness (`scripts/e2e-smoke.mjs`, `npm run test:e2e`) launches the real binary hidden on a random CDP port + per-run profile and asserts shell visibility, trace navigation, live capture start, and rows streaming (27+ rendered); binary is windowed-subsystem in all profiles (no console pop); adaptive 50/100 ms flush verified under the 800 fps normal profile. Stress/burst-profile soak tuning remains for v0.3.1 perf-gate work.
- [x] Product mark: real RadEAU logo (R + wave + raft emblem) cropped/masked from the original, wired into app bar, startup overlay, About dialog, and the full Tauri icon set; original kept in design-reference/ (untracked)
- [x] Trace table modes per SRS_visual_ui §5.2: Fixed (default — rewrite-in-place per (service,method) key, (protocol,source) for SD/gPTP; pinned-first ordering; pin column; per-key delta as live cycle time) + Sequential (append, follow tail); mode + history window in the display-settings popover [delegated: Grok]
- [x] Global run gate per SRS_visual_ui §4.3: the app-bar run control owns the capture session (starts reading from the selected interface, stops it everywhere); Trace rail capture button becomes a mirror; source selection shared session config editable only while stopped; nothing renders dynamically while stopped (browser devgen mirror included); E2E asserts the stopped-state stillness [delegated: Grok]
- [x] Frame dissection, core side (SRS_protocols §3b): bounded raw-frame buffer in the capture reader (both sources), frame_detail command returning the ordered layer tree + full bytes via radeau-proto codecs [delegated: Codex]
- [x] Trace row expansion = Wireshark-style layer dissection (SRS_visual_ui §5.2): collapsible per-protocol sections with field rows, hex payload with offsets, on-demand fetch, honest evicted/browser states [delegated: Grok]

### v0.1.13 — Clean pipeline + stable base — frontend render discipline, static checks, reviews, tests, ASPICE traceability (2026-10-13 — perf gate + E2E green; 140 reqs traced (78 Verified); coverage UI 82% / Rust 81%) (COMPLETE)
**Goal:** Before recording/replay and agent access, make the existing app a fast, clean, stable base. Part 1: one lean backend→frontend pipeline (JSON IPC kept as-is) with no redundant transforms, no re-renders or repaints that aren't needed, proven by measured render/paint budgets. Part 2: static checks, an independent code review sweep, test gaps closed, and ASPICE-style traceability — every SRS requirement maps to code and a test, and the specs describe the software as it is. Replanned 2026-10-12 on user direction: graphing (v0.2) moves after the agent-access ladder v0.1.13–v0.1.16.
- [x] Measure first: render/paint baseline under netsim load — per-component render counts per frames batch (React Profiler in the E2E), commit and long-task timings, Chrome DevTools paint-flashing + performance trace per view; numbers committed as the baseline [agent: claude]
- [x] Pipeline audit end to end (backend batch → emit → listener → store → selector → component): one ingestion point, no double parsing, copying or re-mapping of rows, UI updates coalesced to animation frames; JSON stays the wire format [agent: claude]
- [x] Re-render discipline: stable selectors and memoized rows, virtualized lists render only visible rows, stats ticks update only their own chip, hidden keep-alive views do zero work, no store-wide subscriptions [agent: claude]
- [x] Repaint discipline: CSS containment on the trace and panels, no layout thrash (read/write batching), compositor-only animations, no full-surface repaints on a row append [agent: claude]
- [x] Backend lean pass without format changes: per-frame allocations and copies in classify → dissect → ring, accumulator lock hold time, emit cadence and batch sizing, serialize each batch once [agent: claude]
- [x] Perf regression gate in the E2E: render-count and flush-time budgets per view asserted against the committed baseline [agent: claude]
- [x] Static checks: strict TypeScript flags, ESLint with react-hooks + no-floating-promises, clippy (pedantic on the hot crates), cargo-deny/audit, knip + unused deps — all green in CI [agent: claude]
- [x] Independent code review sweep by area (core capture/classify/dissect, protocol crates, frontend runtime stores, views) with every finding fixed or recorded with a reason [agent: claude]
- [x] Tests: coverage reports (cargo llvm-cov, vitest coverage) and gaps closed on the hot path and the runtime stores [agent: claude]
- [x] ASPICE traceability: generated requirement → implementation → test matrix from the SRS docs, a CI check that every requirement has a Status and a test, orphan code and requirements flagged; missing specs written (SRS_trace_view TR-) and SRS rows amended to match the shipped software [agent: claude]

### v0.1.14 — Recording + replay — pcapng recordings, paced replay with transport controls (2026-10-13 — E2E records pcapng + replays (pause/step/seek/max) green; perf gate green) (COMPLETE)
**Goal:** Recording and replay pulled forward from v0.6.0. Recordings are pcapng written by the Rust core from raw frame bytes (decision D10, amending PRD §6 JSONL frames; JSONL stays the event-log format and an on-demand decoded export). Replay paces against an absolute schedule with seek, speed and step, through the same pipeline as live capture.
- [x] Decision D10 recorded (pcapng for frame recordings, JSONL for the event log and decoded export) + PRD §6 and SRS_capture amended [agent: claude]
- [x] pcapng writer on the existing buffered recorder thread: section/interface blocks per source, ns timestamps, session metadata in comments; start/stop mid-session; size/time rotation; sanitized timestamped names [agent: claude]
- [x] Replay prepare on the blocking pool: metadata, duration, scrub timestamps, sparse seek index (1 checkpoint / 5,000 frames) for pcap and pcapng [agent: claude]
- [x] Replay worker: absolute-schedule pacing, 50 ms sleep cap, speeds 0.1×–10× + as-fast-as-possible, pause/resume/single-step; same batched path as live with a replay source label [agent: claude]
- [x] Seek rebuilds the ring without re-emitting the skipped frames; 10 Hz position events, immediate on seek [agent: claude]
- [x] Recorder view wired: recordings list, open/replay, transport controls, scrub bar, live recording stats [agent: claude]
- [x] Decoded JSONL export of a recording or the ring (one frame per line: summary, dissection, payload hex) for agents and grep [agent: claude]
- [x] Core event log (JSONL): session lifecycle, source transitions, recording start/stop/rotate, drop and gap counters, faults — buffered writer with size-capped rotation [agent: claude]
- [x] E2E: netsim capture recorded → replayed at 1× and max speed → seek → row-for-row match with the live session; the file opens in Wireshark (tshark check when available) [agent: claude]
- [x] Network timestamp (ns) carried per frame in the pcapng recording (packet-block option), populated from switch time where the source has it (decision D3, PT-004) [agent: claude]

### v0.1.15 — Agent access — automation core + radeau-mcp (2026-10-13 — E2E agent phase via radeau-mcp green; release bundle ships radeau-mcp) (COMPLETE)
**Goal:** RadEAU becomes AI-first: an agent sees and controls everything — capture, recording, replay, and the full trace — through an MCP server. The running GUI app hosts a loopback automation server (PRD §8.1); a radeau-mcp stdio binary bridges agents (Claude Code, Codex, …) to it, and the UI shows what the agent is doing. Pulled forward from v0.7.1.
- [x] Spec first: SRS_automation.md (AU-) — command set, MCP tool catalog, paging/size bounds, error model, security posture [agent: claude]
- [x] One command layer in the core shared by Tauri commands and the automation server (UI-verb parity: anything the UI can do, an agent can do) [agent: claude]
- [x] Loopback JSON-RPC automation server (TCP 5555): connection cap, request size limits; external bind rejected at startup unless token + allowlist (PRD §8.1) [agent: claude]
- [x] radeau-mcp stdio binary bridging MCP to the automation server, shipped in the portable zip and AppImage tarball, with a Claude Code / Codex config snippet in the README [agent: claude]
- [x] MCP control tools: capture_list_sources, capture_start/stop, capture_status; recording_start/stop, recording_list, recording_export_jsonl; replay_open, replay_play/pause/seek/set_speed, replay_status [agent: claude]
- [x] MCP trace visibility tools: trace_query (protocol/endpoint/name/time-window filters, paging, compact row summaries), frame_detail (full dissection + hex), trace_stats — bounded, agent-sized responses [agent: claude]
- [x] Agent mirroring in the UI: agent-connected indicator, actions reflected in session/recorder state, agent commands in the event log [agent: claude]
- [x] E2E: scripted MCP client captures from netsim, records, replays, seeks and queries; answers checked against the trace [agent: claude]

### v0.1.16 — Trace analysis — for agents and the UI (2026-10-13 — fixture within 1%; E2E agent analysis 32.99 ms; Network snapshot) (COMPLETE)
**Goal:** Give agents answers, not just rows: one-pass analytics over the live ring or a recording file, exposed as MCP tools and in the UI. The signal-array analysis mode for charts (PRD §6) stays with graphing.
- [x] One-pass analytics engine over the ring or a recording file (blocking pool, bounded memory): per-protocol and per-endpoint statistics, conversations [agent: claude]
- [x] SOME/IP service/method summaries, request/response latency, cyclic event period + jitter, gaps and bursts [agent: claude]
- [x] SD lifecycle summary (offers, subscriptions, TTL expiry, reboots) and PTP sync summary [agent: claude]
- [x] MCP analysis tools: trace_analyze, service_summary, timing_report — over live or recorded traces [agent: claude]
- [x] Analysis panel in the UI showing the same reports [agent: claude]
- [x] E2E: analysis of a netsim recording with known schedules matches the expected periods, latencies and counts [agent: claude]

### v0.1.17 — Rest-bus simulation + full-stack automotive decode (2026-12-03 — released; workspace tests, clippy and cargo-deny green; app run on the virtual bus at 200 frames/s; Windows E2E and Npcap bench still open) (RELEASED)
**Goal:** Simulate the rest of the bus: configured PDUs — SOME/IP events, SD offers, UdpNm, SoAd PDU containers, SecOC, UDP, raw Ethernet — sent cyclically, robustly and at high volume on a NIC or a virtual bus, and a trace that decodes the whole stack down to AUTOSAR time sync and SecOC. Requested 2026-12-03 ahead of the graphing iterations. Spec: docs/SRS_restbus.md (RB-001..017), SP-023..026, SD-008, PT-009/010.
- [x] radeau-restbus crate: versioned JSON config with field-level validation, frame templates compiled once, drift-free heap scheduler with missed-slot accounting, alive counters, SOME/IP + SD sessions, IPv4/UDP checksum refresh — allocation-free per send [agent: claude]
- [x] SecOC (AES-128-CMAC, truncated freshness/MAC) on SOME/IP payloads, UDP PDUs and container PDUs; decode hints so the trace verifies it [agent: claude]
- [x] Transmit paths: Npcap/libpcap `pcap_sendpacket` on a dedicated handle; in-process virtual bus + `virtual` capture source; TX tagging of our own frames on live capture [agent: claude]
- [x] Runner thread (sleep then yield-spin, Windows 1 ms timer resolution), Tauri commands, automation methods and six radeau-mcp tools (restbus_*) [agent: claude]
- [x] Simulation view → Rest-bus page: open/example, target picker, start/stop, live per-message table with enable/cycle/payload edits and send-once [agent: claude]
- [x] Trace decode: every SOME/IP header field named; SD entries + options; gPTP bodies, 802.1AS Follow_Up TLV and AUTOSAR TimeSync sub-TLVs; UdpNm; SoAd PDU containers; SecOC split + MAC verification [agent: claude]
- [x] Fix: title bar drag region covered only the bar's padding (Tauri's bare `data-tauri-drag-region` ignores clicks on children) — bar is now `deep`, controls opt out with `"false"`; window moves on Ubuntu (VU-008) [agent: claude]
- [x] Fix: trace table stopped at its columns' total width (~1.6k px) on large screens — table is now full-width, Payload absorbs spare width, Name/Type/Service:Method widened so fixed layout never truncates the simulator's names (TR-018) [agent: claude]
- [ ] E2E (Windows): load example → virtual bus → Trace shows UdpNm / PDU / SecOC verified rows; same through radeau-mcp (restbus_* tools)
- [ ] Bench measurement on Windows + Npcap: lateness and frames/s at the example and at 2,000 messages; Npcap send queues if pcap_sendpacket is the ceiling
- [ ] Next on request: AUTOSAR E2E profiles (CRC + counter), SOME/IP method servers, SD subscribe handling, ARXML → rest-bus generation
- [ ] Replace chrono (RUSTSEC-2026-0543, unmaintained; ignored in deny.toml for now) with jiff or time in dissect.rs timestamps and recording.rs file names

### v0.1.18 — Tool-shaped adaptive AUTOSAR NCD import + catalog over MCP
**Goal:** Requested 2026-12-04. Import adaptive AUTOSAR extracts in the shape tools export them (before: many errors and no signals) with per-event E2E settings, and let an agent load a description and look up signal layout without the UI. Spec: SRS_protocols (ARXML import), SRS_automation (catalog methods). Done when a real-shape adaptive fixture imports with zero errors and every serialized element becomes a signal.
- [x] ARXML adaptive import: C++ implementation data types (structures, fixed arrays, type-reference chains) become signals at their serialized offsets, named by element path. Done when: a nested struct/array fixture yields one signal per leaf with dotted/indexed names and offsets matching a hand-computed layout [agent: claude] — done: `fixtures/arxml/adaptive-r19.arxml`, test `adaptive_extract_lays_out_signals_at_serialized_offsets_sp_027` (SP-027)
- [x] Compute methods: linear, text table and bitfield per signal; byte order per event from the SOME/IP transformation properties; event IDs taken with the notification bit. Done when: unit vectors cover each compute method and both byte orders, and event IDs match the extract (0x8000 bit set) [agent: claude] — done: SP-028/SP-029/SP-031 tests; EVENT-ID written without the bit gets 0x8000, field ids from NOTIFIER
- [x] E2E profile 4–7 headers become leading E2E_* signals (offsets shifted by the header length). Done when: a P04/P05/P06/P07 protected event lists E2E_* signals first and payload signals after them at the right offsets [agent: claude] — done: P04 and P06 from the fixture, P05 at a non-zero offset in a unit test; P07 layout in code, no fixture event (SP-030)
- [x] Per-event E2E settings in the NCD import: profile, data ID, transformer offset, and the payload length its signals span — enough for the rest-bus to build a protected PDU from the NCD alone. Done when: catalog status/signals expose them and a test reads them back for every protected event [agent: claude] — done: `Event.e2e {profile, dataId, offsetBits, headerOffset, headerLen, dataLengthBits}`, `payloadLength`, `layoutComplete`; read back by catalog_status/catalog_signals tests (SP-030, AU-011)
- [ ] JSON-RPC + MCP methods catalog_import, catalog_status, catalog_signals (paged, filterable). A failed import keeps the active catalog. Done when: E2E via radeau-mcp imports the fixture, queries a signal's layout, then a broken file returns an error and the previous catalog is still active [agent: claude] — built and unit-tested (AU-012, AU-013) and checked by hand on the running app (import, signals, failed import keeps catalog, radeau-mcp tools/list + catalog_status); a scripted E2E is still open
- [ ] Tests: importer corpus extended with a tool-shaped adaptive extract; workspace tests, clippy and trace matrix green [agent: claude] — synthetic tool-shaped fixture added, workspace tests (352), clippy and trace matrix green; more public or synthetic extracts are welcome

### v0.1.19 — Trace detail, frame-rate readout, exit logging
**Goal:** Requested 2026-12-04. A readable frame detail, a visible frame rate so a renderer falling behind a fast capture shows, and exits whose reason is always in the log. Spec: SRS_trace_view, SRS_visual_ui, SRS_automation.
- [x] Readable frame detail: an expanded trace row shows each protocol layer as one collapsed line by default; decoded signals stay open, with the value-table label beside the scaled value. Done when: E2E expands a SOME/IP row and sees collapsed layers, open signals and a text-table label [agent: claude]
- [x] Frame-rate readout: FPS in the app bar (top right) while a capture or replay runs; the automation status returns the same plus batches/s and batch age. Done when: readout visible during netsim capture, hidden when idle, and the automation call returns fps, batches_per_s and age [agent: claude]
- [x] Long-frame count fix: a frame is long when its interval exceeds 1.5× the median of its 1 s window (the first version used the shortest interval, and WebKitGTK timestamp jitter made almost every frame long). Done when: unit test with jittered intervals counts only the real stalls [agent: claude]
- [x] Logging: window close request, window destroyed, exit requested, exit and panics are written to the log before the call returns; the app-bar close button logs itself first (the background writer flushes every 2 s, so exit reasons were lost). Done when: a test closes the app and the log holds the close reason [agent: claude]
- [x] Ask before closing while sending or capturing: confirm the window close while the rest-bus or a capture runs, so closing several windows in a row does not stop it. Done when: E2E close during capture shows the confirm, cancel keeps it running [agent: claude]

### v0.1.20 — Rest-bus from the catalog — NCD-built PDUs, E2E P6, UdpNm layout, live signals
**Goal:** Requested 2026-12-04; this is the Simulation panel of the original spec (PRD §3.7, v0.7.0): pick PDUs defined in the NCD, enable them, and set their signals with sliders or value-table choices while they send. Extends the existing Rest-bus page rather than adding a view. Depends on v0.1.18 (catalog layout + per-event E2E). Spec: SRS_restbus.
- [x] Messages built from the catalog: a SOME/IP event payload is encoded from named signal values with the catalog layout and byte order; SOME/IP header fields from the config; unbound messages keep their raw hex. Done when: an encoded payload decodes back to the same values in the Trace [agent: claude]
- [x] SOME/IP interface version on catalog-bound events taken from the catalog. Done when: a catalog-bound event's header carries the extract's interface version [agent: claude]
- [ ] E2E profile 6 stamping: length, counter, CRC16 CCITT-FALSE over the SOME/IP request ID to return code, length, counter, data and data ID. Done when: the stamped CRC matches a frame captured from a real device (fixture) and the counter rolls over correctly [agent: claude] — built and verified against the CRC-16/CCITT-FALSE check value and two Profile 6 reference vectors (RB-019); still open: compare with a frame captured from a real device
- [x] UdpNm layout option: CBV position and node-ID position (e.g. CBV at byte 0, no node ID), with named control bit vector, node ID and PNC signals; taken from the NCD where present, else a per-protocol config field. Done when: both layouts send and decode with the right field names [agent: claude]
- [x] Trace decode of UdpNm without a node ID: the decoder follows the configured layout instead of assuming node ID at byte 0. Done when: trace test on a CBV-at-0 frame names CBV correctly [agent: claude]
- [x] Live signal editing: automation + MCP methods restbus_catalog_add, restbus_signals, restbus_set_signal; edits apply on the next send; counters and E2E state carry over. Done when: E2E via radeau-mcp adds an event from the catalog, sets a signal, and the next frame in the Trace shows the new value with a continuous E2E counter [agent: claude]
- [x] Rest-bus page signal editor: add from catalog, per signal a number (slider/field) or value-table choice. Done when: E2E adds a catalog event in the UI, changes a value, and the Trace shows it [agent: claude]

### v0.1.21 — Rest-bus remote target — radeau-relay
**Goal:** Requested 2026-12-04: drive a device on a lab network the PC is not on, without root on the PC. A small radeau-relay binary runs on a host on that network; RadEAU streams rest-bus frames to it. Spec: SRS_restbus (remote target).
- [x] radeau-relay binary: RadEAU streams each frame over TCP with a versioned handshake, length-prefixed records, errors sent back. Done when: protocol round-trip tests and a version mismatch is refused with a clear error [agent: claude]
- [x] UDP mode (no root) and raw mode (injects the whole frame incl. VLAN tag and MAC through libpcap, needs cap_net_raw). Done when: both modes send on Linux; raw mode without the capability fails with a readable message [agent: claude]
- [x] Safety: listens on loopback only by default; refuses multicast and broadcast destinations unless allowed. Done when: tests cover the bind default and the refusal [agent: claude]
- [x] Relay sends on its own clock: RadEAU sends the schedule to the relay, the relay runs it, so a slow link does not bunch cyclic PDUs; live edits still forwarded. Done when: over an added-latency link the relay's send intervals stay within the local scheduler's jitter budget [agent: claude]
- [ ] Rest-bus target picker gets a remote relay target (host:port, mode); relay shipped in the release bundles. Done when: E2E sends through a local relay and the Trace on the far side shows the frames [agent: claude]
- [ ] Verified against a real device (user's bench): both modes [agent: claude]

### v0.1.22 — Network topology from traffic
**Goal:** Requested 2026-12-04: when RadEAU connects to a network or stream, show the topology it can derive (MAC addresses, IPs, VLANs, services and who talks to whom) as a canvas with diagrams in the Network view, built from observed traffic, not mock data.
- [x] Topology model derived incrementally from traffic: nodes per MAC (with IPs, VLANs, SOME/IP services offered), links per observed conversation, bounded memory. Done when: unit test over a netsim recording yields the expected nodes and links [agent: claude] — `topology.rs` (NV-005), fixture test over sensor-fusion-5s.pcap, PR #10
- [x] Network view canvas: nodes and links drawn as a diagram, updates live as new MACs appear, pan/zoom, select a node for its details. Done when: E2E on netsim shows every simulated ECU and the gPTP grandmaster [agent: claude] — NV-007; verified on the running Linux app against ecu-netsim (6 ECUs + GM badge, screenshots in PR #10); the Windows CDP E2E was not run
- [x] Topology over automation + MCP (topology_snapshot). Done when: the MCP answer matches the canvas [agent: claude] — NV-008; JSON-RPC answer 8 stations / 11 groups / 34 links matched the canvas caption

### v0.1.23 — Integration and release
**Goal:** Close today's feedback: verify main end to end after the v0.1.18–v0.1.22 PRs merge and release one build covering them (precedent: v0.1.16 covered v0.1.13–v0.1.16). Out of scope by user decision: the rest-bus E2E on Windows.
- [x] Verify main: workspace tests, clippy, cargo-deny, typecheck, unit suite, trace matrix, E2E smoke all green; record real numbers including failures [agent: claude] *(2026-12-04 on Rust 1.100.1: cargo test 398 passed, 0 failed, 3 ignored; clippy -D warnings and fmt clean; vitest 351 tests in 52 files; trace matrix OK, 225 requirements; cargo-deny green in CI. One failure on the way: Rust 1.100 added clippy::assert_is_empty, which failed `core` on PR #11 until one test assert was rewritten. `npm run test:e2e` (WebView2 over CDP) was not run: no Windows host in the cloud; the running-app check below stands in for it)*
- [x] Running-app check on main: netsim capture, catalog import, rest-bus from catalog with E2E P6, trace detail, FPS readout, topology [agent: claude] *(Linux debug build under Xvfb, driven over the automation port: 18 of 18 checks pass. Netsim capture, `ui_stats` 62 fps with 0 long frames, topology 7 stations / 22 links / 1 gPTP grandmaster, a bad ARXML refused with the active catalog kept, the adaptive fixture imported (1 service, 19 signals, E2E P04/none/P06 per event), catalog event added to the rest-bus, signal edit visible in the trace with E2E length 14, and the same rest-bus run through a local radeau-relay with 0 errors. Signals plot, renderer reset, frame detail and close-confirm were checked by hand on the same build line. Not covered: a real adaptive extract, a real-device P6 frame, a relay on a second host)*
- [x] Version bump (package.json, tauri.conf.json, Cargo.toml) and CHANGELOG section for the release [agent: claude]
- [x] Synthetic tool-shaped adaptive extract as a fixture (only synthetic ARXML goes in this repository): `fixtures/arxml/adaptive-chassis-extract.arxml`, three services, application data types behind a data type mapping, C++ and classic implementation types, AP transformation props, E2E P04 to P07 on the instances; six importer defects found and fixed (SP-027, SP-029, SP-030) [agent: claude]
- [x] E2E Profile 6 against a self-generated protected frame: rest-bus output equals the reference of `fixtures/e2e/gen_p06_reference.py` byte for byte (RB-019) [agent: claude]
- [x] Expanded row with a detail taller than the viewport scrolls without jumping or losing the open row (TR-020). Done when: unit test on the virtual item size and the running app scrolled through a large PDU [agent: claude]
- [ ] Tag and push the release (from the user's machine, or GitHub web UI); release workflow attaches Windows and Linux bundles [agent: claude]

### v0.1.24 — Import and capture fidelity — fixed-width types, original packet length
**Goal:** Requested 2026-12-05 (Constantin's list, request numbers kept). Requests 1 and 2. Rust only: catalog importer, pcap/livecap readers, dissect, stats. IDs reserved: SP-032, CP-026..028, TR-021. Request 2 is a prerequisite of v0.1.29.
- [x] Request 1 — Import of fixed-width integer types. Do: when an ARXML file declares a C++ fixed-width type (uint8_t, int16_t, uint32_t, int64_t, …) without a base type, take the size and sign from the type name. Done when: a network description that uses such types imports with no errors and all its signals (fixture + importer test) [agent: claude] — `fixtures/arxml/adaptive-fixed-width.arxml` (generated from adaptive-r19 with no base types; SP-032)
- [x] Request 2 — Keep the original packet length. Do: keep both the captured length and the length on the wire for every frame (pcap, pcapng, live capture, recording, replay); use the length on the wire for sizes and data rates; decode a cut frame from the bytes it has and show 'n of m bytes captured' in its details. Done when: a capture cut to a short snap length shows the true data rate, and its frames still show the addresses of each protocol (fixture cut with snaplen, stats + detail tests) [agent: claude] — the 5 s fixture cut to 64 bytes analyses to the same bytes and rates and keeps every address (CP-026..028, TR-021)

### v0.1.25 — Signals view lists — resizable panels, catalog search, drag and drop, no wrapping
**Goal:** Requested 2026-12-05 (Constantin's list, request numbers kept). Requests 3, 6, 7, 10 and 14. Frontend only: SignalsView side lists and drag and drop between lists and panes. IDs reserved: GR-010..013, MG-005.
- [x] Request 3 — Resizable side panels in the signals view. Do: add a drag handle to the signal list and to the plotted signals list, within set limits; keep the widths between starts. Done when: long names can be shown in full, and the widths are restored after a restart [agent: claude]
- [x] Request 6 — Search in the signal catalog. Do: add a search box above the signal list; a signal matches when its name contains every typed word, in any order; Escape clears the search. Done when: typing 2 words narrows thousands of signals to a few, and clearing restores the full list [agent: claude]
- [x] Request 7 — Drop a signal on the plotted signals list. Do: accept a signal dragged from the catalog onto the plotted signals list, highlight the list during the drag, and plot the signal. Done when: a drop on the list plots the signal, and a drop on the plot still works [agent: claude]
- [x] Request 10 — Move a signal between plot panes. Do: with the plot split in 2 panes, dragging a row from the plotted signals list onto the other pane moves the signal there. Done when: the signal leaves the first pane and appears in the second [agent: claude]
- [x] Request 14 — No wrapping in a narrow signal list. Do: the id and count cells never wrap; the name is shortened (ellipsis, full name on hover) instead. Done when: every row is 1 line high at the default width [agent: claude]

### v0.1.26 — Plot interaction — visible sample markers, measurement cursors
**Goal:** Requested 2026-12-05 (Constantin's list, request numbers kept). Requests 8 and 9. Frontend only: chart engines (WebGL2 + Canvas2D) and ChartPane. On main, markers only draw below 2 samples/px and one shared hover cursor exists (MG-002). IDs reserved: GR-014..016.
- [x] Request 8 — Visible sample markers. Do: when the sample markers option is on, draw a dot at every captured sample, in both engines. Done when: with real traffic the dots are visible at every zoom level, and gone when the option is off [agent: claude] — GR-014. The series store keeps a captured-sample mask per column, so held rows get no dot; GPU engine draws a per-series point buffer, Canvas2D stamps discs into one pixel buffer. Running app (Linux debug, Xvfb), replay of sensor-fusion-5s.pcap and live ecu-netsim: dots at full zoom-out, zoomed in to 0.5 s, and on a 96 s live window at about 4 samples/px (old cutoff 2), both engines; none with the option off. Dense live Canvas2D pane 40 fps with markers, 43 without (a first per-sample arc version ran at 2.6 fps and was replaced)
- [x] Request 9 — Measurement cursors. Do: pressing on the plot sets a first cursor and dragging to the release point sets a second; show the time difference and each signal's value at both cursors; Escape clears them. Done when: the time and values match the trace for a known signal, and pan, zoom, hover cursor and drops on the plot still work [agent: claude] — GR-015, GR-016. Pan moved to middle-button or Shift+left drag. Running app: cursors at 1.010 s and 3.010 s gave Δt +2.000000 s, VehicleSpeed 12.93 → 23.17 m/s and ExposureTime 9 → 7 ms, equal to trace_frame of frames 337 and 957 (VehicleDynamics) and 319 and 954 (ObjectList, latest at or before each cursor); Escape cleared; wheel zoom, Shift-drag and middle-drag pan, hover cursor and drops onto both panes still worked

### v0.1.27 — Trace columns and frame-rate limit
**Goal:** Requested 2026-12-05 (Constantin's list, request numbers kept). Requests 4 and 5. Frontend: TraceView header and virtual table, render loop, Settings view. IDs reserved: TR-022..023, LM-005.
- [x] Request 4 — Resizable columns in the trace view. Do: add a drag handle to each column header, scroll the table sideways when it is wider than the window, and keep the widths between starts. Done when: the longest frame names can be shown in full, and expanded frame details stay open while you resize [agent: claude]
- [x] Request 5 — Frame rate limit. Do: add a setting for the maximum frame rate (30, 60, 120 or unlimited, default 60), kept between starts, applied to every render loop. Done when: on a screen faster than 60 Hz the window draws at about 60 frames per second (ui_stats fps readout) [agent: claude]
> As built (TR-022, TR-023, LM-005): widths travel as CSS custom properties on the table wrapper, so a drag never re-renders the virtual table and an open detail stays mounted; the detail is pinned to the visible width when the table scrolls sideways. The cap gates the plot loop and the fps clock with a slot grid that averages the cap on 144/165/240 Hz; the backpressure credit loop (TR-002) stays at one credit per vsync so capture headroom does not depend on the setting. The disabled "Refresh rate" placeholder in Settings › Performance became the working "Maximum frame rate" selector. Verified on Chromium with vsync off (2,000–4,000 rAF/s): readout 30/60/120 at those caps; not yet on a physical >60 Hz panel.

### v0.1.28 — Settings that stick — remembered start state, rest-bus presets, Linux dock icon
**Goal:** Requested 2026-12-05 (Constantin's list, request numbers kept). Requests 11, 12 and 13. Backend settings store + Rest-bus page + Linux first start. IDs reserved: VU-031..032, RB-024..026, AU-014.
- [x] Request 11 — Remember settings between starts. Do: save the rest-bus target, the capture source and the last loaded configuration, and restore them at start. Done when: after a restart, Start works without setting anything again [agent: claude] *(VU-031: `settings.json` + `restbus-last.json` in the app config folder; the last network description file is re-imported too. Linux debug build under Xvfb, fresh HOME: after a restart the capture source (live, veth-b), the target (veth-a) and the catalog-built rest-bus were back; app-bar Start and Rest-bus Start with nothing set sent frames identical byte for byte to the first run's (16 of 16))*
- [x] Request 12 — Rest-bus presets. Do: list saved rest-bus configurations on the presets page; allow export of the current one; give the add-from-catalog form the destination and sender fields. Done when: a working rest-bus can be saved, reloaded after a restart, and sends the same frames (byte-compared in the trace) [agent: claude] *(RB-024..026, AU-014. Unit: preset round trip after a restart sends the same frames over 300 ms. Running app: the preset saved in the first run, loaded from the Presets page after a restart, sent 16 of 16 frames identical to the first run's in the trace on veth-b. Export to file not exercised in the running app (native save dialog))*
- [x] Request 13 — Dock icon on Linux. Do: at the first start, install the application's desktop entry and icon in the user's folder (~/.local/share/applications, ~/.local/share/icons) when they are missing. Done when: a fresh user account shows the right icon on the dock at the first start (AppImage and tarball) [agent: claude] *(VU-032. Fresh HOME under Xvfb: radeau.desktop (desktop-file-validate clean) and 5 icon sizes written at first start; window WM_CLASS radeau/Radeau matches StartupWMClass; GTK resolves icon `radeau` from ~/.local/share and GIO finds the entry. No real desktop dock was available: the dock itself is unchecked)*

### v0.1.29 — Remote capture through radeau-relay with reduced forwarding
**Goal:** Requested 2026-12-05 (Constantin's list, request numbers kept). Request 15. Main has no remote capture yet: radeau-relay (v0.1.21) only runs the rest-bus, so this iteration first adds capture forwarding from the relay host, then the reduction. Needs request 2 (v0.1.24) for the original length. IDs reserved: CP-029..032, AU-015.
- [x] Request 15a — Remote capture source: radeau-relay captures on its host's interface and streams packets to RadEAU as a capture source, with drop counters on both ends. Done when: a capture through a local relay shows the same frames in the Trace as a direct capture [agent: claude] — 50 frames through an in-process relay equal a direct capture of the same interface byte for byte (CP-030)
- [x] Request 15b — Reduced capture forwarding. Do: let the remote capture drop chosen streams and cut chosen bulk streams to their headers before sending, keeping each packet's original length. Done when: a 400 Mbit/s source can be followed over a 100 Mbit/s link with no lost packets (netns test with a shaped link, counters at 0 lost) [agent: claude] — `scripts/relay-capture-bench.sh`: 20 s at 400 Mbit/s, two rules, ≈ 53 Mbit/s on the tbf-shaped 100 Mbit/s link, 0 lost; the app received every forwarded packet (CP-031, CP-032, AU-015)
- [x] Known issue reported during this batch: stopping a live capture hung on a quiet interface until the next packet. Fixed: the capture handle is non-blocking and polled with a 100 ms wait (CP-029) [agent: claude]
> As built: relay protocol version 2 adds `CaptureStart`/`CaptureStop`/`Packets`/`CaptureStatus` records; RadEAU and relay must come from the same release. A rest-bus client and a capture client may hold the relay at once (one of each; RB-035 amended). The relay captures without immediate mode (TPACKET_V3, 64 MiB buffer) and batches packets (64 KiB or 5 ms); a 16 MiB send queue absorbs bursts, and overflow is counted as link loss, never silent. Rules are a one-per-line text (`drop`/`headers`/`keep N` + BPF-like terms) shared by the UI, automation and MCP. Found on the way: a direct live capture of loopback (64 KiB MTU) in immediate mode with libpcap's default 2 MiB buffer has a ring of only ~16 slots and drops bursts (reproduced with `tcpdump --immediate-mode`); not changed here.

### v0.1.30 — Integration and release
**Goal:** Close the 2026-12-05 request list: verify main end to end after v0.1.24–v0.1.29 merge and release one build covering them.
- [x] Verify main: workspace tests, clippy, fmt, cargo-deny, typecheck, unit suite, trace matrix all green; running-app check of requests 1–15; record real numbers including failures [agent: claude] *(2026-12-05 on Rust 1.100.1: cargo test 431 passed, 0 failed; vitest 414 passed in 62 files; clippy, fmt, trace matrix clean; CI green on every merged PR. Linux debug build under Xvfb over the automation port: netsim capture, topology, catalog import, rest-bus from catalog with E2E P6, a capture cut to 64 bytes, settings and a preset back after a restart, remote capture through a local relay with a headers rule (200 of 200 packets, each cut to 42 of 542 bytes), Stop on a quiet interface in 0.16 s, 60 fps at the 60 cap. Bench: 400 Mbit/s followed over a 100 Mbit/s link at 56 Mbit/s with 0 lost; without rules 1,039,143 of 1,389,338 dropped, as expected. Not checked here: the Windows build and WebView2 E2E smoke, pointer-driven UI of requests 3 to 10 beyond the feature threads' own checks, a real project extract.)*
- [x] Version bump and CHANGELOG section [agent: claude]
- [ ] Tag v0.1.30 on main and publish (bundles for Windows and Linux are built by the release workflow) [agent: user — cloud sessions cannot push tags]

### v0.1.31 — Agent response filter for every MCP method
**Goal:** Requested 2026-12-06 (Constantin, priority 1, side request of DoIP). Every automation method takes an optional `view {jq, maxBytes, dump}` so agents keep only what they need from large answers; the full answer can go to a dump file. Design reviewed with DoIP (SRS_automation §3). Core automation server + radeau-mcp only; parallel with v0.1.32. IDs reserved: AU-016..019.
- [x] Filter: `view` stripped in server.rs before dispatch, jq (jaq crates) applied after the method on a worker thread *(as built: a worker process, the app's own executable with `--radeau-view-worker`, because a jaq recursion overflows the stack and aborts the process; crate radeau-view)* with a 2 s deadline and 64 MiB cap, `maxBytes` cut on whole elements, answer wrapped with `{fullBytes, returnedBytes, outputs, truncated, dumpPath?}`; invalid programs refused before the method runs. Done when: every method accepts `view`, answers without it are byte-identical, a non-terminating program fails cleanly (AU-016, AU-018) [agent: claude]
- [x] Dumps: unfiltered result written only into `<app data>/automation-dumps`, 1 GiB cap oldest-first. Done when: a 500-row `trace_query` dump equals the unfiltered answer and the agent got only the 3 rows it asked for (AU-017) [agent: claude]
- [x] radeau-mcp: `view` in every tool schema with four jq examples and the jaq differences *(as built: one example per tool, the four examples and differences in the `initialize` instructions)*. Done when: a scripted MCP client filters `trace_query`, `catalog_signals` and `trace_frame` on the running app (AU-019) [agent: claude]

### v0.1.32 — DoIP tester and raw UDS over MCP
**Goal:** Requested 2026-12-06 (priority 1). RadEAU becomes a DoIP tester per docs/SRS_diagnostics.md (design round 1 + independent review, §12): named connections, routing activation (protocol version 3), configurable tester/ECU/functional addresses, alive check answers, raw UDS in hex with positive/negative, NRC 0x78, P2/P2* and late-answer measurement, per-target queues, long-poll results, 0x29 by raw frames, timestamps matched to captured frames. A scripted DoIP ECU simulator is built first and is the bench for every test. Crates radeau-doip (sans-I/O) and doip-ecu-sim, src-tauri/src/doip.rs, MCP methods. IDs reserved: DG-001..019, DG-025, DG-034..036.
- [x] doip-ecu-sim: scripted DoIP edge node with ECUs behind it (TCP/UDP 13400) playing every behaviour of SRS_diagnostics §2. Done when: each script is exercised by a test [agent: claude]
- [x] radeau-doip: codec, routing activation, header checks, per-target UDS client (source+SID matching, 0x78, P2 from tx, suppress bit only for sub-function services, functional collection), fake-clock unit tests. Done when: DG-002..005, DG-010..019 unit-tested [agent: claude]
- [x] Tester thread (mio, non-blocking connect, TCP_NODELAY, 1 ms timers on Windows) + DoipState with named connections stored in settings, remote-client gate. Done when: connect, activate, request, answer against the sim in the running app (DG-001, DG-007, DG-008) [agent: claude]
- [x] MCP methods `doip_discover/connect/disconnect/status/events`, `uds_request/result/cancel` (wait ≤ 20 s then pending + id), SRS_automation method table updated. Done when: a 90 s 0x78 chain finishes over MCP without a tool timeout (DG-016) [agent: claude]
- [x] Capture-clock stamps: wire matching to captured frames (frameIdx, wire latency), host stamps only for local live capture, Npcap host high-precision timestamps, clock offset in status. Done when: on a veth with a live capture every request and response is matched and host vs wire is within ±2 ms (DG-034..036) [agent: claude]
- [x] Service 0x29 over MCP: dummy authentication in the sim, `hexFile`, 4 KiB certificate, 10 s backend pause (DG-025; TesterPresent part lands with v0.1.33) [agent: claude]
- [x] As built: SRS_diagnostics §14 (outcome `timeout`, same-SID hold after a cancel, suppress table, trace-axis zero, default capture filter keeps TCP 13400). Wire matching checked on a veth pair: 120 of 120 messages matched, host vs wire within 0.9 ms [agent: claude]

### v0.1.33 — TesterPresent, silence, reconnect and ECU recovery time
**Goal:** Requested 2026-12-06 (priority 1). Robust connection behaviour per SRS_diagnostics §6 and §8: cyclic TesterPresent with off-means-off and a silent mode proven over 6 minutes; loss detection; reconnect with old-socket hard-close and fresh SYNs every 200 ms; recovery measurement of an ECU after a reset (also behind a gateway with TCP up) reporting every anchor and its resolution. Builds on v0.1.32 (same thread, second PR). IDs reserved: DG-020..024, DG-026..033.
- [x] TesterPresent: functional on a fixed cadence, physical per target after idle, off returns after the loop cancelled, cadence stats. Done when: 10,000 random-phase toggles leave 0 TesterPresent after an off reply; 2 s ±5 ms while requests flow to another ECU (DG-020, DG-021, DG-024) [agent: claude]
- [x] Silent mode and entity idle close. Done when: 6 minutes against the sim write only alive-check answers (write counter and capture agree) and the 5-minute idle close is not followed by a reconnect (DG-022, DG-023) [agent: claude]
- [x] Loss detection and reconnect. Done when: kill, RST, half-open, link down/up on a veth and a 3 s ECU reboot all reconnect; queued requests end connectionLost and are never re-sent (DG-026..029) [agent: claude]
- [x] Recovery measurement and report (armed on 0x11, loss, or explicitly; one probe at a time; anchors with tNs/epochNs; resolution; afterEcuReset label; sessionLost). Done when: sim resets at a known time and the anchors fall within the stated resolution of the sim's log, with TCP dropped and with TCP kept by the gateway (DG-030..033) [agent: claude]
- [x] As built: SRS_diagnostics §15 (MCP `doip_tester_present`, `doip_silent`, `doip_recovery_arm`; idle close = FIN after 90 % of entityIdleMs quiet; DG-032's UI part is the Protocols › DoIP page; DG-048: `uds_request` takes P2/P2* from the loaded database below the request and the connection's target entry). Cloud: 2 s cadence ±0.6 ms, entity reboot recovered in 3009 ms, gateway-side reset in 1808 ms [agent: claude]

### v0.1.34 — Diagnostic databases — ODX-D and AUTOSAR Diagnostic Extract
**Goal:** Requested 2026-12-06 (priority 1). Import ODX-D (`.pdx`, `.odx-d`, ODX 2.2 and 2.0.1) and classic AUTOSAR DEXT into one DiagDb model, and let agents list and search services over MCP (SRS_diagnostics §10). New crate radeau-diagdb; synthetic tool-shaped fixtures from generator scripts (no bench file can be shared). Parallel with v0.1.32. IDs reserved: DG-040..048.
- [x] Fixture generators: a PDX (base + ECU variant, DID table, structures, length kinds, comparams, state chart) and a DEXT ARXML, shaped like CANdelaStudio / DaVinci exports [agent: claude]
- [x] ODX-D importer with inheritance, params, DOPs, tables, units, sessions/security, comparams, per-element diagnostics and a 50 MB budget. Done when: fixture counts and one service byte for byte (DG-040..042) [agent: claude]
- [x] DEXT importer on the radeau-catalog DOM and reference index. Done when: fixture service table, DIDs, routines, sessions, security, connections (DG-043..045) [agent: claude]
- [x] MCP `diag_db_import/status`, `diag_services` word search, `diag_service` detail; database P2/P2* as per-target defaults for the tester. Done when: an agent loads the PDX and finds "read VIN" in one call over the running app (DG-046..048) [agent: claude]
> 2026-12-06 as built (SRS_diagnostics §10a): new crate radeau-diagdb; 18 unit tests on synthetic fixtures, 50 MB PDX in 1.7 s (release), checked over radeau-mcp against the running app. DG-048 is `DiagDbState::timings_for_address`: the v0.1.32 tester has to call it (Implemented, not Verified). No real ODX/DEXT export has been imported.

### v0.1.35 — Rest-bus presets in JSON files
**Goal:** Requested 2026-12-06 (priority 2): store the rest-bus configuration in a JSON file and restore it. v0.1.28 built presets (save, list, load, delete), Export… and Open config… (RB-024..025); this closes the gaps: import a file as a preset, save/restore through a file over MCP, prove a preset holds live signal edits, and run Export in the app (never exercised: native dialog). IDs reserved: RB-027..029.
- [x] Import a JSON file into the presets list (Presets page Import…, `restbus_preset_import`) (RB-027) [agent: claude]
- [x] `restbus_export {path}` for loopback clients; round trip with `restbus_load {path}` byte-identical in the trace (RB-028) [agent: claude]
- [x] Preset completeness: live signal edits, enabled flags, catalog-added messages, senders. Done when: edited, saved, restarted, loaded → same frames byte for byte; Export… and Open config… run in the running app (RB-029) [agent: claude]

### v0.1.36 — Protocols view
**Goal:** Requested 2026-12-06 (priority 3). The Protocols view the spec already had (SRS_visual_ui §5.6, hidden until it ships) is built, laid out like Simulation (collapsible secondary rail) instead of tabs: DoIP first, then SOME/IP, SOME/IP-SD and PTP, whose panels move here from the Network view. Shell and the moved panels can start at once; the DoIP page needs v0.1.32's commands. IDs reserved: VU-033..036.
- [x] Protocols view shell with secondary rail, main-rail entry shown (VU-033) [agent: claude]
- [x] Move the SOME/IP table, SD monitor and PTP panel from Network to Protocols; links left in Network (VU-035) [agent: claude]
- [x] DoIP page: connection strip, TesterPresent and Silent switches, request console and history, recovery timeline, database panel with template fill. Done when: in the running app against doip-ecu-sim a request and an MCP agent's request both show in the history (VU-034, VU-036) [agent: claude]

### v0.1.37 — Recorder and replayer
**Goal:** Requested 2026-12-06 (priority 4): "in case it's not done yet, I want the recorder to work". Recording and in-app replay exist since v0.1.14; re-verify them on main with everything added since and fix what is broken. Replay onto the network was asked and declined (2026-12-06: in-app replay is enough; CP-034..037 superseded). IDs reserved: CP-033.
- [x] Recorder and in-app replay check on main for simulator, live, remote and virtual sources, cut frames and DoIP tester traffic; fix what fails (CP-033) [agent: claude] *(2026-12-06, `scripts/recorder-check.py`: all four sources replay row for row at max and 1×. Fixed: the live default BPF dropped TCP (DoIP) and AVTP; the recordings folder fell back to a relative path and was forgotten at restart; `replay_set_speed` refused before the first play. DoIP tester traffic itself waits for v0.1.32: checked with the DoIP frames of the simulator and the fixture)*
- [x] Signals of a saved recording: open the file and analyse every signal over the whole file, without playing it; `signal_samples` over MCP (GR-017, AU-020) [agent: claude] *(2026-12-06, Constantin: "record a trace, store it, load it again and analyze the signals". The plot used to read only the 65,536 frames the ring retains, after a replay)*
- [x] Sample markers visible on their own line: rings instead of same-colour dots (GR-018) [agent: claude]
- [x] Sample markers stay rings when dense: hole of plot background at every size, drawn over the line, so samples stay separate on flat stretches and above 1.25 samples/px (GR-018) [agent: claude] *(2026-12-06, follow-up to the ring change: below 7 px it fell back to same-colour dots)*
- [x] Replay time bar at the top (play, pause, step, speed, seek, position): already built (§5.9), checked in the running app with a 225 s recording [agent: claude]

### v0.1.38 — Integration and release
**Goal:** Close the 2026-12-06 requests: verify main end to end after v0.1.31–v0.1.37 merge and release one build.
- [x] Verify main: workspace tests, clippy, fmt, cargo-deny, typecheck, unit suite, trace matrix; running-app check of DoIP against doip-ecu-sim (reset recovery, silence), filter, presets, Protocols view, recorder; record real numbers including failures [agent: claude] *(2026-12-06 on Rust 1.100.1: cargo test 554 passed, 0 failed, 4 ignored (release-only budget tests); vitest 441 passed in 66 files; clippy, fmt, trace matrix clean; CI green on every merged PR, after one flaky web test (AppTopBar mock) was fixed in PR 28. Linux debug build under Xvfb over the automation port, 16 of 16 checks: netsim capture at 61.8 fps, jq filter with dump (58 of 88,803 bytes returned), catalog import, rest-bus export to a file, preset import and load keeping an edited signal value, signal_samples from an opened recording without playing it (152 samples), ODX PDX import and `read VIN` search, DoIP connect to doip-ecu-sim, UDS 22 F1 90 positive, TesterPresent at 500 ms (499.6 to 500.9 ms), ECU reset recovered in 1004 ms, record and replay of the simulator equal row for row at max and 1x. Not checked here: the Windows build and WebView2 E2E smoke, pointer-driven use of the DoIP page beyond its thread's own check, a real ECU, a real ODX or project extract.)*
- [x] Version bump and CHANGELOG section [agent: claude]
- [ ] Tag v0.1.38 on main and publish [agent: user — cloud sessions cannot push tags]

### v0.1.39 — Headless mode for bench test runners
**Goal:** Run RadEAU's capture, decoding, recording, rest-bus and automation port on a Linux bench machine with no screen, driven by a test runner, without changing the desktop app. Design agreed with Constantin on 2026-12-07 (engine split, no Xvfb stopgap, same protocol; `docs/SRS_headless.md`).
- [x] Move capture, decoding, recording, replay, rest-bus, DoIP, catalog, settings and the automation port into `crates/radeau-engine`; one `EventSink` for window updates; the desktop app keeps thin commands with the same names (HL-001, HL-002) [agent: claude]
- [x] `radeau-headless` binary: ready line, exit codes 0/2/3/4, one instance per port, JSON logs on stderr, stop within 2 s on SIGTERM/SIGINT/`app_shutdown` (HL-003..HL-006) [agent: claude]
- [x] Engine additions for both apps: UTC time on every trace row, `message_stats`, `trace_clear`, `recording_start {path}`, `app_shutdown`; `ui_stats` answers not supported in headless (AU-021..AU-025, HL-005) [agent: claude]
- [x] Release workflow ships `radeau-headless` in the Linux tarball, built on Ubuntu 22.04 (glibc 2.35) (HL-007) [agent: claude]
- [ ] Deploy on the bench machine: check glibc and libpcap, `setcap cap_net_raw+ep`, first runner run [agent: user]

### v0.1.40 — Imported files come back at start
**Goal:** Requested 2026-12-10: "when an ARXML/database is loaded, the app should remember and load that next time too". The last ARXML has been re-imported at start since v0.1.28 (VU-031); the diagnostic database was not remembered at all. ID: VU-037.
- [x] Remember the last imported diagnostic database (app and `diag_db_import`) and import it again at start; missing file is a restore note, path kept; DoIP page follows `diagdb:state` (VU-037) [agent: claude]
- [x] Check in the running app with a fresh settings folder across restarts: ARXML and database both loaded after restart, missing files noted [agent: claude]

### v0.1.41 — Agents set the plotted signals
**Goal:** Requested 2026-12-10: "Agents should have the ability to configure the list of signals active in the graph views". Agents read and change the Signals view's plotted signals over automation and MCP, and see the user's own changes. IDs: AU-026..AU-028.
- [x] `plot_get` / `plot_set` / `plot_add` / `plot_remove` in the engine, resolved against the active catalog, max 64 signals; MCP schemas (AU-026) [agent: claude]
- [x] View sync: the plot store reports every change, applies `plot:apply`, reads the core's layout at start; changes answer `applied` once shown (AU-027) [agent: claude]
- [x] radeau-headless answers the plot methods not supported (AU-028) [agent: claude]
- [x] Running-app check under Xvfb: agent sets two panes on a live simulator capture, reads back the user's changes [agent: claude] *(2026-12-10, Linux debug build, ecu-netsim: `plot_set` with path, lower-case path, ids and a hidden signal drew two panes and answered `applied: true` with colours in 10 ms; a click on × and on an eye showed in `plot_get`; `plot_add` moved a signal from pane 2 to pane 1 with its colour; unknown signal refused naming it; the same through radeau-mcp with a `view` filter; radeau-headless answered -32004)*

### v0.1.42 — Autosave: every setting comes back at start
**Goal:** Requested 2026-12-10 (Constantin): "I had an autosave button top left … any settings I would type, like the XML or the PDUs in the rest-bus simulation, all of it would be saved … when you restart you get all your settings right away". The app bar has had an autosave toggle since the shell (SRS_visual_ui §4.3 #4), but it is a local `useState` that saves nothing; settings.json (v0.1.28, v0.1.40) keeps only the capture source, rest-bus, last ARXML, diagnostic database, recording folder and DoIP connections, and several Settings switches, the plotted signals, the trace mode and filters are lost at every start. This iteration makes the toggle real and puts every user setting under it (SRS_visual_ui §4.3a). IDs reserved: VU-038..041.
- [x] Inventory every user-set value in the app (each Settings control, each view's choices, each localStorage key, each settings.json field) into the §4.3a table with its home and default; nothing user-set is left out (VU-039) [agent: claude]
- [x] One store: UI preferences move from localStorage `radeau.*` into a `ui` section of settings.json (migrated once at first start, then the keys are removed), so one file holds everything and the toggle governs all of it. Done when: every §4.3a row is set to a non-default value, the app restarts with the same settings folder and every row comes back (VU-039) [agent: claude]
- [x] Autosave toggle wired: `autosave` in settings.json, default on; on = a change is written within 1 s (debounced, atomic rename); off = no setting write at all (checked by file mtime), the next start restores what was saved last and the toggle comes back off; tooltip states the resulting state (VU-038) [agent: claude]
- [x] Plotted signals, panes, colours and visibility (v0.1.41 `plot_*` layout) restored after the ARXML restore at start; a signal that no longer resolves is a restore note, not an error (VU-040) [agent: claude]
- [x] Settings › Saved settings: folder path, last saved time, Reset to defaults (with confirm); `settings_get` over MCP returns the whole file (VU-041) [agent: claude]

### v0.1.43 — Protocols pages refresh themselves (cyclic mode)
**Goal:** Requested 2026-12-10: "it's not okay that I have always to click on it … a cyclic mode, we activate it and then cyclically we refresh". The SOME/IP, SOME/IP-SD and PTP pages show a snapshot that only **Analyze buffered trace** updates (AN-008). Add an auto-refresh switch with a period. Parallel with every other iteration. IDs reserved: VU-042..043.
- [x] Auto refresh switch + period (1, 2, 5, 10 s; default 2 s) in the Protocols source strip; while on, a session runs (live or replay) and the Protocols view is shown, the ring analysis re-runs every period, never two at once; the tables keep the last result until the next one lands (no empty flash); caption shows the refresh time and period; on session stop one last refresh, then idle (§4.3 "nothing updates while stopped"); switch and period saved (VU-042) [agent: claude]
- [ ] Cost guard: a run that takes more than half the period stretches the period and says so; on a full ring (65,536 frames) the UI frame rate stays within its budget with auto refresh on. Done when: measured in the running app on the simulator and on a max-speed replay (VU-043) [agent: claude] *(2026-12-10: guard built and unit-tested; simulator measured with a full ring at 1 s: 57.6–58.8 fps vs 62 off, 1–2 frames over 50 ms per window; max-speed replay of a large file not measured, waits for v0.1.45's large files)*

### v0.1.44 — DoIP diagnostic console from the trace
**Goal:** Requested 2026-12-10: "I would have a trace running, and at some point I need to see what were the DoIP requests and responses that took place in that trace … similar to the diagnostic console". The DoIP page history lists only RadEAU's own tester requests (doip_events). This builds a diagnostic console from captured traffic, whatever tester sent it (RadEAU, CANoe, a script): TCP 13400 stream reassembly (the backlog's "DoIP TCP phase 2"), request/response pairing with 0x78 chains and functional requests, on the live/replay ring or a whole file without playing it (SRS_diagnostics §16). IDs reserved: DG-049..054, TR-024.
- [x] DoIP extraction from captured frames: per TCP connection and direction, bounded reassembly (64 KiB per direction, 256 connections LRU), messages split over segments or several per segment, retransmissions dropped, a gap resynchronises on the next valid header and is counted; UDP 13400 messages too (DG-049) [agent: claude]
- [x] Pairing: diagnostic message requests tester→ECU paired with ECU→tester responses by (connection, addresses, SID); ACK/NACK, every 0x78 and the final answer on one row; functional requests collect every responder; suppress-positive requests expect nothing; no answer after P2* (database or 5 s) is `noResponse`; latency request→final from capture time (DG-050) [agent: claude]
- [x] Sources: incremental over the ring while live or replaying, or a whole pcap/pcapng file without playing it (the GR-017 pattern); connection events (routing activation, alive check, entity status, announcements) folded in (DG-051, DG-054) [agent: claude]
- [x] DoIP page › Console: one row per request (time, tester, ECU, service name from the loaded database else SID name, request bytes, outcome positive / NRC name / pending count / none, latency), filters (ECU, service, outcome, text), follow newest, expanded row shows every message; **Show in Trace** jumps to the frame (TR-024, closes the v0.1.36 open item) (DG-052) [agent: claude]
- [x] MCP `doip_trace_history {from, ecu?, sid?, outcome?, afterSeq?, limit?}` with the `view` filter. Done when: an agent lists the requests of a recording that holds both RadEAU's tester and another tester's traffic (DG-053) [agent: claude] *(2026-12-10, Linux debug build under Xvfb, live capture on lo with doip-ecu-sim (ECUs 0x1001, 0x1002): RadEAU's tester 0x0E80 and a scripted tester 0x0E81 sent 11 requests; the console paired all 11 (3 × 0x78 then positive in 901 ms, NRC 0x35 invalidKey, a functional request answered by 2 ECUs, a suppressed 3E 80, one no response with its late answer counted, a request split over two TCP segments); the recording opened without playing gave the same 11 rows with the same absolute times; Show in Trace opened frame 224 with its UDS detail after a replay; through radeau-mcp with a `view` filter)*

### v0.1.45 — Wireshark captures: open, browse every frame, signals offline
**Goal:** Requested 2026-12-10: "we have to support Wireshark traces … someone gives me a Wireshark trace and I can load it and replay it … see all the frames one by one in the Trace Explorer … load the signals that are inside and visualise them in the graph, even offline". Today the reader refuses every link type but Ethernet (CP-002: a Linux "any" capture is SLL, a VPN adapter is often raw IP) and ends the file at a frame above 256 KiB (offload captures); the Trace only holds the last 65,536 frames of a replay. This iteration reads what Wireshark writes and lists a whole file like Wireshark (SRS_capture §14, SRS_trace_view §3). IDs reserved: CP-038..041, TR-025..026, AU-029, GR-019.
- [x] Link types Ethernet (1), Linux SLL (113) and SLL2 (276), raw IP (101, 228, 229), BSD loopback (0, 108): frames get a synthesised Ethernet header so every decoder runs unchanged, the detail names the original link type; interfaces of other link types are skipped and counted, never refuse the file (CP-038) [agent: claude]
- [x] pcapng variety: several sections and IDBs, per-interface `if_tsresol` and `if_tsoffset`, NRB/ISB/DSB/custom blocks skipped, EPB comments kept; frames above 256 KiB cut with their original length (not the end of the file) (CP-039); `.gz` read transparently, open dialog filter `*.pcap *.pcapng *.cap *.gz` (CP-040) [agent: claude]
- [x] Real Wireshark fixtures made with dumpcap / tshark / editcap / mergecap (Linux "any" SLL2, VLAN on a veth, nanosecond, two interfaces, gzip), small and committed; each decodes to the same rows as the Ethernet original; a file summary (frames, interfaces and link types, span, skipped) shown at open (CP-041) [agent: claude]
- [x] Trace file mode: an opened file lists every frame numbered from 1 without playing, paged from the file through a frame index built in one background pass (progress shown); scroll, column filters over the whole file, frame detail; Play still feeds the live views. Done when: a 2 M-frame capture shows first rows in under 2 s and scrolls end to end (TR-025, TR-026) [agent: claude]
- [x] `trace_query` / `trace_frame` take `from: {kind:"file", path}` (AU-029); signals of an opened Wireshark file plotted without playing (GR-019) [agent: claude]
> Built 2026-12-10. As-built notes: docs/SRS_capture.md §14a, docs/SRS_trace_view.md §3a. Files above 500,000 frames are listed in 500,000-row windows (browser height limit) with Go to No.; gzip is inflated once to a temp cache; SLL2 "any" files carry no VLAN tags.

### v0.1.46 — Recorder and replayer, checked again
**Goal:** Requested 2026-12-10: "for recorder, replayer, make sure it works. It's a very important feature." CP-033 passed on 2026-12-06 before the DoIP tester, headless mode and the plot methods landed, and DoIP tester traffic was never recorded. Re-run the check on main after v0.1.42–v0.1.45, add what it did not cover, fix what fails. ID reserved: CP-042.
- [x] `scripts/recorder-check.py` on main for simulator, live, remote and virtual sources, plus the DoIP tester against doip-ecu-sim and a rotated recording replayed across its files; our recordings read by Wireshark's tshark/capinfos with no warning (CP-042) [agent: claude] *(2026-12-10: all four sources equal row for row at max and 1×, 7/7 cut frames; DoIP of two testers recorded, replayed and listed by the console from ring and file (5/5 runs); rotated parts replay one by one and equal the live trace in order (playing a rotated set as one is not built); tshark/capinfos read every file. Fixed: live capture kernel buffer 2 → 16 MiB (loopback lost frames), DoIP console stalled behind a lost segment. Results in SRS_capture §15)*
- [x] Record → restart → open → Console, Trace file mode and Signals all show the recording without playing (CP-042) [agent: claude]

### v0.1.47 — Integration and release
**Goal:** Close the 2026-12-10 requests: verify main end to end after v0.1.42–v0.1.46 merge and release one build.
- [x] Verify main (workspace tests, clippy, fmt, deny, typecheck, unit suite, trace matrix) and the running app: autosave on/off across restarts, auto refresh, DoIP console on a recording, a Wireshark SLL2 file browsed and plotted, recorder check; real numbers including failures [agent: claude] *(2026-12-10, Linux debug build under Xvfb: 617 Rust tests and 484 unit tests pass, clippy, fmt, trace matrix clean, cargo-deny green on CI. Autosave: title, view, plot and ARXML came back after restart; with autosave off the file stayed byte-identical and the last save was restored. Auto refresh at 1 s on the simulator: 59 fps, 3 long frames, max 46 ms. DoIP console paired 4 requests against doip-ecu-sim from a live capture on lo. SLL2 gzip, raw IP and merged Wireshark fixtures listed from No. 1; the DoIP console on the gzip file failed until fixed at merge. recorder-check.py sim and doip pass. Not run: Windows build, live/remote/rotated recorder modes in this pass, a 2 M-frame file, max-speed replay with auto refresh)*
- [x] Version bump and CHANGELOG section [agent: claude]
- [ ] Tag v0.1.47 on main and publish [agent: user — cloud sessions cannot push tags]

### v0.1.48 — FFT view
**Goal:** The Signals view's FFT tab, empty since the shell, shows the spectrum of the plotted signals per SRS_graphing §9 and SRS_visual_ui §5.1 (planned 2026-12-10 for the unattended build of the remaining spec backlog; decisions marked *veto* are best guesses while Constantin is away). IDs: FF-001..FF-005.
- [x] One compute module `src/graph/fft.ts`: median-delta fs over ≤ 512 stamps, zero-order-hold resample onto N points ending at the newest stamp, Hann window, in-place radix-2 over Float64 re/im, one-sided 1/N–2/N scaling, 1e-20 floor; N 256–4096 clamped down to a power of two, cap 65,536; one result object (FF-002, FF-003) [agent: claude]
- [x] Spectrum pane on the existing chart stack (X Hz, Y dB, 1.5 px strokes), 100 ms timer gated on the tab being visible, asymmetric dB hold (expand at once, decay ~3 %/s), reset on N / rate mode / signal set / Reset Y (FF-001, FF-004) [agent: claude]
- [x] FFT tab layout: configuration rail (auto rate switch and field, N and window selects, fs/N and N/fs captions, reset Y, peak frequency), enabled-signal list fed by the legend's spectrum toggle, cursor chip `<freq> Hz · <mag> dB` (FF-001) [agent: claude]
- [x] Detached picture-in-picture panel through a root portal (440 × 300 default, 280 × 180 min, 64 px on screen, geometry a `ui` setting), rendering the same result object (FF-005) [agent: claude]
- [x] Unit tests for every FF acceptance criterion (50 Hz sine at 1 kHz within one bin, 100 Hz stream with a 5 s gap within 1 %, all-zero input finite, decay timing, hidden tab runs zero transforms) and a running-app check on the simulator [agent: claude]

### v0.1.49 — Panes: draggable divider and CSV export
**Goal:** The split view's divider resizes the panes and each pane exports its visible window as CSV; both are disabled placeholders today. IDs: MG-006 (new), MG-004.
- [x] Divider grip between the panes: drag 15–85 % (each pane ≥ 80 px), double-click 50/50, arrow keys 5 %; split saved as a `ui` setting under autosave and restored at start (MG-006) [agent: claude]
- [x] Export button (Session cluster) per pane: CSV of the visible X window, timestamp first (s, file-relative for recordings, session-relative live), one column per visible signal with `name [unit]` headers, held values left empty (only captured samples), written through the save dialog (MG-004) [agent: claude] *veto: empty cells for held rows rather than repeating the held value*
- [x] `plot_export_csv {pane, path}` on the automation port so agents get the same file (MG-004, PRD §8.1 parity) [agent: claude]
- [x] Unit tests (row count = visible samples, header units, clamp/keyboard/restore of the split) and a running-app check [agent: claude]

### v0.1.50 — Chart drawing: replay playhead, mitred lines, WebGL2 re-init
**Goal:** Three chart-engine rules left from §2 and §9a: a playhead line while a recording replays, mitred joins in the GPU line packer, and a real WebGL2 re-init after a lost context instead of a permanent fall back to Canvas2D. IDs: GR-021, GR-020 (new), GR-006 (Implemented but not met: the 10 s path falls back instead of re-initialising).
- [x] Playhead: every pane draws the replay position from `replay:position` while the Signals view shows a recording whole; seek moves it; absent outside the window and for live sources (GR-021) [agent: claude] *veto: 1.5 px solid `accent-primary`*
- [x] Miter joins in `src/graph/engine/pack.ts` (shared vertex offset along the miter, cap 4 × half-width then bevel, no join across gaps); shader unchanged or minimally changed; Canvas2D already mitres (GR-020) [agent: claude] *as built: the line is drawn instanced from 3 floats per sample (P, A, B, C per instance), so the vertex shader was rewritten rather than minimally changed — veto; repeated rows of the shared time axis are dropped at pack time (zero-length segments twisted the GPU joins into gaps)*
- [x] Context loss in `src/graph/engine/webgl2.ts`: forced re-init at 10 s by replacing the canvas (poisoned-canvas replacement), three init retries one frame apart, fallback only after the loss budget; diagnostics log each step (GR-006) [agent: claude]
- [x] Unit tests: miter geometry, playhead mapping, a fake GL context driven through lose / no restore / re-init / fourth loss → fallback (GR-006 acceptance) [agent: claude]

### v0.1.51 — Signals view rules: windowed fetch, paused state, ticks, focus ring
**Goal:** Close the graphing and visual rules still Planned: LM-003's windowed fetch with recorded skip reasons, and VU-005 / VU-015 / VU-016 / VU-018 / VU-024 (VU-005, VU-016 and VU-018 are already in code and only need their tests). VU-011 and VU-017 are marked Superseded by GR-010 and GR-014/GR-018 (the user-set widths and always-on rings Constantin asked for) — *veto*.
- [x] LM-003: push dedup on length + last time + series count + 4-sample tail with recorded skip reasons (unchanged / no data / all hidden / live off, readable in engine diagnostics); the engine is fed the live window (default 300 s, min 5 s) or the explicit range + 15 % guard; one recovery path refetches unwindowed on an empty result with live on (LM-003) [agent: claude]
- [x] VU-015: the Signals plot shows its paused state inside each pane (the Trace's 2 px `warning` rule plus a `Paused` tag top-left), not only on the toolbar button (VU-015) [agent: claude]
- [x] VU-024: one global `:focus-visible` rule (2 px `accent-primary` outline, 2 px offset) in the MUI theme; check every view by tabbing (VU-024) [agent: claude] *as built: also `Mui-focusVisible` (switches/checkboxes focus a hidden input), switch roots stop clipping the thumb ring, and tabs draw the ring 2 px inside their box because the WebView clipped it outside the 36 px tab strip — veto; tabbed 8 views (Trace, Signals, Network, Recorder, Rest-bus, Automation, Protocols, Settings) in the running app, every element stop showed a ring*
- [x] Tests for VU-005 (reclaim, 17 signals), VU-016 (200 px axis ≤ 3 ticks), VU-018 (no overlay below 32 px) and LM-003 (static data → zero data calls over 600 frames with the reason); flip the SRS statuses [agent: claude]
- [x] GR-006 extra: the loss budget forgives one loss per 60 s of stable rendering (from the last loss, recovery or forgiveness), not per minute of a fixed timer from mount (GR-006) [agent: claude]
- [x] VU-016 was not met as coded (a 200 px axis emitted up to 6 ticks; the 1/2/5 rounding could step under 60 px): the step now climbs the ladder until the count, spacing and X label gap fit (VU-016) [agent: claude]

### v0.1.52 — SOME/IP-TP and SOME/IP over TCP
**Goal:** Segmented SOME/IP (TP flag) and SOME/IP on TCP are listed, dissected and decoded into signals; today both stay raw UDP/TCP rows. Also flag inconsistent message types (SP-020). IDs: SP-033, SP-034 (new), SP-020.
- [x] `radeau-proto` SOME/IP-TP header codec and a bounded reassembler (1 MiB per message, 64 open, 2 s timeout; gaps, overlaps, timeouts counted) (SP-033) [agent: claude] *as built: one message in flight per flow (addresses, ports, service, method, client); a new session on the flow ends an incomplete one and counts it as a gap — veto (interleaved sessions on one flow would be lost)*
- [x] SOME/IP over TCP from the per-connection stream reassembly already built for DoIP (DG-049; factor it out of `doip_console` into a shared TCP stream module), magic cookies skipped (SP-034) [agent: claude] *as built: `crates/radeau-engine/src/tcp_stream.rs` holds the stream and framing for both; a SOME/IP connection direction is followed from its first segment that starts on a believable header (version 1, known type, return code < 0x60, Length ≤ 1 MiB), at most 64 directions*
- [x] Classification, Trace detail (segment offset / More, `continues message …`), signals decode (`signals.rs`) and Protocols analysis use the reassembled messages (SP-033, SP-034) [agent: claude] *as built: the `ty` column carries flags (TP 32, More 16, mismatch 64, TCP 128) and a TP row's preview starts at its TP header, so the Type reads `Notification · TP @1392 more`; the detail and an incremental Signals scan rebuild the messages in flight from the 2 s of frames before (at most 20 000) — veto*
- [x] SP-020: an event type without the method high bit, or a request with it, carries a visible flag in the Trace row and detail (SP-020) [agent: claude]
- [x] ecu-netsim emits one TP-segmented event and one SOME/IP-over-TCP service so both are visible in the demo; unit vectors per acceptance criterion [agent: claude] *as built: LidarClusters.PointCloud 0x1103:0x8002 (5600 bytes, 5 segments, 200 ms) and a new MapHorizon 0x1202 service over TCP 30510 (HorizonSegment 50 ms, HorizonGeometry 1 s), both added to `catalog/sensor-fusion.arxml`; one mismatched notification every 10 s — veto*

### v0.1.53 — SOME/IP-SD: subscribe handshake and the SD monitor
**Goal:** The simulator runs the full SD server/client lifecycle and RadEAU follows each service passively with a TTL state machine on the SOME/IP-SD page, correlated to the Trace. IDs: SD-002, SD-003, SD-004, SD-005, SD-007, NV-002.
- [x] ecu-netsim SD: initial wait (10–100 ms, seeded), repetition phase (30 ms doubling × 3), then cyclic offers; clients subscribe on offer, renew before TTL, Ack before any event to the subscriber, Nack on a configured bad eventgroup (SD-003, SD-007) [agent: claude]
- [x] Engine SD model, passive only: per service instance offer state with TTL countdown (down on expiry, down on StopOffer), per subscription state (requested / acked / nacked / expired), reboot detection by flag + session-id regression discarding learned state; built incrementally from the ring and from a whole file (SD-002, SD-004, SD-005) [agent: claude]
- [x] SOME/IP-SD page: state table with TTL countdown and transitions list; clicking a transition opens its frame in the Trace (TR-024 jump); `sd_state` on automation/MCP (NV-002) [agent: claude]
- [x] Tests: cadence against configured phases, no event before Ack on the monitor stream, killing a node → down within TTL + one cycle, same state attached before or after scenario start (within one TTL) [agent: claude]

### v0.1.54 — gPTP: clock model, Pdelay and Announce, PTP status
**Goal:** The simulator's nodes have drifting clocks disciplined by gPTP, emit Pdelay and Announce, stamp sensor payloads with PTP time, and the PTP page shows the sync tree with per-node offset and rate charts. IDs: PT-002, PT-003, PT-006, NV-003.
- [x] ecu-netsim per-node clock (offset, drift ppm) with a PI servo on Sync/Follow_Up; Pdelay (1 s) and Announce (1 s) with correction fields consumed; sensor payload stamps from the corrected node time (PT-002, PT-003, PT-006) [agent: claude]
- [x] Engine PTP analysis: per port offset to the grandmaster and rate ratio from Follow_Up / Pdelay as observed on the wire (`ptp_state`) (NV-003) [agent: claude]
- [x] PTP page: sync tree plus offset and rate charts on the standard chart stack (NV-003) [agent: claude]
- [x] Tests: 500 µs initial offset + 50 ppm converges below 5 µs within 30 simulated s (seeded, accelerated); cadence vectors; payload latency stable after convergence [agent: claude]

### v0.1.55 — Simulator control channel, fault verbs and scenario file
**Goal:** ecu-netsim gets its JSON-RPC control channel (TCP 5561) with every §7 fault verb and a versioned, seeded scenario file, so RadEAU's SD, PTP and Trace views can be shown reacting to faults. IDs: NS-005, NS-006.
- [x] Control channel on 127.0.0.1:5561 (loopback only; external bind refused without token + allowlist): `scenario_status`, `nodes_list`, `services_list` and the verbs `stop_offer`, `resume_offer`, `drop_events`, `delay_events`, `clock_step`, `clock_drift`, `reboot_node`, `pause_node`, `resume_node`, `link_flap` (NS-005) [agent: claude]
- [x] Scenario file: the built-in sensor-fusion scenario moved to a checked-in versioned file (`fixtures/scenarios/sensor-fusion.yaml`), validated with field-level errors, `--scenario PATH` (NS-006) [agent: claude] *veto: YAML through `serde_yaml_ng` (serde_yaml is unmaintained); JSON with the same schema if cargo-deny refuses it*
- [x] One test per verb asserting its effect on the monitor stream (offers stop, events missing/late, offset step then reconvergence, reboot flag, silence, link gap) and invalid-scenario messages [agent: claude]

### v0.1.56 — Fuller UDS decoding
**Goal:** The Trace detail and the DoIP console decode UDS beyond SID and NRC: DID and RID values with the loaded database, transfer sequences as one row, DTC records and the remaining services' fields (the backlog's "fuller UDS decode"). IDs: DG-055, DG-056, DG-057 (new).
- [x] DID/RID decode in `radeau-engine/src/dissect.rs` and the console through `radeau-diagdb` (database) or the ISO 0xF180–0xF19F names (DG-055) [agent: claude]
- [x] Transfer folding (0x34/0x35/0x36/0x37) in `doip_console`: counter continuity, bytes vs announced, throughput; console transfer row; `doip_trace_history` returns it (DG-056) [agent: claude]
- [x] Field decoders for 0x10 (P2/P2*), 0x11, 0x14, 0x19 (01, 02, 04, 06, 0A; DTC records and named status bits), 0x27, 0x28, 0x85 (DG-057) [agent: claude]
- [x] doip-ecu-sim scripts for a 64-block download and a 0x19 02 answer; unit vectors per criterion [agent: claude]

### v0.1.57 — ARXML: variable-size members, MSB0 bit slices, byte-order override
**Goal:** Adaptive events whose types hold vectors, strings or dynamic structs decode past those members, and classic-style packed bit slices and per-service byte order decode exactly. IDs: SP-035 (new), SP-022.
- [x] Per-message layout in `radeau-catalog`: length fields per SOME/IP transformation props, vectors of structs, strings, empty vectors, length past payload → rest missing (SP-035) [agent: claude]
- [x] MSB0 bit slices (byte offset + bit offset + width, straddling bytes) and a per-service byte-order override in the catalog model and `decode_scaled`; shared vector corpus in `fixtures/` (SP-022) [agent: claude] *veto: SP-022's "core and UI decoders" reads as the core decoder only — the UI no longer decodes payloads (GR-009)*
- [x] Synthetic adaptive fixture with these constructs; decoded values equal hand-computed ones [agent: claude]

### v0.1.58 — Classic System Description ingest
**Goal:** A classic-platform System Description (SOME/IP service instances, socket addresses, PDU triggerings, I-signal to I-PDU mappings) imports into the same catalog, so a classic extract plots signals like an adaptive one; today it is refused with one error. Built on synthetic fixtures only — no real classic extract is available. ID: SP-036 (new).
- [x] Importer path in `radeau-catalog` for classic markers: service instances, event groups, endpoints, PDU triggerings, I-signal mappings with start position, packing byte order and length, compu methods and units; per-element diagnostics; both flavours in one file import both (SP-036) [agent: claude]
- [x] Synthetic classic fixture (two services, four events, packed signals in both byte orders) and an ecu-netsim traffic profile that matches it; catalog_status and signal_samples checked over JSON-RPC [agent: claude]

> As built: the link from the wire to a PDU is the SoAd PDU route's `HEADER-ID` (SOME/IP message id) → `PDU-TRIGGERING` → `I-SIGNAL-I-PDU`; both the R4.0–4.4 (`SOCKET-CONNECTION-IPDU-IDENTIFIER` in a bundle, `PROVIDED-SERVICE-INSTANCE` in the application endpoint) and the R4.5+ shapes (`SO-CON-I-PDU-IDENTIFIER`, `SERVICE-INSTANCE-COLLECTION-SET` → `SOMEIP-SERVICE-INTERFACE-DEPLOYMENT`) are read. *Veto points:* `START-POSITION` is the LSB of a little-endian and the MSB of a big-endian signal (System Template reading; COM's `ComBitPosition` uses the LSB for both); a deployment whose service has PDU routes is laid out from the PDUs, never from its interface's data types; event groups and endpoints are one info diagnostic per service rather than new catalog fields; classic E2E/SecOC are not read; the fixture is synthetic and a real extract may use other containers. `ecu-netsim --profile classic` adds the gateway (10.42.0.40) behind the dynamics port, without SD. Evidence: `/mnt/project-files/classic-ingest/transcript.txt`.

### v0.1.59 — Trace display filter expressions
**Goal:** A Wireshark-style expression filter over the Trace, on the ring and over a whole file, with history and the same filter for agents (backlog "Wireshark-grade expression display filter"). IDs: TR-027, TR-028 (new).
- [x] Grammar and evaluator in Rust (core: file mode and `trace_query`) and TypeScript (UI ring), one shared corpus of valid/invalid expressions with positions in `fixtures/filter-corpus.json` (TR-027) [agent: claude] *veto: two parsers on one corpus, like the old dual decoder, to keep ring filtering in the UI frame budget*
- [x] Filter bar above the Trace: inline error with position, previous filter kept, ANDed with column filters; file-mode filter runs in the core with progress (TR-027) [agent: claude]
- [x] History (20) and named saved filters as `ui` settings; `trace_query {filter}` refuses invalid expressions with the position (TR-028) [agent: claude]
- [x] Tests: corpus in both parsers, 50,000-row ring within one frame budget, 200,000-frame file [agent: claude]
- Done (v0.1.59): both parsers pass the corpus (81 valid, 37 invalid). The UI filters 50,000 ring rows in 8.6–9 ms. The core filters a 200,406-frame file in 0.52 s (debug). In the running app, three expressions listed the same frames in the UI and in `trace_query`: 254, 219 and 143 frames, counted over the frames the UI ring holds. `someip.rc` is refused because rows carry no return code. In the core, `name` and `info` are the core row texts. TR-027 is Implemented and TR-028 Verified.

### v0.1.60 — A rotated recording plays as one
**Goal:** A recording rotated into several files (CP-018) opens, replays, lists and plots as one; v0.1.46 found the parts only replay one by one. ID: CP-043 (new).
- [x] Set detection in `radeau-pcap` / `capfile.rs` (name pattern + session comment), a reader chaining the parts with continuous times and frame numbers, missing part named (CP-043) [agent: claude]
- [x] Replay, seek across parts, time bar, Trace file mode index, Signals whole-file read and DoIP console on the set; `replay_open {path, set?}` (CP-043) [agent: claude]
- [x] `scripts/recorder-check.py rotated` replays the set as one and equals the live trace; unit test with a 3-part simulator set and a missing middle part [agent: claude]
- Done (v0.1.60): `capfile::open` chains the parts of a set as the sections of one pcapng stream, so every reader (replay, seek index, Trace file mode, Signals, DoIP console, SD/PTP state, analysis, export) takes the set with no change of its own. Unit: a 3-part set made by the recorder equals the unrotated recording from any part (rows, seek across the boundary, whole-file frames, VehicleSpeed samples); a missing middle part and a foreign part are named and end the set. Running app: a 50 s simulator recording in 5 parts (19,892 frames) opened from its middle part replays equal to the live trace, lists No. 1–19,892 and gives 5,004 VehicleSpeed samples, the sum of its parts. Not built: picking several files in the open dialog (the name pattern decides).

### v0.1.61 — Verify the graphing requirements
**Goal:** 30 graphing requirements are Implemented without the evidence their acceptance criteria ask for (8 have no test at all: GR-003, GR-006, GR-008, ZM-003, LM-001, LM-002, LM-004, MG-003). Write the tests, fix what fails, flip to Verified only what is shown. IDs: GR-001..GR-013 (except GR-006, done in v0.1.50), ZM-001..003, AS-001..004, LM-001, LM-002, LM-004, LM-005, MG-001..003, MG-005.
- [x] Engine conformance suite run against both engines with a fake GL (GR-001, GR-002, GR-004, GR-005, GR-007) and the WebGL2-disabled fallback (GR-003); error boundary with log export (GR-008) [agent: claude]
- [x] Interaction and loop: ZM-001..003 (add the ~60 Hz DOM throttle §9a says is missing, so ≤ 60 emissions/s on a 144 Hz display), AS-001..004, LM-001/002/004/005 with render-count and rAF-callback probes [agent: claude]
- [x] Panes and lists: MG-001..003, MG-005, GR-009..GR-013 against their acceptance criteria; update SRS statuses and regenerate the matrix [agent: claude]

> As built: all 27 IDs Verified by vitest — `engine/conformance.test.ts` (one suite over a recording fake WebGL2 context and a fake 2D context, including a simulated hour of 216,000 frames for GR-005), `ChartPane.verify.test.tsx` (the pane in happy-dom with fake contexts and a hand-driven animation-frame clock), `hover.test.ts`, `SignalsView.verify.test.tsx`, additions to `viewport.test.ts` and `webgl2.test.ts`; GR-009 and MG-005 already had their evidence. Fixed on the way: ZM-003 had no ~60 Hz stage (new `src/graph/hover.ts`: slot grid without early tolerance, ≤ 60 per second at 144/165/240 Hz, ~60/s); GR-008's Copy logs lost the log with the disposed engine and the loop never logged a fatal entry; ZM-002 wheeling in at the 0.1 s minimum crept the window toward the pointer; LM-002's budget counted the fed guard band and hidden series; LM-001 a recovered WebGL2 engine drew from the restore event (now `onRecovered` asks the pane to redraw). *Veto points:* GR-007 is shown on the shader's geometry (CPU mirror) and the absence of any native line width, not by a pixel read-back on a real driver; GR-013 is shown by computed styles (happy-dom has no layout); LM-005's running-app evidence is the v0.1.45 Chromium run (no physical > 60 Hz panel yet); no running-app check in this iteration.

### v0.1.62 — Verify the UI, Trace and automation requirements
**Goal:** Same for the UI side. IDs: VU-007, VU-010, VU-012, VU-021, VU-023, VU-029, VU-030, VU-038..041, VU-043, TR-019, TR-020, TR-022..024, TR-026, AU-011, AU-026..029.
- [x] Unit/render tests where missing (VU-007 tabular width over 1,000 updates, VU-012 no measurement during a 10,000-row scroll, VU-023 grayscale states, VU-040 plot restore, VU-041 Saved settings panel) [agent: claude]
- [x] Running-app checks over JSON-RPC 127.0.0.1:5555 under Xvfb for AU-011, AU-026..029, VU-029, VU-030, VU-038, VU-043 (including the max-speed replay v0.1.43 left open) [agent: claude]
- [x] TR-026 release-build bench with a generated 2 M-frame pcapng (first rows < 2 s, index ≤ 16 B/frame); flip statuses with numbers in the plan [agent: claude]
- [x] TR-027 `someip.rc`: batch column `rc`, both parsers, the shared corpus [agent: claude]

> As built: 21 IDs Verified — VU-007, VU-010, VU-021 (new `scripts/e2e-ui-sweep.mjs`: headless Chrome over the Vite dev server), VU-029, VU-030, VU-038..041, VU-043, TR-019, TR-020, TR-022..024, TR-027, AU-011, AU-026..029 (running app under Xvfb over JSON-RPC 5555 and radeau-mcp; numbers in the SRS rows; screenshots in `v0162-verify/`). Still Implemented: VU-012 (its acceptance contradicts TR-020's measured rows), VU-023 (review partial; the autosave button failed it and was fixed), TR-026 (first rows 0.18 s / 1.12 s and 0.125 B/frame met; scrollbar drag holds 34 fps on Xvfb software GL, as does the live ring). Fixed on the way: `someip.rc` carried (TR-027); a second capture session left the previous session's rows in the Trace so Show in Trace failed (TR-024: the core emits `trace:cleared` at session start); reduced motion now stops MUI's transitions too (VU-021); autosave on/off differ in shape (VU-023). Found, not fixed: VU-020 is marked Verified but the sweep finds 303 elements with non-zero transitions (MUI hover/switch/menu motion) without reduced motion. *Veto points:* clearing the Trace at each new session; VU-043 read as "auto refresh costs no frame rate" (max-speed ingest alone holds this machine near 30 fps); TR-023 shown on a 600 px drag (screen limit), node identity by unit test only.

### v0.1.63 — Verify the engine, diagnostics, rest-bus and capture requirements
**Goal:** Same for the core. IDs: DG-016, DG-032, DG-036, DG-049..DG-054, RB-015, RB-016, RB-017, RB-019, RB-023, RB-033, CP-025, NS-004, HL-007.
- [x] DoIP tests against doip-ecu-sim: long-poll `uds_result` (DG-016), recovery report (DG-032), host/wire offset on a live lo capture (DG-036), console extraction/pairing/sources on ring and file (DG-049..054) [agent: claude]
- [x] Rest-bus: timing loop jitter measurement (RB-015), automation methods (RB-016), raw mode on a veth pair with tcpdump (RB-033), E2E P6 vectors (RB-019), page checks (RB-017, RB-023) [agent: claude]
- [x] CP-025 exit logging (kill paths), NS-004 pacing (±2 ms p99 over 60 s), HL-007 (glibc symbol check of the tarball binary); flip statuses with numbers [agent: claude]
- [x] VU-020 made true without reduced motion: MUI theme transitions off (zero durations, no ripple, no autofill keyframes, a still busy arc); `e2e-ui-sweep.mjs` fails on any motion outside the rail, startup overlay and toast [agent: claude]

### v0.1.64 — Soak harness and memory gates
**Goal:** The overnight resident-memory gate of SRS_streaming §8 has never existed. Build the harness, run the hour profile in the cloud, leave the 8 h run to a bench machine. IDs: PF-006, PF-007 (new).
- [x] `scripts/soak.mjs`: profiles smoke/hour/overnight, radeau-headless + ecu-netsim (and `--app` under Xvfb with plotting), RSS and heap sampling, progress assertion, slope gates, evidence bundle (PF-006) [agent: claude]
- [x] Run `hour` headless and app in the cloud; record slopes and any leak found; fix leaks found (PF-006) [agent: claude] — headless hour twice (before and after the fix of the gPTP message-stats leak), app 25 min (debug build); numbers in SRS_streaming §9.1
- [x] Release checklist line for the overnight run with the PF-007 thresholds (PF-007) [agent: claude] *veto: 5 MB/h headless, 20 MB/h app*
- [ ] Overnight run on a bench or CI machine (PF-007) [agent: user]

### v0.1.65 — Pushed signal updates and the script runner
**Goal:** PRD §8.1 subscriptions (pushed, coalesced, rate-limited decoded values) and §8.4 script runner, both specified since the PRD and never built. IDs: AU-030, AU-031, AU-032 (new).
- [x] `signal_subscribe` / `signal_unsubscribe` and `signal_update` notifications on the automation connection, coalesced latest-wins per signal, drop counts, zero-subscriber short-circuit (AU-030) [agent: claude]
- [x] `signal_poll` for MCP clients in `radeau-mcp` (AU-031) [agent: claude]
- [x] Script runner in the engine (no shell, `python3 -u`, `RADEAU_PORT`, rate-limited lines, stop and reap, max 4) and Automation view › Scripts (AU-032) [agent: claude] *veto: any local automation client may start a script — same trust as the rest of the loopback port*
- [x] Integration on 127.0.0.1:5555 against the simulator; unit tests per criterion [agent: claude]

### v0.1.66 — Node plane (TCP 5562)
**Goal:** External processes attach as nodes through RadEAU's core (PRD §8.3): handshake and state machine, fan-out without echo, injection into the pipeline and onto the virtual bus or simulator link. Physical NIC transmit is left out. IDs: AU-033, AU-034, AU-035 (new).
- [x] Node plane server with the PRD §8.3 state machine, shared framing with the simulator monitor link, 16-node cap, loopback default (AU-033) [agent: claude]
- [x] Origin-tagged fan-out without echo, injection tagged `remote` + node id into the pipeline, onto the virtual bus / simulator link; bounded per-node queues with drops (AU-034) [agent: claude] *veto: no injection onto a live NIC (as declined for replay onto the network)*
- [x] Trace source column, Network view node list, `nodes_list` (AU-035); integration test with two Python/Rust test nodes over both backends [agent: claude]

### v0.1.67 — Integration and release
**Goal:** Verify main end to end after v0.1.48–v0.1.66 merge and release one build.
- [x] Verify main: workspace tests, clippy, fmt, cargo-deny, typecheck, unit suite, `npm run lint:ids`, trace matrix; running app under Xvfb: FFT and PiP, divider and CSV, playhead on a replay, SOME/IP-TP/TCP rows and signals, SD and PTP pages reacting to netsim fault verbs, UDS transfer row, expression filter on a file, rotated set as one, signal subscription and a script over 5555, two nodes on 5562; record real numbers including failures [agent: claude]
- [x] Version bump and CHANGELOG section [agent: claude]
  - Integrator numbers on the PR 54 head (= main): 671 vitest, 765 Rust tests (0 failed, 6 ignored), clippy, fmt and trace matrix clean, CI green incl. cargo-deny. Running app under Xvfb, checked per batch: FFT tab and CSV export (PR 51), SD/PTP pages under stop_offer, clock_step, reboot_node, UDS names in the console (PR 52), filter expressions, a 5-part rotated set of 19,879 frames as one, classic import (PR 53), HTTP POST to 5555 refused, signal_subscribe at 200 ms (11 updates in 2.2 s), script_run of watch_signals.py, two nodes on 5562 with no echo, recorder-check sim and doip (PR 54). Not run: PiP, playhead drag, Windows, the overnight soak.
- [x] Not tagged: v0.1.67 is folded into the v0.1.68 release below

### v0.1.68 — App bar stays still
**Goal:** Constantin (2026-12-10): the Agent chip toggles all the other app-bar elements when it shows and hides. Give the live indicators fixed slots. IDs: VU-044 (new).
- [x] Agent chip and frame-rate readout in fixed-width slots that are always laid out; render test (VU-044) [agent: claude]
- [x] Running app: agent connect/disconnect over 5555 and session start/stop, control positions before and after [agent: claude]
- [x] Version bump to 0.1.68; the CHANGELOG section v0.1.68 holds v0.1.48 to v0.1.68 [agent: claude]
- [x] Not tagged: v0.1.68 is folded into the v0.1.69 release below

### v0.1.69 — Close a capture file
**Goal:** Constantin (2026-12-14): after loading a pcap file it was not possible to get rid of it and reconnect to a normal stream. Add a way out of a file back to the previous source. IDs: CP-044 (new).
- [x] Engine `replay_close` (stop a replay of the file, clear the opened file, Signals and DoIP console back to the ring, `replay:closed` event); Tauri command and MCP method (CP-044) [agent: claude]
- [x] UI: **Close file** on the replay time bar and the Trace file strip (replaces Back to live); the session store remembers the source before the file and restores it; unit and render tests [agent: claude]
- [x] Running app: Close file while replaying, Start runs the simulator link again; agent replay_close; close during a sim capture keeps it running [agent: claude]
- [x] Version bump to 0.1.69; the CHANGELOG section v0.1.69 holds v0.1.48 to v0.1.69 [agent: claude]
- [x] Not tagged: v0.1.69 is folded into the v0.1.70 release below

### v0.1.70 — Signal FFT off by default
**Goal:** Constantin (2026-12-15): FFT for signals should be off by default. A newly plotted signal used to start with its spectrum on; now none does until the user turns it on. IDs: FF-006 (new).
- [x] Plot store: a newly plotted or restored signal starts with its spectrum off, a move keeps the choice; FFT list empty state says how to turn one on; unit test (FF-006) [agent: claude]
- [x] Version bump to 0.1.70; the CHANGELOG section v0.1.70 holds v0.1.48 to v0.1.70 [agent: claude]
- [x] Not tagged: v0.1.70 is folded into the v0.1.71 release below

### v0.1.71 — Each signal drawn from its own samples
**Goal:** Constantin (2026-12-15): with sample markers on and zoomed in, some samples still have no marker. Cause: the line was drawn through every row of the shared time axis, including rows where the signal only holds its value (another plotted signal's timestamps), so it bent where no sample was. Draw the line through captured samples only. Constantin's rendering spec the same day: each signal from its own timestamps and values, unchanged by adding, removing or hiding another signal, linear by default, sample and hold as an option with vertical steps, both renderers equivalent. IDs: GR-022, GR-023 (new).
- [x] `lineKeeps` rule in pack.ts; GPU packing and Canvas2D path skip held rows and reach the nearest captured sample on each side; the feed widens its slice to those samples (GR-022) [agent: claude]
- [x] Unit, feed and two-engine conformance tests (GR-022) [agent: claude]
- [x] The line ends at the signal's last sample, not at another signal's newer row (GR-022) [agent: claude]
- [x] Interpolation option: linear default, sample and hold with vertical steps, Signals toolbar toggle saved in plot options; acceptance tests alone vs with a 7 Hz signal and WebGL2 = Canvas2D (GR-023) [agent: claude]
- [x] Running app: before/after with two signals of different events, zoomed in, WebGL2 and Canvas2D; sample and hold on both engines [agent: claude]
- [x] Version bump to 0.1.71; the CHANGELOG section v0.1.71 holds v0.1.48 to v0.1.71 [agent: claude]
- [x] Not tagged: v0.1.71 is folded into the v0.1.72 release below

### v0.1.72 — Compu scale texts on the graph
**Goal:** Constantin (2026-12-15): the Signals cursor pop-up (measurement readout) does not size to its content, so it can be too small to show a value's compu scale; and in general a way to see compu scale values when a signal has one. Cause: the readout was a table under `overflow: hidden` with a 200 px name cell, which cut the value columns in a narrow pane, and the graph only ever showed numbers although the catalog carries the TEXTTABLE / BITFIELD_TEXTTABLE entries. IDs: GR-024 (new).
- [x] `valueLabels.ts`: a plotted signal's compu scale from the loaded catalog, raw value recovered through factor and offset, bitfield flags joined; unit tests (GR-024) [agent: claude]
- [x] Measurement readout sizes to its content (grid, name column gives way first) and shows `text (number)`; legend live and cursor values show the text on one line, the name tooltip lists the table; render tests (GR-024) [agent: claude]
- [x] Running app: a TEXTTABLE signal over live ecu-netsim traffic, readout before/after in a narrow pane, legend and tooltip [agent: claude]
- [x] Version bump to 0.1.72; the CHANGELOG section v0.1.72 holds v0.1.48 to v0.1.72 [agent: claude]
- [x] Not tagged: v0.1.72 is folded into the v0.1.73 release below

### v0.1.73 — Slow signals stay in range when zoomed in; markers on WebKitGTK
**Goal:** Constantin (2026-12-16): zooming in between samples could make a slow signal disappear because automatic vertical scaling computed the wrong range; WebGL2 sample markers are invisible on some Linux systems using WebKitGTK, so render each marker as two triangles instead of a point primitive. Causes: window-auto scanned the rows inside the window, which between two samples of a slow signal are only held rows (the earlier value), while the line drawn there runs between the samples on each side; and the GPU engine drew markers with `gl.POINTS`. IDs: AS-005, GR-025 (new).
- [x] `scanY` fits the drawn curve: vertices inside plus the crossings at both window edges, linear or held; unit and two-engine tests (AS-005) [agent: claude]
- [x] WebGL2 markers as instanced two-triangle quads, ring shaded from the quad coordinates; conformance test (GR-025) [agent: claude]
- [x] Running app: a slow signal zoomed in between samples before/after, WebGL2 and Canvas2D; markers on WebKitGTK [agent: claude]
- [x] Version bump to 0.1.73; the CHANGELOG section v0.1.73 holds v0.1.48 to v0.1.73 [agent: claude]
- [x] Not tagged: v0.1.73 is folded into the v0.1.74 release below

### v0.1.74 — Signal-based SOME/IP payloads
**Goal:** Constantin (2026-12-16): when an AUTOSAR description specifies signal-based serialization for SOME/IP, decode the payload using the referenced PDU bit layout, including bit positions, length, byte order and physical conversions. In the schema that is `SERIALIZER` `SIGNAL-BASED` on a `SOMEIP-EVENT-DEPLOYMENT` or field `NOTIFIER`, with the elements mapped to I-signals by a `SERVICE-INSTANCE-TO-SIGNAL-MAPPING`. Until now such an event was laid out with the SOME/IP serializer from its data type, so its values were wrong. IDs: SP-037 (new).
- [x] Importer: signal-based event deployments and field notifiers follow the service instance's element-to-I-signal-triggering mappings to their I-signal I-PDU and lay it out as a classic PDU; mapped signals named by element path; `pdu` on the event, `catalog_status`, `catalog_signals` (SP-037) [agent: claude]
- [x] Synthetic fixture `adaptive-signal-based.arxml` (both byte orders, bit slices across bytes, signed, boolean, linear and texttable compu) and unit tests incl. an independent bit packer (SP-037) [agent: claude]
- [x] Running app: fixture + pcap of the event decode in `trace_frame`, `signal_samples` and the Trace detail (SP-037) [agent: claude]
- [x] Version bump to 0.1.74; the CHANGELOG section v0.1.74 holds v0.1.48 to v0.1.74 [agent: claude]
- [ ] v0.1.74 published by the release workflow, which now tags and publishes main's version itself (Constantin, 2026-12-16: "fix the github stuff"; nothing was published since v0.1.16 because cloud sessions cannot push tags) [agent: claude]

### v0.1.75 — Zoom the graph to microseconds
**Goal:** Constantin (2026-12-17): the maximum zoom of the Signals view is not enough; sometimes he needs to zoom to microseconds. Cause: the X window had a fixed 0.1 s minimum (ZM-002), and below it the engines would have lost precision: WebGL2 kept X in float32 from the first sample of the packed slice (≈0.24 ms steps an hour into a session) and reused a whole-file pack on zoom-in, Canvas2D would have stroked segments millions of px long, tick labels went exponential below 1e-3, cursor times stopped at µs. IDs: ZM-004 (new), ZM-002 (minimum now 1 µs).
- [x] Minimum X span 1 µs; range tolerance and the at-minimum check scale with the span (ZM-002, ZM-004) [agent: claude]
- [x] WebGL2: X relative to the window centre, repack when the window leaves 1000 spans of it; Canvas2D: segments cut to a band round the plot (ZM-004) [agent: claude]
- [x] Fixed-point X tick labels to ns steps; cursor time, CSV time and cursor differences with ns digits (ZM-004) [agent: claude]
- [x] Unit, conformance and pane tests (ZM-004) [agent: claude]
- [x] App UI in Chromium (Vite browser mode, synthetic data an hour into a session): 100 µs window with cursors, 1 µs window on WebGL2 and Canvas2D; before/after against main [agent: claude]
- [x] Desktop app on Linux (WebKitGTK under Xvfb, the 5 s replay fixture): 120 wheel notches stop at a 1 µs window, WebGL2 and Canvas2D draw the same lines between samples 10 ms apart, zooming back out lands on the samples [agent: claude]
- [ ] Desktop app on Windows (WebView2) at a 1 µs window: not checked [agent: claude]
- [x] Version bump to 0.1.75; CHANGELOG section v0.1.75 [agent: claude]

### v0.1.76 — Subscribe to SOME/IP-SD eventgroups
**Goal:** Constantin (2026-12-17): "Is there a way for us to configure subscriptions? For SD? We need one, with normal user configs. And storable in terms of user settings." There was none: RadEAU followed SD passively and the rest-bus only sent Offers. IDs: SC-001..SC-009 (new SRS_sd_client.md).
- [x] SD client core without I/O: Find until offered, Subscribe with an IPv4 endpoint option, Ack/Nack, renewal, expiry, StopSubscribe, event counting (SC-003..SC-007) [agent: claude]
- [x] UDP sockets on the chosen local address (SD port with the group joined, one per event port), StopSubscribe at app exit (SC-003, SC-006) [agent: claude]
- [x] Subscription list in settings.json `sdClient`, checked with every problem named, never started by itself (SC-001, SC-002) [agent: claude]
- [x] sd_client_get/set/start/stop/status on the automation port and MCP (SC-008) [agent: claude]
- [x] Protocols › SOME/IP-SD › Subscriptions panel (SC-009) [agent: claude]
- [x] Unit tests, one over real UDP; web render tests [agent: claude]
- [x] Desktop app on Linux (WebKitGTK under Xvfb, `scripts/examples/sd_ecu.py` in a network namespace over a veth pair): acks, a nack, events, StopSubscribe on Stop and on exit, the list back after a restart [agent: claude]
- [ ] A real ECU: not checked [agent: claude]
- [ ] Desktop app on Windows: not checked [agent: claude]
- [x] Version bump to 0.1.76; CHANGELOG section v0.1.76 [agent: claude]

### v0.1.77 — Long compu scales readable
**Goal:** Constantin (2026-12-17): "The compu method view in the signals view is something impossible, compu methods are too long and we can't see them or even mouse over." The v0.1.72 hover list on a legend name was cut at 24 lines, could not be scrolled and closed when the pointer moved onto it; legend values with a text were cut to one line with an ellipsis whose full text only showed as a native hover title. IDs: GR-026 (new).
- [x] Compu scale panel: a popover opened by a list button (legend row and signal list row) or by clicking the text line; every entry, scrolling, wrapping, word filter, live and cursor rows marked, live row scrolled into view (GR-026) [agent: claude]
- [x] Legend: numbers alone on their line, never cut; the live and cursor texts on their own line under them, wrapping over the row width (GR-026) [agent: claude]
- [x] Unit and render tests (GR-026) [agent: claude]
- [x] Desktop app on Linux: a 256-entry TEXTTABLE over live ecu-netsim traffic, panel and legend [agent: claude]
- [x] Version bump to 0.1.77; CHANGELOG section v0.1.77 [agent: claude]

### v0.1.78 — Pick, save and auto-start SD subscriptions
**Goal:** Constantin's "Go" (2026-12-17) on the five design choices for round 2: pick rows from the loaded ARXML and keep typing; one local address per PC (no change); named sets as JSON files with a default; manual Start plus an opt-in "start with capture"; no TCP, multicast eventgroups, IPv6 or per-row addresses yet. IDs: SC-010..SC-014 (SRS_sd_client.md §2a).
- [x] Catalog services carry their SOME/IP eventgroups (adaptive and classic), example ARXML declares eventgroup 1 (SC-010) [agent: claude]
- [x] "Add from network description" picker fills a row (SC-010) [agent: claude]
- [x] Subscription sets as files: save, load, delete, import, export; one default loaded at start (SC-011..SC-013) [agent: claude]
- [x] "Start with capture" option: live and remote sessions start the client and stop the one they started (SC-014) [agent: claude]
- [x] sd_client_presets / preset_* / options on the automation port and MCP; import and export loopback-only [agent: claude]
- [x] Unit and web render tests [agent: claude]
- [x] Desktop app on Linux with sd_ecu.py: picker, sets, default after restart, start with capture, a failed auto-start shown [agent: claude]
- [x] Version bump to 0.1.78; CHANGELOG section v0.1.78 [agent: claude]

### v0.1.79 — macOS support
**Goal:** Constantin (2026-12-20): "Well need to add macOS support too." Make RadEAU build, capture and run on macOS, and ship it from the release workflow; say what only a real Mac can confirm. IDs: MO-001..MO-006 (new docs/SRS_macos.md).
- [x] Live capture: system libpcap path, BSD `timeval`/`sockaddr`/`nfds_t` layouts (MO-002) [agent: claude]
- [x] /dev/bpf permission remedy (ChmodBPF or sudo), libpcap dependency row on macOS, live source offered (MO-003) [agent: claude]
- [x] Bundle: .icns, macOS 13 minimum, ad-hoc signing; web target safari16 (MO-004, MO-006) [agent: claude]
- [x] CI job on macos-latest: web + Rust unit tests, clippy, app bundle, live capture on lo0 and app smoke (`scripts/e2e-macos.mjs`) (MO-001, MO-005) [agent: claude]
- [x] Release: universal .dmg + helper tarball with README-macos.md; release workflow builds on its own pull requests (MO-005) [agent: claude]
- [x] macOS-only bugs found by the CI run: ecu-netsim monitor sockets non-blocking, DoIP EINPROGRESS 36, timer coalescing on timing threads (time-constraint policy) (MO-001) [agent: claude]
- [ ] A real Mac: Gatekeeper first open, ChmodBPF route, a USB Ethernet adapter, WebGL2 on a real GPU: not checked [agent: claude]
- [x] Version bump to 0.1.79; CHANGELOG section v0.1.79 [agent: claude]

### v0.1.80 — One-click demo and file drop
**Goal:** Constantin's launch-readiness spec (2026-12-20), section 1: a first-time user sees decoded SOME/IP signals plotted live in one click, with no terminal, from the Windows zip, the AppImage or the tarball; and the empty state says which files can be dropped. The simulator was a separate binary (`ecu-netsim`, absent from the bare AppImage) and the window took no dropped files at all. IDs: DM-001..DM-006 (new `SRS_demo.md`).
- [x] ecu-netsim becomes a library + binary; `spawn_embedded` runs the built-in scenario on a background thread (monitor 5560, control 5561, free ports when taken) (DM-001) [agent: claude]
- [x] `demo_start`: in-process simulator once per app run, embedded sensor-fusion catalog active (DM-001) [agent: claude]
- [x] Try demo: ends an opened file or a running capture, starts a Simulator link capture, plots speeds and ranges in two panes, opens Signals (DM-001, DM-002) [agent: claude]
- [x] Welcome panel on the stopped, empty Trace: Try demo, the droppable file kinds, Open capture / Import ARXML buttons (DM-003, DM-005) [agent: claude]
- [x] Files dropped anywhere on the window: overlay while dragging, .pcap/.pcapng/.cap(.gz) open in the Trace, .arxml becomes the network description, result chip (DM-004) [agent: claude]
- [x] Review fix: Start on a silent loopback Simulator link (the demo's remembered source after a restart) starts the in-process simulator there (DM-006) [agent: claude]
- [x] Unit and render tests; desktop app on Linux: demo time to first plotted sample, drop of the fixture pcap and ARXML [agent: claude]
- [ ] Windows zip by hand: Try demo, drop a pcap and an ARXML
- [x] Version bump to 0.1.80 (v0.1.79 went to macOS support, merged first); CHANGELOG section v0.1.80 [agent: claude]

### v0.1.81 — Simulator faults for agents
**Goal:** The launch demo Constantin approved on 2026-12-22: ask an agent to trigger a fault, diagnose it and plot the affected signals live. The simulator had the fault verbs (NS-005) but RadEAU's MCP server could not reach them. IDs: AU-036, AU-037, NS-007, NS-008.
- [x] The monitor link's handshake names the simulator's control port (NS-007) [agent: claude]
- [x] `sim_status` and `sim_fault` on the automation port and MCP, for the simulator being captured, in-process or separate (AU-036, AU-037) [agent: claude]
- [x] The fused lead, track count and quality follow the sensors that deliver, so a radar fault shows in them (NS-008) [agent: claude]
- [x] End-to-end test over radeau-mcp: stop a service, find it from the traffic, bring it back; a second simulator stays untouched [agent: claude]
- [x] Desktop app on Linux: the demo from Try demo to the recovered signal, with screenshots [agent: claude]
- [x] README demo prompt, method counts, CHANGELOG, version bump to 0.1.81 [agent: claude]

### v0.1.90 — Frames know their bus
**Goal:** Constantin (2026-12-22): add CAN with DBC files, then LIN, fully designed and tested before release. Design: docs/DESIGN_CAN_LIN.md; requirements: docs/SRS_can.md, docs/SRS_lin.md. This step gives every frame a bus kind and a channel and changes nothing visible. IDs: CN-001, CN-006 (writer part).
- [x] Bus kind and channel through source, reader, ring, recorder, replay and simulator link (CN-001)
- [x] pcapng writer with one interface per channel; Ethernet-only recordings stay byte-identical (CN-006)
- [x] Every Ethernet-only consumer skips other buses at its entry, with a mixed-ring test (CN-001)
- [ ] Done when: all existing tests and the perf gate pass unchanged

### v0.1.91 — CAN test data
**Goal:** A synthetic vehicle described by two DBC files, with captures, logs and expected values made by an independent tool, so every later step has something to be checked against. Design §5.1.
- [x] vehicle-chassis.dbc and vehicle-powertrain-fd.dbc covering every feature of CN-021; broken.dbc with planted errors
- [x] gen_can_fixtures.py with pinned tools: captures, ASC, BLF, candump log, decode vectors, damaged files
- [x] CI job: regenerate and compare; read the captures with tshark
- [ ] Done when: the CI job is green and the set is under 2 MB

### v0.1.92 — CAN files in the Trace
**Goal:** A capture with CAN or CAN FD frames opens and reads like an Ethernet one. IDs: CN-002..CN-006, CN-010..CN-013.
- [x] CAN frame codec with byte vectors and a property test (CN-002, CN-003)
- [x] Link type 227 read from pcap and pcapng, also mixed with Ethernet (CN-005)
- [x] Trace rows, fixed-mode key, Channel column, row detail (CN-010, CN-011, CN-013)
- [x] can.* filter fields in both evaluators (CN-012)
- [x] Ring holds 60 s of two half-loaded buses (CN-004)
- [x] Done when: rows equal tshark's for the three fixtures; screenshot from the app

### v0.1.93 — DBC import and CAN signals
**Goal:** Drop a DBC file and see names, values and plots. IDs: CN-020..CN-025, CN-030, CN-031.
- [x] DBC importer with diagnostics; ARXML and several DBC files side by side (CN-020..CN-022, CN-024)
- [x] Multiplexed and nine-byte signals in the shared decoder (CN-023)
- [x] Signals explorer, plots, saved plots, CSV and FFT for CAN signals (CN-030)
- [x] Databases restored at start (CN-025)
- [x] MCP methods and schemas (CN-031)
- [x] Done when: every decode vector matches; screenshot with CAN and SOME/IP signals in one pane

### v0.1.94 — CAN in the simulator and the demo
**Goal:** Anyone can see CAN in RadEAU without a device. IDs: CN-040..CN-042.
- [x] Classical and FD bus in ecu-netsim from the committed DBC files, with faults (CN-040)
- [x] The same signal on CAN and, through the gateway, on SOME/IP (CN-040)
- [x] In-process virtual CAN bus on every platform (CN-042)
- [x] Try demo shows CAN rows and one CAN signal (CN-041)
- [x] Done when: decoded values equal the simulated ones; demo screenshot

### v0.1.95 — Live CAN on Linux
**Goal:** Capture from any adapter that has a Linux driver. IDs: CN-043..CN-045.
- [x] radeau-can crate with the port contract and the SocketCAN driver (CN-043)
- [x] Several channels in one capture; losing one keeps the rest (CN-044)
- [x] "CAN bus" source in Settings with support labels (CN-043)
- [ ] CI job on virtual CAN, end to end through radeau-headless and MCP; 18,000 frames/s for 60 s without loss (CN-045)
- [ ] Done when: the CI job is green

### v0.1.96 — CAN log formats
**Goal:** Open the logs people already have. IDs: CN-007.
- [x] ASC, BLF and candump logs converted once to a temporary pcapng (CN-007)
- [x] Damaged and unsupported content counted and shown (CN-007)
- [x] Done when: the same 1,000 frames give the same rows from every format

### v0.1.97 — CAN page, network and agents
**Goal:** Bus health at a glance. IDs: CN-032, CN-033.
- [x] Protocols › CAN: channel state, load, errors, cycle table; can_state for agents (CN-032)
- [x] CAN bus in the Network view (CN-033)
- [ ] Done when: periods and load match the simulator's schedule; screenshots

### v0.1.98 — Release 1 of CAN: read, decode, plot, record
**Goal:** One published release with CAN and DBC, unable to send. Test levels 1 to 5 of the design complete.
- [x] Full test campaign; every release 1 requirement Verified or named as open in the release notes
- [x] README and site: supported files and systems with their support labels, no vendor names
- [ ] Constantin tries it on his own computer
- [ ] Version bump, CHANGELOG, release

### v0.1.99 — Readiness audit fixes
**Goal:** Close the defects the readiness audit found. The CAN iterations below moved up by one release number (sending is now v0.1.100).
- [x] A cut or malformed frame cannot stop the Trace (TR-029)
- [x] A failed Start says why in every view, with a remedy that works for the AppImage (VU-045, CP-045)
- [x] The window fits the screen; the Interface label no longer overlaps (VU-046, VU-047)
- [x] Several ARXML files import as one description, 256 MiB each (SP-038, SP-039)
- [x] Every bundled SOME/IP message is filtered, counted and named (SP-040)
- [x] Default capture includes ICMP, LLDP and MACsec and says what it leaves out (CP-046)
- [x] PTP over UDP shows its domain; a cut capture says so (PT-011, CP-047)

### Kvaser capture, brought forward (unreleased)
**Goal:** Receive-only capture from Kvaser adapters, ahead of sending (asked 2026-12-28). IDs: CN-048, CN-049, CN-061.
- [x] Licence check of the three vendors (SRS_can §3a)
- [x] Driver calls with a time limit, a stand-in library with planted faults (CN-049)
- [x] Kvaser channels, listen-only, classic and FD, in Settings and `capture_start` (CN-048, CN-061)
- [ ] Run against the real driver's virtual channels on Windows (CN-051)
- [ ] Vector: after its download licence and manual are read
- [ ] PCAN: the owner's decision on PEAK's licence
- [x] Fix the Windows debug crash when a capture starts [agent: claude]
- [x] Open the window inside the usable screen area on Windows [agent: claude]
- [x] Drop the not-restored warning once the signal is plotted again [agent: claude]
- [x] Make every check and the end-to-end test pass on Windows [agent: claude]
- [x] Report a closed DoIP port as refused on Windows [agent: claude]

### v0.1.100 — Send CAN
**Goal:** The rest-bus sends messages from the DBC. IDs: CN-060..CN-063.
- [ ] Sending off until allowed per channel and session, for the user and for agents (CN-060, CN-061)
- [ ] CAN messages in the rest-bus config, editor and catalog picker (CN-062)
- [ ] Bus-off and unplugged adapters stop sending (CN-063)
- [ ] Done when: encoded bytes equal the reference tool's; cycle error under 1 ms mean on virtual CAN

### v0.1.101 — Low-cost adapters on every system
**Goal:** Serial and open-protocol USB adapters on Windows, Linux and macOS. IDs: CN-046, CN-047, CN-049.
- [ ] can-adapter-sim: a simulated serial adapter with faults (CN-046)
- [ ] slcan driver, FD included where the firmware has it (CN-046)
- [ ] gs_usb driver for Windows and macOS (CN-047)
- [ ] Done when: both pass against the simulated devices on all three CI systems; label Experimental

### v0.1.102 — Vendor drivers on Windows
**Goal:** Adapters people already own, through the driver they already installed. IDs: CN-048, CN-049, CN-051.
- [ ] Stand-in driver libraries for CI, never packaged (CN-048, CN-049)
- [ ] Three drivers in the order of design §6, loaded from the system folder only (CN-048)
- [ ] Guided check script, virtual-channel mode (CN-051)
- [ ] Done when: Windows CI is green against the stand-ins; labels as earned

### v0.1.103 — Hardware check and release 2 of CAN
**Goal:** What only a real bus can prove. IDs: CN-050.
- [ ] Constantin: two low-cost adapters and a Windows PC with a free driver
- [ ] Checklist run per driver, reports attached, labels moved (CN-050, CN-051)
- [ ] Findings fixed; version bump, CHANGELOG, release

### v0.1.104 — LIN files and LDF
**Goal:** LIN captures open, decode and plot. IDs: LN-001..LN-006.
- [ ] Confirm the link type 212 header and the BLF LIN objects against tshark
- [ ] LIN codec, checksums, Trace rows, filter (LN-001, LN-002, LN-004)
- [ ] LDF importer and decode vectors (LN-003, LN-004)
- [ ] Simulated LIN bus with faults; Protocols › LIN (LN-005, LN-006)

### v0.1.105 — First LIN adapter
**Goal:** Listen to a real LIN bus with one low-cost serial adapter. IDs: LN-007.
- [ ] Choose the adapter by its documented protocol and licence; simulated version of it for CI
- [ ] Driver in listen mode; hardware checklist (LN-007)

### v0.1.106 — LIN schedules
**Goal:** RadEAU as commander or responder. IDs: LN-008.
- [ ] Schedule runner and responder under the sending rules of CN-060 (LN-008)

## v0.2 — Graphing

> **Stale (2026-12-10).** The v0.2–v0.8 roadmap below predates the v0.1.x bench ladder; many of its unchecked tasks were built under v0.1.13–v0.1.47 and the rest are re-planned as v0.1.48–v0.1.67 above. Kept for history; do not build from it.


**Goal:** The chart subsystem per PRD §5 — the product's core — developed against
a synthetic in-app signal source, zero network dependencies.

### v0.2.0 — Chart stack + WebGL2 engine
> 2026-12-04, on user request ("the Signals view is fake"): built the core flow ahead of the synthetic-source plan. Catalog signals decoded from the capture ring (GR-009) feed the charts directly; the synthetic source is no longer needed for the first plots. As-built notes and departures: docs/SRS_graphing.md §9a.
- [x] Signals view wired to real data: catalog explorer from the loaded ARXML, drag a signal onto a pane, live plot from decoded SOME/IP events (GR-009)
- [ ] Synthetic signal source (PRD §3.8: sine/ramp/step/noise at configurable rates) + signal streaming ring (shared Float64Array time axis, zero-order hold, min(user, 200k, 1M) capacity) feeding charts
- [x] Renderer-neutral layout/tick pure-function modules (PRD §5.4)
- [x] Engine handle contract + chart host with probe, fallback resolution, error boundary (retry / switch / copy logs)
- [x] WebGL2 engine: bounds-uniform projection, scissor clip, geometry cache with ±15% guard band, sampled signature + dirty flag
- [x] Allocation policy (64-float start, doubling, 50M cap, hysteresis shrink) + bufferSubData upload discipline
- [ ] Triangle-strip thick lines with miter caps — wired in, not parked *(triangles wired in; miter joins remain)*
- [ ] Context-loss machinery: loss/restore handlers, 10 s re-init, 30 s watchdog, 3-cycle budget with 60 s decay *(built except: 10 s timeout falls back instead of re-init; no init retries / canvas replacement)*
- [x] Point markers below 2 samples/px reusing the line buffer
- [x] Canvas2D fallback wrapped behind the identical handle (series diffing, redraw guard, reshaping fast path) *(hand-written engine over the shared arrays: no copy or remount to diff; redraw guard built)*
- [ ] Engine conformance suite passing against both engines unmodified
- [ ] Early plot spike: single-pane line chart on the wrapped fallback engine fed by the synthetic source — tune the Signals view look before the WebGL2 engine lands

### v0.2.1 — Interaction, autoscale, live loop
- [x] Plot-rect interaction math: wheel zoom 0.85/1.15 cursor-anchored, X/Y/XY modes, drag pan, Fit All
- [x] Clamp pipeline in fixed order (translate-not-compress); no-op gestures fire nothing
- [ ] Three-stage hover throttling with snapped-index dedup
- [x] Window-auto autoscale: binary-search scan, 10% zero-snapped pad, deadband, single-entry memo; manual-locked mode
- [ ] Single rAF loop reading refs; 16→33 ms budget at 200k; push dedup with recorded skip reasons; windowed fetch + empty-window recovery
- [ ] E2E harness bootstrap: launch built binary, random CDP port, per-run profile, first smoke test *(bootstrap landed early in v0.1.2 — `scripts/e2e-smoke.mjs`; remaining: move from dev-server mode to the built release binary)*
- [ ] Requirements GR-/ZM-/AS-/LM- wired into E2E tests per the PRD §5.10 table

### v0.2.2 — Multi-pane + cursor sync
- [ ] Two stacked panes, draggable divider, drag-and-drop signal assignment, merge-on-collapse *(all but the draggable divider)*
- [x] Shared X range + cursor sync via external store (origin tag + applying guard)
- [ ] Readout isolation (time chip + value cells only re-render)
- [ ] Shared ring buffers with incremental pane projections (copyWithin, stable identity)
- [ ] Layout persistence on 500 ms debounce behind restore-complete gate
- [ ] CSV export of the visible window
- [ ] SRS upkeep: extend `docs/SRS_graphing.md` (seeded) with implementation learnings in the same changes; set requirement Status/Test columns as GR-/ZM-/AS-/LM-/MG- tests land

### v0.2.3 — FFT view
- [ ] One compute module: median-delta fs estimate, ZOH resample, Hann, radix-2 FFT, one-sided scaling with 1e-20 floor
- [ ] 100 ms recompute timer gated on visibility; N selector 256–4096 with resolution/span display
- [ ] Asymmetric dB axis hold (instant expand, ~3%/s decay) with reset rules
- [ ] Detachable PiP panel via root portal with persisted clamped geometry — second thin mount over the same module
- [ ] FF- requirements wired into E2E tests

## v0.3 — Protocol codecs + streaming

**Goal:** Wire-format codecs and the bounded core→UI streaming pipeline.

### v0.3.0 — Protocol codec core
- [ ] Ethernet II / 802.1Q / IPv4 / UDP parse + build with valid checksums; bounded, panic-free on malformed input *(Ethernet II / IPv4 / UDP already landed early with the dev frame generator — remaining: 802.1Q)*
- [ ] SOME/IP header codec + protocol classification (SOME/IP / SD / gPTP / ARP / other) per PRD §3.4 (SP-001..003)
- [ ] SOME/IP-SD payload codec: flags, entries, options (wire format only)
- [ ] gPTP message codec: Sync, Follow_Up, Pdelay set, Announce (PT-001 wire format)
- [ ] Shared test-vector corpus checked in as data; codec round-trips byte-identical
- [ ] SRS upkeep: extend `docs/SRS_protocols.md` (seeded) with codec implementation detail; wire SP- Status/Test columns as vectors land

### v0.3.1 — Channel abstraction + streaming pipeline
- [ ] Uniform channel API with compile-time backend selection, status enum, stable selection identifiers (PRD §3.5)
- [ ] Stub backend (driverless CI) + in-process loopback pseudo-channel (8192-frame bounded echo queue, drop-oldest, diagnostics)
- [ ] Timebase: u32 ms monotonic latch, session rebase, timebase-switch detection; optional network timestamp (ns) carried through (PRD §3.3)
- [ ] Reader thread with adaptive idle backoff (1→10 ms) as a pure tested module
- [ ] Deadline-based batch cadence as pure function `(elapsed, interval) → bool` + emit-ceiling tests
- [ ] Credit-based backpressure: 3 in-flight cap, one ack per animation frame, 4,000-frame drop-oldest accumulator
- [ ] Wire-frame projection (storage vs wire split per PRD §3.4)
- [ ] Consumer registry with emission tiers (off / 1 Hz background / full) and 25 ms disable debounce
- [ ] SRS upkeep: enumerate PF- requirement rows in `docs/SRS_streaming.md` (seeded) as the pipeline lands, citing its bounds and gates

## v0.4 — ECU Network Simulator

**Goal:** `ecu-netsim` — virtual switch, SOME/IP runtime with service discovery,
gPTP sync, and the sensor-fusion scenario; RadEAU consumes its monitor stream as
the default channel (PRD §7).

### v0.4.0 — Virtual network + monitor link
- [ ] Virtual switch: per-port bounded queues with drop counters, store-and-forward latency/jitter, fully serialized Ethernet/IPv4/UDP frames (NS-001, NS-003)
- [ ] Event scheduler: real-time pacing + accelerated deterministic mode, one seeded RNG, no wall-clock reads in behavior models (NS-002)
- [ ] Monitor/inject data plane (TCP 5560): version handshake, length-prefixed records with ns switch timestamps, gap records on overflow
- [ ] Control channel (JSON-RPC, TCP 5561): scenario load/start/stop/status, node and service listing
- [ ] Simulator-link channel backend in RadEAU; frames visible end to end through a debug frame log
- [ ] Scenario config: versioned seeded YAML with field-level validation errors (NS-006)

### v0.4.1 — SOME/IP runtime + service discovery
- [ ] Server/client runtimes: cyclic events with jitter, request/response with latency model, session-id discipline (SP-003)
- [ ] SD server lifecycle: initial delay → doubling repetition → cyclic offers, TTL, StopOffer, reboot flag (SD-001, SD-002)
- [ ] SD client: find, subscribe/ack before events, TTL renewal, Nack handling (SD-003)
- [ ] E2E: two simulated nodes discover, subscribe, and exchange events observable on the monitor stream

### v0.4.2 — gPTP + sensor-fusion scenario + fault injection
- [ ] Per-node clock model (initial offset, drift ppm) + two-step sync + pdelay + servo convergence (PT-001, PT-002)
- [ ] Ground-truth kinematic scene shared by all sensor models, seeded (PRD §7.6)
- [ ] Camera/radar/lidar/vehicle-dynamics ECU models + fusion ECU (PTP-aligned association + alpha-beta filter, fused tracks + stats, SetFusionMode method)
- [ ] Fault-injection verbs on the control channel, one E2E per verb (NS-005; PRD §7.7)
- [ ] CLI polish (`--scenario --seed --accelerated --monitor-port --control-port`); default sensor-fusion scenario checked in

## v0.5 — Decode and live data

**Goal:** Service catalog, dual decoders locked by shared vectors, and live
traffic wired into the already-built views.

### v0.5.0 — Service catalog + dual decoders
- [ ] Catalog YAML: services, methods, events, eventgroups, payload layouts, scaling, units; parse-once lookups + atomic version counter (PRD §3.4)
- [ ] Core payload decoder: fixed offsets, byte-order override, bit slices, missing-on-truncation (SP-004, SP-005)
- [ ] UI payload decoder: plain-number path ≤ 53 bits, identity-keyed per-(service,method) caches, zero-alloc-when-warm assertion
- [ ] Shared payload vector corpus; both decoders green against it
- [ ] Synthetic catalog generator committed as a fixture generator
- [ ] AUTOSAR Ethernet Communication Extract: author the sensor-fusion network as a real ARXML extract (SOME/IP service-interface deployment, sockets, PDU triggering) checked into the repo; importer maps it into the same in-memory catalog model as native YAML; ecu-netsim and the app consume one shared definition

### v0.5.1 — Live wiring: trace, network, signals
- [ ] Frame history ring: 100,000 cap + 256 MB payload byte budget + time-window eviction on 5 s timer; background consumer
- [ ] Trace view wired live: adaptive 50/100 ms flush, 200,000-row cap, chunked rehydration, filtering over a prebuilt lowercased/hex live index
- [ ] Network view wired live: passive SD observer (state machines, subscription edges, TTL, reboot detection — SD-004, SD-005) + PTP status (NV-001..003)
- [ ] Signals view wired live: catalog signal picker; decoded events feed the signal rings, replacing the synthetic source
- [ ] Keep-alive suspend/resume verified under live data for Trace, Network, Signals
- [ ] Specs: write `docs/SRS_trace_view.md` (TR-); set NV- Status/Test columns in `docs/SRS_ecu_netsim.md` as Network-view tests land

## v0.6 — Recording, replay, analysis

**Goal:** JSONL recording with network timestamps, paced replay, and one-pass
bulk analysis.

### v0.6.0 — Recording + replay
- [ ] Seeded scenario-recording fixtures via `ecu-netsim` accelerated mode (sine/ramp/step/noise profiles + large-file variant)

### v0.6.1 — Analysis mode
- [ ] Bulk-analysis command: one blocking-pool pass, per-signal parallel timestamp/value arrays, irregular axes
- [ ] Nearest-timestamp companion command; jump from analysis into replay
- [ ] E2E: analysis of a multi-hundred-MB synthetic recording within budget

## v0.7 — Transmission and automation

**Goal:** SOME/IP transmission authoring and the ghost-user automation surface.

### v0.7.0 — Simulation + transmission
- [ ] One-shot method invocation, event publication, raw frame injection; cyclic tasks (atomic interval, mutex payload, live edits)
- [ ] Simulation view wired live: frame/signal authoring, cyclic task management, presets
- [ ] Transmit-only (inject-only) mode: no reader, recording rejected

### v0.7.1 — Automation surface
- [ ] Decoded signal subscriptions: coalesced latest-wins, client min interval, drop counters, zero-subscriber short-circuit
- [ ] Hot-path fan-out discipline: preallocated serialization, coalesced writes, bounded queues (PRD §4.6)
- [ ] Script runner: unbuffered Python spawn, rate-limited output events, clean reaping

### v0.7.2 — Node plane (frame-level API)
**Goal:** External nodes attach to the core (TCP 5562), inject and receive frames over any channel backend, with origin-tagged fan-out and no echo to the originator (PRD §8.3).
- [ ] Node plane server (TCP 5562): version handshake, node identity registry, subscribe + inject with `remote` + node-id tagging routed like channel traffic
- [ ] Fan-out without echo: origin-tag routing to every sink except the originator; injection-signature window re-tags physical loopbacks — pure module with unit tests
- [ ] Bounded per-node outbound queues with drop counters; node cap; active-session gating with clear rejection; §8.1 security posture on external bind
- [ ] Source attribution end to end: Trace shows the originating node per frame; Network view node registry reflects live attach/detach
- [ ] E2E: two API nodes exchange frames through the core with zero echo, over both the loopback and simulator-link backends
- [ ] Node session state machine (PRD §8.3): hello/welcome/subscribe/bye JSON control messages, handshake timeout, CONNECTED→DECLARED→ACTIVE→CLOSED with REJECTED reasons; transitions as core events (JSONL + UI stream) feeding the Network connectivity panel

## v0.8 — Hardening and release

**Goal:** CI performance gates, soak evidence, settings, and the first tagged
release.

### v0.8.0 — Performance gates + soak
- [ ] Performance baseline script with CI enforcement (PRD §4.8 thresholds)
- [ ] Parameterized soak harness with named profiles + scenario matrix; progress assertion; evidence bundles
- [ ] Overnight resident-slope release gate active
- [ ] Burst scenario profile for `ecu-netsim` (traffic bursts + micro-burst modes) as the stress injector

### v0.8.1 — Settings + release ritual
- [ ] Versioned settings file owned by the core with migration on load; localStorage only for disposable view state
- [ ] Scripted release: lockstep version bump, canonical build, release info, staged zip, tag-or-fail
- [ ] First tagged release with full evidence bundle

---

### v0.1.3 — Functional prototype — simulator node streams to Trace (COMPLETE)
> Pulled forward on user direction (2026-08-26): visual tailoring needs a live simulator node in Trace, not the dev generator. First even-split Codex/Grok delegation wave; Claude coordinates, pins contracts, integrates.
**Goal:** A user can start ecu-netsim, connect the app to it over the monitor link (TCP 5560), and watch the simulated sensor-fusion network stream live in the Trace view — the functional substrate the v0.1.2 visual-tailoring work resumes on. Minimal vertical cut of v0.3.x/v0.4.0; those iterations later formalize what this one pins.
- [x] radeau-proto codecs: SOME/IP header (SP-001..003 cut), minimal SOME/IP-SD payload (OfferService entries + TTL), gPTP Sync/FollowUp — bounded, panic-free, round-trip vectors [delegated: Codex]
- [x] ecu-netsim minimal live mode: sensor-fusion cast (SRS_ecu_netsim §6) emitting cyclic SOME/IP events + SD offers + gPTP sync as fully serialized wire frames through a ns-stamped virtual switch, deterministic under --seed [delegated: Codex]
- [x] ecu-netsim monitor link (TCP 5560, loopback bind): JSON handshake line (version, scenario, ports) then length-prefixed binary records {u32 len, u64 switch-ns, u16 port, u8 dir, frame bytes}; bounded outbound queue emitting gap records on overflow (SRS_ecu_netsim §8) [delegated: Codex]
- [x] Core frame sources behind one reader (minimal cut of v0.3.1): devgen source + simulator-link TCP source (connect, handshake, record stream, reconnect with backoff), capture_start takes a tagged SourceSpec [delegated: Grok]
- [x] Capture reader parses link records via radeau-proto (Ethernet/IPv4/UDP → SOME/IP | SD | gPTP classification) into the existing accumulator → frames:batch path; session endpoint table delivered to the UI via a capture:session event; link state via capture:link events [delegated: Grok]
- [x] UI: capture source picker (Dev generator | Simulator link 127.0.0.1:5560) + link status chip in the Trace toolbar; endpoint names resolved from the session table with static fallback; browser mode keeps the devgen mirror only [delegated: Grok]
- [x] Integration: E2E extends e2e-smoke to launch ecu-netsim, start a simulator-link capture, and assert live simulator frames rendered in Trace; README run recipe; smoke test [integration: Claude]

### v0.1.4 — Catalog pulled forward — AUTOSAR extract, decode, truthful payloads (COMPLETE)
**Goal:** The trace reads like CANoe: catalog names on every row, decoded signal values (name/raw/scaled/unit) in the dissection, simulator payloads carrying real encoded signals per the checked-in AUTOSAR extract — one shared definition (SRS_protocols §4). Pulled forward from v0.5.0 on user direction (2026-08-28); v0.5.0 keeps live view wiring.
- [x] AUTOSAR communication extract authored: catalog/sensor-fusion.arxml — base types, linear compu-methods with units, record payload types, service interfaces, SOME/IP deployments (ids), provided instances (sockets) [Claude]
- [x] radeau-catalog crate: ARXML-subset importer (quick-xml) → in-memory catalog model (services/events/byte-aligned signals with factor/offset/unit), per-element import diagnostics, serde JSON projection for the UI [delegated: Codex]
- [x] ecu-netsim payloads become truthful: encode each event's signals per the extract layouts (deterministic waveforms, seeded phase), remainder zero-filled — no random payload bytes [delegated: Codex]
- [x] Core catalog integration: load the extract at startup + catalog_model command + catalog:state event; dissection payload section decodes to name/raw hex/raw dec/scaled/unit when the catalog knows the event [delegated: Codex]
- [x] UI: catalog-driven names in Trace rows (service.event from catalog_model, static table fallback), decoded five-column table in the dissection payload section (SRS_visual_ui §5.2), catalog rail button shows the real load state [delegated: Grok]
- [x] E2E trace-content phase: assert catalog names render in rows (CameraObjects.ObjectList, FusionStats), dissect one frame per class and assert NO "malformed" layer, decoded signal table shows named signals with units and plausible scaled values [delegated: Grok]

### v0.1.5 — Honest wire truth — classification, direction, stats (2026-08-29 — E2E green: 6 classes rendered, VLAN lidar on 30501 classified, stats received=199) (COMPLETE)
**Goal:** Every parseable frame becomes an honest trace row: VLAN-tagged and off-port SOME/IP classified, ARP/IPv6/TCP/ICMP/other shown as what they are — never a silent drop (SRS_protocols §2 conformance). Direction comes from the source or renders "—"; skip/drop counters are visible; dead controls stop pretending. Hardens the sim path now and is the prerequisite for the NIC backend. First rung of the bench-proto ladder from the 2026-08-28 bench-readiness audit.
- [x] 802.1Q VLAN codec in radeau-proto (0x8100 + QinQ 0x88A8, PCP/DEI/VID, effective inner EtherType + payload offset); classify_frame and dissect consume it (no more hardcoded IPv4/UDP field offsets); payloadPreview overhead fixed for tagged frames
- [x] Port-agnostic SOME/IP classification by header plausibility (protocol_version, length consistent with datagram) with 30490 as the SD fast-path; cold-path dissection gates the SOME/IP attempt on port/plausibility and gives other UDP an honest 'Data (n bytes)' layer
- [x] Honest Other classes end to end: PROTO_ARP / PROTO_OTHER_UDP / PROTO_OTHER (IPv6/TCP/ICMP labels from carried EtherType/IP-proto), retained in the frame ring for dissection, projectRow branches added and the unknown-code default renders 'Unknown (n)' instead of gPTP; Rust/TS proto-code mirror test pins the tables
- [x] gPTP message-type fidelity: parsed msg_type flows through the batch ty column — Sync/FollowUp/Announce/Pdelay rows named correctly with per-type delta keys (classify_frame stops discarding the parse)
- [x] Direction truth (SP-009): semantics pinned relative to RadEAU's host (Rx observed / Tx originated / unknown); classify_frame takes direction from the caller instead of hardcoding rx:true — simulator frames map to Rx through an explicit tested function (the monitor record's direction byte is the switch's port side, not RadEAU's), devgen keeps its synthesized share, DIR_UNKNOWN reserved for sources that cannot know; Dir column renders '—' for unknown; the capture.rs test that pinned the hardcode is rewritten
- [x] Endpoint identity by address: src/dst IPv4 + src MAC columns in FrameBatch, dynamic endpoint table (first-sight indexes, capture:session re-emit, 255-sentinel overflow bucket), SD/gPTP fixed-mode and delta keys by source address instead of port index
- [x] capture:stats 1 Hz event {classified, skippedOther, accumulatorDropped, gapDropped} — accumulator drop counter added — surfaced as counter chips beside the Trace link chip and in the Network connection panel (eprintln diagnostics are void under windows_subsystem)
- [x] Honesty polish: Arm-recording switch disarmed with 'recording arrives v0.6' tooltip (currently shows a red Recording indicator while writing nothing), mock Settings groups (Transmit-only, Automation token, Diagnostics, Memory) disabled with arrives-vX captions, capture_start rejections kept in sessionStore and shown inline in Settings instead of being swallowed
- [x] SRS_protocols §2 and SRS_visual_ui updated to match; E2E: VLAN-tagged + off-port SOME/IP + foreign-traffic fixtures render honestly as their classes, stats chip visible, no silent drops

### v0.1.6 — Live NIC capture — pcap backend, Windows + Linux (2026-08-29 — live loopback + pcap replay E2E green; release-bundle smoke in backlog) (COMPLETE)
**Goal:** Capture backends I, built without bench hardware: everything is developed against drivers/SDKs and fixtures, and checked on a real network through the app's own diagnostics. Two attach paths are planned (2026-08-29): Ethernet frames forwarded over a tunnel (Npcap on a virtual L2 adapter, or a remote capture process streaming pcap records) and Vector VN hardware (v0.1.10). This iteration delivers the Channel trait now that five backends are concrete, a pure-Rust pcap/pcapng file+stream source (no driver, works over any tunnel, replays recorded captures as fixtures), the libpcap/Npcap live backend (never bundled, never elevating, wpcap delay-loaded), a portable release bundle, an on-disk log + copy-able diagnostics report as the remote-debugging channel, and ring→pcap export so a session can be kept as a pcap. Supersedes the backlog entry "Npcap/libpcap live-capture backend + capture-privilege diagnostics in Settings"; implements decision D6's deferred backend.
- [x] Live backend (CP-010..013): `radeau-livecap` crate binding wpcap.dll / libpcap.so at RUNTIME via libloading + hand-written FFI (no SDK, no link-time dependency — supersedes the pcap-crate plan), SourceSpec::Live{interfaceId, filter}, promisc + immediate mode + 100 ms timeout + ns precision when negotiable, default BPF filter aligned with the classifier, host-ns timestamps, ps_drop → kernelDropped, errors mapped to remedies
- [x] Windows story: no SDK needed (runtime binding); Npcap absence/admin-restriction surfaced as Dependencies + link-error diagnostics with the installer-option remedy; driver VLAN-stripping note in the Npcap row detail
- [x] Linux story: libpcap.so runtime binding (load order .so.1 / .so.0.8 / .so); PermissionDenied on device open mapped to a diagnostic naming the exact `setcap cap_net_raw,cap_net_admin+eip` command; app never elevates (PRD §3.5) — implemented and unit-tested on Windows; first Linux run pending
- [x] capture_list_interfaces command (stable ids: NPF GUID / ifname per PRD §3.5 selection identifiers, friendly names, up/loopback flags) + Settings NIC picker with refresh button and inline error text; SourceKind grows 'live' across captureSource/sessionStore/SettingsView, locked while running like the other sources
- [x] Timestamps: Precision::Nano negotiated with silent micro fallback, achieved precision recorded in capture:session; sessionEpochMs wall-clock anchor in capture:session + session/wall Time-column format toggle in the display-settings popover
- [x] capture:stats gains kernel-level drops (pcap ps_recv/ps_drop) so a broadcast storm is visible as loss, not a quiet bus
- [x] Ring→pcap export: command snapshotting the FrameRing (65,536 frames / 96 MiB of raw wire bytes, survives UI stalls) to a classic pcap file with absolute timestamps from the session epoch, plus a UI entry — the first bench day becomes evidentiary before JSONL recording lands in v0.6
- [x] Release readiness: devgen compiled out of release builds (cfg gate landed), live-source loopback E2E phase green on this machine; the release-bundle E2E smoke phase moved to the backlog item "Release-bundle E2E smoke phase"
- [x] Channel trait (PRD §3.5: open/read/status/close, stable selection ids, capability flags for direction/timestamp-source/transmit) introduced now that five backends are concrete (devgen, sim-link, pcap file/stream, Npcap/libpcap live, Vector XL); devgen and sim readers moved behind it with no behavior change; stub backend for driverless CI
- [x] pcap/pcapng file + stream source: pure-Rust record parser (magic/endianness/ns-vs-us, pcapng EPB/IDB with per-interface link type), opens a file (paced replay or as-fast-as-possible) or a TCP/stdin record stream (remote `tcpdump -w -` / dumpcap through any VPN, L3 included) preserving the remote wire timestamps; the same path replays captures taken on another machine — the bench-to-fixture loop
- [x] Blind-development protocol: on-disk radeau.log (backend probes, device lists, open errors, session lifecycle, stats snapshots) because the binary has no console; Settings Diagnostics panel made real with a copy-report button (OS, Npcap/vxlapi presence + versions, interface list, last errors, counters) — the remote-debugging channel for testing on another machine
- [x] Local live verification: `ecu-netsim --udp-target 127.0.0.1` emits real SOME/IP/SD datagrams; E2E phase captures the Npcap loopback device and asserts SOME/IP rows with 127.0.0.1 endpoints (skips honestly when Npcap or the loopback device is absent); pcap-file replay phase already unconditional
- [x] Settings › Dependencies group (SRS_visual_ui §5.7): read-only probes for Npcap (service + wpcap.dll version, admin-restricted detection), libpcap (.so presence/version), Vector XL Driver Library (vxlapi64.dll version) + Vector driver package — status chip Installed/Missing/Incompatible/Blocked per row, detected path/version, 'Open download page' action to the official vendor page when not installed (never bundled, never elevated), Refresh; sources with a missing dependency disabled in the Interface select with the reason; probe results included in the Diagnostics report
- [x] Recorder view honesty (SRS_visual_ui §5.3): fabricated recent-captures list replaced by the empty state, record controls disabled with the v0.6 caption, Export buffered frames action with count/size, Replay panel opens a .pcap/.pcapng into the pcap source
- [x] UI for the file/stream sources: Settings Interface select gains 'pcap file' (path picker via tauri-plugin-dialog, realtime/fast pace toggle) and 'pcap stream' (host:port); a closed link on a running session returns the run control to Start (CP-005); Time column session/wall toggle uses sessionEpochMs (CP-009)
- [x] docs/SRS_capture.md (CP-001..009) written as the normative spec for the channel layer, pcap sources, export, log, and probes [Claude]
- [x] Simulation + Automation views honesty (SRS_visual_ui §5.4/§5.5): mock controls, fabricated scripts and console output replaced by honest empty states naming the arriving version; static mock data removed

### v0.1.7 — Trace filtering — per-column, spec §5.2 (2026-08-29 — E2E filters Protocol/Dir/Name green) (COMPLETE)
**Goal:** Filter the trace by Service:Method, Name, Protocol, and Direction through the per-column header-glyph popovers SRS_visual_ui §5.2 already fully specifies (no horizontal toolbar). Pure projection-stage predicates over the untouched ring — filter BEFORE collapse/window so Fixed shows the latest matching frame per key and Sequential windows hold N matching rows — with honest filtered-state display. Needs v0.1.5 (Other classes + real direction) to be meaningful on bench traffic.
- [x] Projection-layer filter engine in traceDisplay: criteria {services, names, protocols, dirs} (null = column unfiltered, zero-cost fast path) composed BEFORE collapseFixed/windowSequential; session-scoped state beside mode/pinned/historyWindow; unit tests beside the existing collapse/window suite
- [x] Raw numeric fields carried on TraceFrame by projectRow (proto, svc, method, srcEp, dirBit, msgType) so predicates are integer Set lookups and Name/Service selections key by (svc,method) — catalog loads mid-session don't invalidate active filters
- [x] Service:Method + Name header-glyph popovers per SRS_visual_ui §5.2: the two inert IconButtons wired — accent-primary tint while active, 250 px popover with search, select-all/deselect-all + selected/total count, Cancel/Apply, everything-selected clears the filter; values from a memoized ring-snapshot pass
- [x] Protocol + Direction column filters with the same glyph+popover treatment (small fixed value sets, no search field); pinned keys do NOT bypass filters, pin set survives filter round-trips
- [x] Filtered-state honesty: 'Filtered · shown/total' chip in the top-right chip stack, 'No rows match the active filters' empty state when the ring is non-empty, expansion cleared on Apply like mode change; pausedBuffered stays the raw pre-filter ingest count
- [x] Perf guardrails: Sequential filter scans the ring tail backward collecting up to historyWindow matches, unfiltered path keeps today's exact cost; verified under the devgen burst profile
- [x] E2E filtering phase: apply and clear each filter kind, assert row sets, active-glyph tint, Filtered chip counts, and the filtered empty-state copy

### v0.1.8 — ARXML import for real extracts (2026-08-29 — importer corpus green; drag-drop in backlog) (COMPLETE)
**Goal:** Open a tool-exported AUTOSAR Ethernet Communication Extract from the UI and get an honest catalog: schema-valid COMPU-METHODs, encoding-keyed base types, attribute/ref-resolved deployments, FIELDS — with every skipped element visible as a diagnostic and never a silent fallback to the embedded demo (today's worst failure mode: wrong decode presented confidently). Supersedes the backlog entry "ARXML / FIBEX service-catalog import"; adaptive-platform extracts first, classic System Descriptions loudly detected (full classic ingest stays in backlog until classic extracts are in demand).
- [x] Runtime import path: tauri-plugin-dialog file picker (.arxml filter) + window drag-drop → catalog_import(path) on a worker thread → catalog:state carrying source label + diagnostics payload; reload/unload semantics replace the current boolean toggle over the embedded extract
- [x] Diagnostics surfaced end to end: count badge on the catalog rail button + expandable diagnostics panel with element-path context; fatal parse/read errors and any fallback-to-embedded explicit and labeled — the silent .ok() fallback in catalog.rs removed
- [x] Importer structural upgrade: XML attributes recorded in the DOM (DEST, BYTE-ORDER), absolute-path reference index replacing leaf-name HashMaps (cross-package short-name collisions diagnosed, not last-write-wins mis-bound), EVENT-REF/FIELD-REF-based deployment matching with short-name fallback diagnosed, dec/0x/0b numeral parser for ids
- [x] Schema-valid COMPU-METHOD parsing: CATEGORY + COMPU-INTERNAL-TO-PHYS/COMPU-SCALES with COMPU-RATIONAL-COEFFS for LINEAR/SCALE_LINEAR (single-scale; multi-scale diagnosed), TEXTTABLE value tables onto Signal (SRS §5 value-table index), UNIT-REF resolved against UNIT elements
- [x] Base types keyed on BASE-TYPE-SIZE + BASE-TYPE-ENCODING instead of literal names; BaseType widened to u8-u64/i8-i64/f32/f64/bool per SRS_protocols §5; decode() and the dissection decoded-table shape extended to match
- [x] FIELDS + SOMEIP-FIELD-DEPLOYMENT parsed into the existing model (notifier → Event, getter/setter → Methods) — field notifiers are the most common real-world SOME/IP construct and currently dissect nameless
- [x] catalog/sensor-fusion.arxml re-authored schema-valid (real COMPU-SCALES structure) so the round-trip test stops being self-referential; ecu-netsim encode and all importer tests stay green against the re-authored extract
- [x] Robustness: BOM/UTF-16 detection + transcode, CDATA text handled, file-size threshold with a clear diagnostic, import off the startup path with a progress event; classic System Description markers (SERVICE-INSTANCE-COLLECTION-SET, SOCKET-ADDRESS, PDU-TRIGGERING) detected → loud 'classic variant not yet supported' diagnostic instead of silent zero services
- [x] Real-ARXML fixture corpus: schema-valid compu-methods, DEST-attributed refs, colliding short-names across packages, hex ids, FIELDS-bearing interface, a classic-variant sample asserting the loud diagnostic + a generated multi-MB fixture with a parse-time budget test

### v0.1.9 — DoIP on the wire (2026-08-29 — DoIP TesterPresent dissection E2E green) (COMPLETE)
**Goal:** DoIP (ISO 13400-2) joins SOME/IP/SD/gPTP as a first-class displayed protocol: UDP-13400 discovery decoded in full, TCP-13400 sessions dissected boundary-aligned with honest mid-stream labels and a UDS SID sub-layer. Specced in SRS_protocols with the PRD v1 non-goal amended deliberately; bounded per the house discipline (full TCP reassembly stays in backlog).
- [x] Spec first: DoIP section in docs/SRS_protocols.md §6 (header validation, payload-type table, discovery/diagnostic layouts, boundary-aligned TCP rules, UDS sub-layer, simulator cast; SP-011..014); PRD non-goal narrowed to transmission/tester roles/full UDS; DOIP_TY_* code table pinned in codes.rs + wireCodes.ts [Claude]
- [x] TCP header codec in radeau-proto (ports, seq/ack, data-offset, flags, window; options length-skipped; bounded, missing-not-partial like udp.rs) + TCP layer in dissect for non-13400 traffic
- [x] DoIP codec in radeau-proto: header + payload decoders for 0x0000 NACK, 0x0001-0x0004 vehicle identification/announcement (VIN, logical address, EID, GID), 0x0005/0x0006 routing activation, 0x0007/0x0008 alive check, 0x4001-0x4004 entity status/power mode, 0x8001-0x8003 diagnostic message + acks; payload-length sanity cap
- [x] Classification + dissection: UDP/TCP port 13400 → PROTO_DOIP with payload-type identity in the batch columns; DoIP layer in the dissector; payload-type name table driving row names ('Vehicle Announcement', 'Routing Activation', …)
- [x] DoIP over TCP phase 1 (no connection state): boundary-aligned multi-message dissection when the segment starts with a valid DoIP header, honest 'DoIP (continues in next segment)' / 'TCP payload (mid-stream)' labels otherwise; UDS SID sub-layer for 0x8001 (session control, read/write DID, DTC read, security access, routine control, download set, TesterPresent, SID+0x40 responses, 0x7F NRC)
- [x] Fixed-mode DoIP keying: discovery/status rows by payload type, diagnostic messages by src→tgt with the UDS SID response-bit folded so request/response pairs share one live row and TesterPresent shows its cadence in Δ-per-key; deltaKeyOf mirrored
- [x] ecu-netsim DoIP cast member: vehicle announcer + a tester session (routing activation, TesterPresent cycle, a periodic ReadDataByIdentifier) so the demo and E2E carry DoIP traffic deterministically
- [x] E2E DoIP phase: DoIP rows present with named payload types, one UDP discovery and one TCP diagnostic frame dissected with no bogus-malformed layers, UDS sub-layer fields asserted

### v0.1.10 — Vector XL Ethernet backend (Windows)
**Goal:** Vector VN Ethernet interfaces (VN5610A/5620 two-port, VN5640/5650 switch-class with tap modes) as a first-class capture backend behind the Channel trait, via our own FFI binding of the XL Driver Library's network-based Ethernet API: direct 100BASE-T1/1000BASE-T1 attach, hardware ns timestamps as network time, real RX/TX-ack/TX-error direction, VLAN and FCS-error flags — the trustworthy timing path for gPTP and the transmit substrate for v0.7. Built without the hardware against the header and a mock API; verified on a machine with VN hardware through the v0.1.6 diagnostics/log/export loop. Windows-only by nature of the XL API; vxlapi64.dll loaded at runtime so the app launches without Vector drivers.
- [ ] radeau-vxl binding crate: bindgen over vxlapi.h from the user-downloaded XL Driver Library (path via env var, header never committed), vxlapi64.dll loaded at runtime with libloading, struct-size/offset static assertions against the documented layouts, version check at load
- [ ] Thin VxlApi trait over the calls actually used (driver open/close, driver config + Ethernet channel enumeration, network-based Ethernet open/activate/receive/deactivate/close, timestamp sync) with the dynamic-loaded real implementation and a mock that replays canned XL event streams — every line above the trait unit-tested without hardware; check whether the driver package installs a virtual Ethernet channel and use it if so
- [ ] Vector backend behind the Channel trait: VN Ethernet channels/measurement points enumerated as stable ids, network-based API (VN5610A/5620/5640/5650), hardware ns timestamps carried as network time, RX / TX-ack / TX-error direction, VLAN + FCS-error flags, T1 PHY master/slave + link speed surfaced in Settings
- [ ] Settings + diagnostics: Vector channel picker with refresh; 'Vector driver not installed' / 'no Ethernet channels' / 'channel in use by another application' diagnostics; radeau.log + copy-report coverage of the Vector probe
- [ ] Hardware verification protocol on a machine with VN hardware: scripted checklist (driver version, channel list, first frames, timestamp sanity against gPTP cadence, direction, VLAN visibility, stats) + ring→pcap export of the session; first hardware defects fixed against those captures
- [ ] Transmit entry point (xlNetEthSend) reserved behind the Channel capability flag for v0.7 — declared, not wired, documented

### v0.1.11 — Bench kit — portable build, pcap recording, bench-day polish (2026-08-29 — portable zip + release smoke + recording E2E green) (COMPLETE)
**Goal:** Everything a Windows bench test needs in one zip and one page: a portable release build (embedded frontend, no dev server, devgen absent, sensible default source), a release-bundle E2E smoke, continuous pcap recording while capturing (the honest replacement for the disabled record switch until JSONL recording lands in v0.6), and the small bench-day items the audit flagged. Added 2026-08-29 while the user was away; v0.1.10 (Vector XL) stays blocked on the XL Driver Library header.
- [x] Portable build: `npm run build:portable` → dist-portable/RadEAU-<version>-win64.zip (release radeau.exe with embedded frontend, ecu-netsim.exe, fixture pcap, extract, README-portable.md); app_info command drives devgen hiding + default source (live when Npcap is installed, else pcap) in release builds; About shows version/profile [delegated: Grok]
- [x] Release-bundle E2E smoke (`npm run test:e2e:release`): launches the zipped release exe with no dev server, asserts shell, no Dev generator option, About profile release, fixture replay with a DoIP row, Dependencies rows [delegated: Grok]
- [x] README § Bench test on another machine: build, zip contents, prerequisites, first-run checklist, problem-report recipe (Diagnostics report + radeau.log + pcap export) [delegated: Grok]
- [x] Continuous pcap recording while capturing (SRS_capture §7, CP-014..016): record switch armed → every classified frame is appended to a pcap file by a buffered writer thread with drop-oldest queue and counters; filename from session start; recording indicator truthful (error face only while bytes are being written); Recorder panel shows path, frames, bytes live [Codex + Grok]
- [x] Bench-day polish: Windows NIC VLAN-stripping note in the Npcap dependency detail; final stats logged at session end; capture:stats includes `recordingDropped`; Trace 'Recording' chip while recording

### v0.1.12 — Standard protocol dissection — the bench NIC reads like Wireshark (2026-08-30) (COMPLETE)
**Goal:** Every standard protocol a bench NIC carries gets its own honest row and a real dissection (SRS_protocols §7, SP-015..018): IPv6 with extension headers and ICMPv6 neighbour discovery, transport dispatch over IPv6 (SOME/IP and DoIP included), IGMP/SCTP, the UDP application set (DHCPv4/v6, DNS/mDNS/LLMNR, NTP, SSDP, PTP over UDP, TFTP, SNMP), the L2 set (LLDP, AVTP, MACsec, EAPOL) and the TCP set (HTTP, TLS with SNI, SSH). Requested 2026-08-30 after "EtherType 0x86DD" showed up undecoded.
- [x] Spec + contract: SRS_protocols §7 matrix (classes, triggers, ty/se semantics, Name/Type tables, dissection fields, keys), SP-015..018 rows, PROTO_* 12..28 + per-class ty tables pinned in codes.rs and wireCodes.ts [Claude]
- [x] radeau-proto network layer: IPv6 extension-header walk (hop-by-hop, routing, fragment, destination options; AH/ESP terminate), ICMPv6 (NDP RS/RA/NS/NA + options, MLD, echo, errors), ICMPv4 type/code names, IGMP v1-v3, SCTP common header + chunk walk — bounded codecs with byte-exact vectors and random-prefix no-panic tests [delegated: Codex A]
- [x] radeau-proto UDP applications: DHCPv4 (options) + DHCPv6, DNS/mDNS/LLMNR (compression-safe name decoding, questions + answers), NTP, SSDP (start line + headers), PTP over UDP (reuse the gPTP header codec), TFTP, SNMP v1/v2c (bounded BER walk) [delegated: Codex B]
- [x] radeau-proto L2 + TCP applications: LLDP TLV walk, AVTP common header + subtypes, MACsec SecTAG, EAPOL (+ EAPOL-Key), HTTP request/status line + headers, TLS record/handshake (ClientHello SNI + ALPN, ServerHello suite), SSH banner [delegated: Codex C]
- [x] Classification + dissection integration: IPv6 transport dispatch identical to IPv4 (SOME/IP, DoIP and every app class over IPv6), port/EtherType/signature triggers per §7 with the parse-failure-keeps-transport rule, identity columns per class, one dissection layer per class with the listed fields, tests per class incl. a mixed fixture [delegated: Codex D]
- [x] UI: Name/Type tables and fixed-mode keys for classes 12..28 per §7 (DNS qtype names, DHCP kinds, ICMPv6 type names, HTTP method/status, TLS content/handshake, NTP mode/stratum, AVTP subtypes…), Protocol filter option labels, Name filter keys, tests [delegated: Grok]
- [x] ecu-netsim standard-traffic realism on the same deterministic schedules: IPv6 NDP (RS/RA/NS/NA) instead of the bare RS, mDNS announcement, DHCP discover/offer at start, NTP request/response, LLDP from the switch every 30 s, an AVTP AAF stream from the camera ECU (8 kHz-ish cadence), a PTP-over-UDP Announce from a second grandmaster candidate, one HTTP GET + response and one TLS ClientHello to the fusion ECU — fixture regenerated [delegated: Codex E]
- [x] E2E: the sim phase's cumulative protocol set gains ICMPv6, DHCP, DNS, NTP, LLDP, AVTP, PTP, HTTP, TLS; per-class dissection spot checks (RA options list, DNS question name, TLS SNI, LLDP system name); no-malformed sweep across all classes [delegated: Grok]
- [x] Integration wave found by the E2E: PTP over UDP parsed regardless of the transportSpecific nibble, devgen frames carry real SOME/IP / SD / gPTP headers, pcap counting/fixture tests feed the bounded reader in chunks, netsim standard traffic on periodic schedules (AVTP 100 Hz); dissection responsiveness — frame_detail async with an O(1) ring lookup, plain row action buttons, React dev perf tracks disabled in the Vite build (they alone took half the UI thread), page-side frame_detail timings + RADEAU_E2E_PROFILE sampler in the E2E [Claude]

> Released 2026-08-30: repository published at https://github.com/CynaCons/RadEAU and v0.1.12 tagged. The tag-driven release workflow (`.github/workflows/release.yml`) built and attached `RadEAU-0.1.12-win64.zip` (portable, release-E2E-verified locally) and the Linux `RadEAU_0.1.12_amd64.AppImage` + `RadEAU-0.1.12-linux-x64.tar.gz` (first Linux compile; CI workspace tests green on ubuntu). Release body extracted from CHANGELOG.md by `scripts/release-notes.mjs`.

> Replanned 2026-10-12 on user direction: RadEAU goes AI-first before graphing. New ladder: v0.1.13 clean pipeline + stable base → v0.1.14 recording + replay (pcapng, D10) → v0.1.15 agent access (automation core + radeau-mcp) → v0.1.16 trace analysis. Absorbed and removed from their old homes: v0.6.0 recording/replay/event-log tasks (→ v0.1.14) and the v0.7.1 JSON-RPC server + external-bind posture (→ v0.1.15). v0.6.0 keeps the netsim recording fixtures; v0.6.1 keeps the signal-array analysis mode for charts. v0.2 Graphing resumes after v0.1.16; v0.1.10 Vector XL stays blocked on the XL header.

> v0.1.13 closed 2026-10-13. Evidence: perf/budgets.json gate PASS (Trace Fixed script 365 -> 140 ms/s, hidden-view commits 0, long tasks 6 -> 0; React dev build at 5k frames/s); backend pipeline bench 833k -> 1.05M frames/s with byte-identical frames:batch JSON; E2E smoke PASS; strict TS + ESLint + clippy (pedantic on codec crates) + rustfmt + cargo-deny + machete + knip all clean and in CI; independent review recorded in docs/reviews/v0.1.13-code-review.md (30 confirmed and fixed, 7 rejected with reasons; quick-xml advisory fixed); traceability 140 requirements — 78 Verified, 6 Implemented (4 without a test: VU-007, VU-012, VU-023, NS-004, reasons in the matrix), 51 Planned, 5 Superseded — enforced by CI (scripts/trace-matrix.mjs --check); coverage UI 49% -> 82%, Rust 75% -> 81% (capture.rs 27 -> 68, channel.rs 35 -> 82, recording.rs 40 -> 83).

> Released 2026-10-13: v0.1.16 tagged (covers v0.1.13-v0.1.16: render discipline, pcapng recording, replay, JSONL export, automation server + radeau-mcp bridge, trace analysis). The release workflow attached `RadEAU-0.1.16-win64.zip` (radeau.exe, radeau-mcp.exe, ecu-netsim.exe), `RadEAU_0.1.16_amd64.AppImage` and `RadEAU-0.1.16-linux-x64.tar.gz`. CI moved to clippy 1.99 before the tag; new lints (chunks_exact_to_as_chunks, assert_is_empty, manual_checked_ops, Linux-only dead code / unused imports) fixed in 8153428, 76a71b5, 3c64028.

> Planned 2026-12-04 from the user's feedback of the day: v0.1.18 adaptive NCD import + catalog over MCP → v0.1.19 trace detail, frame-rate readout, exit logging → v0.1.20 rest-bus from the catalog (the Simulation panel of the original spec) → v0.1.21 radeau-relay remote target → v0.1.22 network topology → v0.1.23 integration and release. v0.1.19, v0.1.21 and v0.1.22 do not depend on the others and run in parallel; v0.1.20 needs v0.1.18. The open v0.1.17 task 'E2E (Windows)' stays open and out of this release on user decision. In-flight PRs #3 (CI), #4 (trace full width) and #5 (Signals view) land before v0.1.23.

> Planned 2026-12-05 from Constantin's list of 15 requests (one task per request, numbers kept, each with its Done-when). Checked against main at 2cdc490: none of the 15 is on main or in an open PR (main has markers below 2 samples/px only, a single shared hover cursor, a caplen-truncated flag without the wire length, and no remote capture). Iterations: v0.1.24 import + capture fidelity (1, 2) → v0.1.25 Signals lists (3, 6, 7, 10, 14) → v0.1.26 plot interaction (8, 9) → v0.1.27 trace columns + frame-rate limit (4, 5) → v0.1.28 settings, presets, Linux dock icon (11, 12, 13) → v0.1.29 remote capture with reduced forwarding (15, needs 2) → v0.1.30 integration and one release. v0.1.24–v0.1.28 run in parallel; each reserves its requirement IDs in its goal to avoid merge collisions.

> Planned 2026-12-10 from Constantin's message of the day (the logo request runs in its own thread). Checked against main at 4a79130: the app-bar autosave toggle is a local switch that saves nothing; Protocols pages refresh only on **Analyze buffered trace**; the DoIP history lists only RadEAU's own tester requests; the pcap reader refuses every link type but Ethernet and the Trace keeps the last 65,536 frames of a replay. Iterations: v0.1.42 autosave → v0.1.43 Protocols auto refresh → v0.1.44 DoIP console from the trace → v0.1.45 Wireshark captures, Trace file mode, offline signals → v0.1.46 recorder and replayer check → v0.1.47 integration and one release. v0.1.42–v0.1.45 run in parallel; v0.1.46 runs after them.

## Backlog
- ~~CAN / CAN FD backend + DBC~~ planned as v0.1.90–v0.1.103, LIN as v0.1.104–v0.1.106 (docs/DESIGN_CAN_LIN.md)
- [ ] Npcap/libpcap live-capture backend + capture-privilege diagnostics in Settings
- [ ] ARXML / FIBEX service-catalog import targeting the same in-memory model
- [ ] SOME/IP-TP segmentation, SOME/IP over TCP, multicast eventgroups
- [ ] gPTP BMCA (dynamic grandmaster election)
- [ ] XCP-on-UDP calibration browser (Protocols view) over an A2L-derived variable tree
- [ ] Renderer memory watchdog (2,048 MB soft reset) + manual trim tools
- [ ] Hybrid envelope rendering beyond the visible window (decision D2 — only if raw-only caps prove limiting)
- [ ] Reduced-UI mode for constrained hosts
- [ ] Module inventory generated from the source tree
- [ ] Privileged bring-up helper pattern (Unix socket, per-launch token) for future backends needing host configuration
- Recorder, Simulation, Automation, Settings visual pass to parity with the established design (deferred from v0.1.2: bench-proto pivot 2026-08-28 — visual parity resumes after the v0.1.5–v0.1.9 bench ladder)
- Per-view screenshot baseline (browser mode) committed as the visual-identity reference (deferred from v0.1.2: bench-proto pivot 2026-08-28 — visual parity resumes after the v0.1.5–v0.1.9 bench ladder)
- Classic-platform System Description ingest (SERVICE-INSTANCE-COLLECTION-SET, SOCKET-ADDRESS/APPLICATION-ENDPOINT topology, PDU-TRIGGERING → same Catalog model) — promote onto the critical path if the target bench's extract turns out classic rather than adaptive
- ARXML nested records / fixed arrays / strings: recursive layout computation with dotted names and array expansion; dynamic-length constructs diagnosed 'deferred', not dropped
- ARXML bitfields (MSB0 bit slices) + per-service byte-order overrides per SRS_protocols §5; method in/out argument decode over the same layout machinery
- DoIP TCP phase 2: reassembly moves to v0.1.44 (DG-049); left here: fuller UDS decode (DIDs, transfer sequences)
- Wireshark-grade expression display filter (parsed predicate over raw numeric row fields, spec amendment to §5.2) + capture-side filter pushdown + filter persistence decision
- Incremental Fixed-mode collapse keymap (update per flushed row instead of O(200k) ring rebuild per publish) + per-batch emit-size caps — line-rate UI hardening before any 1000BASE-T1 bench
- Hardware timestamping via pcap tstamp types (e.g. Intel i210) for judging gPTP sync quality rather than just viewing it
- Evaluate the autosar-data crate as a schema-aware importer backend (verify license compatibility first)
- Windows NIC-driver VLAN stripping: document + detect (Intel/Realtek 'Priority & VLAN' / MonitorModeEnabled) so tagged frames reach Npcap on the pcap path — promote into v0.1.6 docs if users report it
- Bootstrap captures: public or synthetic pcapng samples of VLAN-tagged and tunnelled traffic, and of tool-exported ARXML — settles VLAN, port, classic-vs-adaptive questions from the audit
- ~~ARXML import via window drag-drop~~ built in v0.1.80 (DM-004)
- Release-bundle E2E smoke phase (launch the built release exe against frontendDist, assert shell + a pcap replay) — release build compiles since v0.1.6, the phase itself is pending
- Headless mode (`radeau --headless`): agents capture, record and replay through radeau-mcp with no window — for CI and overnight runs (deferred 2026-10-12: v0.1.15 ships the GUI-hosted bridge first)
