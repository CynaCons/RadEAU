# SRS — Automation and Agent Access

RadEAU is driven by agents as fully as by the operator: an agent can see
every frame and control capture, recording and replay (PLAN v0.1.15,
PRD §8.1 — "anything the operator can do, a script can do; a UI-only
capability is a defect"). Two layers:

- the **automation server** in the core: newline-delimited JSON-RPC 2.0 over
  TCP on loopback, every method a call into the same core functions the UI's
  Tauri commands use;
- **`radeau-mcp`**, a stdio Model Context Protocol server shipped next to the
  app, exposing each method as an MCP tool and forwarding it to the running
  app's automation server.

Owns the `AU-` prefix ([REQUIREMENT_IDS.md](REQUIREMENT_IDS.md)). Capture,
recording, replay and export semantics are [SRS_capture.md](SRS_capture.md);
dissection is [SRS_protocols.md](SRS_protocols.md).

## 1. Requirements

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| AU-001 | The core listens on `127.0.0.1:5555` (Settings › Automation: port, enable) for newline-delimited JSON-RPC 2.0 — one request per line, one response per line, notifications ignored; at most 4 concurrent clients, requests above 1 MiB rejected, a client that sends invalid JSON gets a parse error and keeps its connection, except for an HTTP request line (`POST / HTTP/1.1`, what a web page makes the browser send), which is answered `-32600` and closes the connection before any body line is read | Must | Verified | Unit + E2E: a TCP client calls `capture_status`; a 5th client is refused with a JSON-RPC error; a 2 MiB line is rejected |
| AU-002 | Binding beyond loopback requires a token of at least 32 characters **and** a non-empty client address allowlist; a configuration enabling a non-loopback bind without both is refused at startup with a logged error (the server stays on loopback). With a token configured, a client must send `authenticate {token}` before any other method; three failures close the connection | Must | Verified | Unit: external bind without token/allowlist → refused; wrong token ×3 → disconnected |
| AU-003 | Verb parity: every automation method calls the same core function as the corresponding UI command; state changes made by an agent (session start/stop, source, recording, replay transport) reach the UI through the same events, and the UI mirrors them (run control, source, record switch, replay bar) within 200 ms | Must | Verified | E2E: `capture_start` over automation flips the app-bar run control to Stop; `capture_stop` flips it back. v0.1.66 review: a capture started over automation before the WebView loaded left the run control on Start (`capture:state` is not replayed); the window now asks `capture_status` once at load and mirrors a running capture (source and counters) unless an event or a local start came first, web unit `sessionStore.test.ts` (AU-003 load-time capture state) |
| AU-004 | The method catalog of §2 is complete: capture, recording, replay, export, trace query, frame detail, trace statistics; unknown methods return `-32601`, invalid params `-32602` naming the offending field, domain failures `-32000` with the core's message verbatim | Must | Verified | Unit: one test per method's happy path and per error class |
| AU-005 | `trace_query` answers from the core frame ring (independent of the UI): filters `protocols`, `nameContains`, `key`, `dir`, `fromNs`/`toNs` (session-relative), `afterIdx`; returns at most `limit` rows (default 100, max 500) as compact rows `{idx, tNs, dir, len, protocol, name, type, key, src, dst}`, plus `total` (matching rows in the ring), `nextIdx` for paging and `ring {firstIdx, lastIdx, frames}` | Must | Verified | Unit: filters combine with AND; paging with `nextIdx` visits every matching row exactly once; a query over a full 65,536-frame ring answers in < 50 ms (release) |
| AU-006 | `trace_frame {idx}` returns the full dissection (layers, fields, hex, decoded signals) identical to the UI's `frame_detail`; an evicted frame returns the domain error "frame no longer buffered" | Must | Verified | Unit: equals `frame_detail` for the same idx |
| AU-007 | `trace_stats` returns the session (`running`, source, epoch, timestamp source), the live counters of `capture:stats`, and per-protocol counts and time span of the frames currently in the ring | Must | Verified | Unit: per-protocol counts sum to the ring size |
| AU-008 | `radeau-mcp` speaks MCP over stdio (protocol `2025-06-18`: `initialize`, `tools/list`, `tools/call`, `ping`), lists one tool per §2 method with a JSON Schema for its input, forwards each call to the automation server and returns the result as JSON text content; when the app is not running a call returns a tool error "RadEAU is not running — start the app (automation enabled, port N)"; it reconnects per call, so starting the app later just works | Must | Verified | Integration test: a scripted MCP client lists the tools and calls `capture_status` through a running core; with no core the call returns the not-running error |
| AU-009 | Agent visibility: while at least one automation client is connected the app bar shows an `Agent` chip (tooltip: client count and last method) in a slot reserved for it, so nothing else in the bar moves (VU-044); every automation call is written to the core log (area `automation`, method, client, ok/error, ms) | Must | Verified | E2E: the chip appears while a client is connected and disappears after it closes; the log has one line per call |
| AU-010 | `radeau-mcp` ships in the portable Windows zip and the Linux tarball next to `radeau`; the README documents the Claude Code / Codex MCP configuration | Must | Verified | The release-bundle E2E finds `radeau-mcp.exe` in the zip and it answers `initialize` |
| AU-011 | `ui_stats` returns the renderer's own report (VU-029): `active`, `fps`, `longFrames`, `medianMs`, `maxMs`, `batchesPerSec`, `batchAgeMs` (ms since the last frame batch reached the UI), `displayHz` and `maxFps` (LM-005: raw animation-frame rate and the frame-rate cap, 0 = unlimited), `graph` (GR-006, v0.1.50: mounted charts per engine `webgl2` / `canvas2d`, `contextLosses`, `contextRecoveries`, `fallbacks`), `jsHeapBytes` (PF-006, v0.1.64: used JS heap where the WebView exposes `performance.memory` — WebView2; absent on WebKitGTK) and `reportAgeMs` (age of the report itself — a large value means the UI stopped reporting); the WebView reports twice a second while a session runs | Must | Verified | Unit: the last report and its age serialize with these names; cloud run: `ui_stats` during a simulator capture returns non-zero fps and batches/s; v0.1.62 running app: during a simulator capture `ui_stats` returned every named field with fps 60.7, batchesPerSec 50, batchAgeMs 3, reportAgeMs 16, graph {webgl2: 2} |
| AU-012 | The network description is reachable without the UI: `catalog_import` (`{path}`, inline `{text}`, or `{paths}` for several files, SP-038), `catalog_status` (counts, diagnostics, per-service events with E2E and payload length) and `catalog_signals` (layout filtered by service, event and name, capped by `limit`) over JSON-RPC and MCP | Must | Verified | Unit: an inline adaptive import, its status and filtered signal queries; the running app answers the same through radeau-mcp |
| AU-015 | A remote capture is reachable without the UI: `capture_start` takes `{kind:"remote", address, interface, filter?, rules?}` (MCP schema with the rule syntax), `capture_list_sources` lists `remote`, and `capture_status.stats.remote` returns the relay's counters (captured, forwarded, dropped by rule, cut, link/kernel/interface losses, per-rule counts) | Must | Verified | Unit: the source spec deserializes and an empty address, empty interface or bad rule is refused before connecting; the MCP schema lists the remote kind |
| AU-013 | A failed `catalog_import` returns `-32000` naming the first error diagnostics and keeps the active catalog; `catalog_status.lastError` records it | Must | Verified | Unit: a zero-service and a missing file leave the previous catalog active |
| AU-014 | Remembered settings and rest-bus presets are reachable without the UI: `settings_get` (stored capture source, rest-bus target and last config, last network description, restore notes), `restbus_presets`, `restbus_preset_save {name, overwrite?}` and `restbus_preset_load {name}` over JSON-RPC and MCP, through the same functions as the UI; automation loads, edits and catalog imports are remembered like the UI's | Must | Verified | Unit: the MCP method table matches this document; the preset save / list / load round trip in `settings.rs`. Running app (Linux, Xvfb): `settings_get` returned the stored source, target and last config, `restbus_preset_save` and `restbus_presets` listed the saved presets |

## 2. Method catalog (AU-004)

JSON-RPC method names equal the MCP tool names. Times are session-relative
ns unless named `*EpochMs`. Results are JSON objects.

| Method | Params | Result | Core function (same as the UI's) |
|---|---|---|---|
| `capture_list_sources` | — | `{kinds: [...], interfaces: [{id, name, description, addresses}], canInterfaces: [{driver, id, up, virtualBus, fd, bitrate, dataBitrate, listenOnly}]}` | `capture_list_interfaces` + `capture_list_can_interfaces` + available kinds (`can` on Linux, CN-043) |
| `capture_start` | `{source: SourceSpec}` (as `capture_start`: `{kind:"sim", addr}`, `{kind:"pcap", path, pace}`, `{kind:"pcapStream", addr}`, `{kind:"live", interfaceId, filter?}`, `{kind:"remote", address, interface, filter?, rules?}` (AU-015, CP-030), `{kind:"virtual"}` (the rest-bus virtual bus), `{kind:"devgen", profile}` in dev builds) | `{started: true}` | `capture::start_session` |
| `capture_stop` | — | `{stopped: true}` | `capture::stop_session` |
| `capture_status` | — | `{running, source, sessionInfo, stats}` | session state + last `capture:stats` |
| `recording_start` | `{path?}` (AU-024) | recording state (`nextPath` while a path waits for the session) | `RecordingState::set_next_path` + `recording_arm(true)` |
| `recording_stop` | — | recording state | `recording_arm(false)` |
| `recording_status` | — | recording state (`recording:state` shape) | `recording_state` |
| `recording_list` | — | `[{path, bytes, frames, startedMs}]` | `recording_list` |
| `export_jsonl` | `{path, from: {kind:"ring"} \| {kind:"file", path}}` | `{frames, bytes, path}` | `export::export_jsonl` |
| `replay_open` | `{path, set?}` | `ReplayInfo` (with `set: {parts, gaps}` for a rotated recording, CP-043) | `replay::replay_open` (also selects the file as the session source, 1×; a part of a rotated recording opens its whole set unless `set` is false) |
| `replay_play` / `replay_pause` / `replay_step` | — | `ReplayPosition` | `replay::*` (play starts the replay session when none runs) |
| `replay_seek` | `{tNs}` | `ReplayPosition` | `replay::replay_seek` |
| `replay_set_speed` | `{speed: number \| null}` | `ReplayPosition` | `replay::replay_set_speed` (also between `replay_open` and the first play: the replay starts at that speed, CP-033) |
| `replay_status` | — | `{info, position}` | replay state |
| `replay_close` | — | `{path, stopped}` | `replay::replay_close` (CP-044: stops a replay of the file, keeps any other capture running, Signals and DoIP console back to the ring; the UI restores the source used before the file) |
| `trace_query` | AU-005, `filter` (TR-028) | AU-005 | core frame ring (`rows::QueryFilters`, `filter_expr::parse`) |
| `trace_frame` | `{idx}` | `FrameDetail` | `dissect::frame_detail` |
| `trace_stats` | — | AU-007 | ring + session + stats |
| `message_stats` | `{protocols?, nameContains?, key?, dir?, minCount?, limit?}` (AU-022; limit 1..5000, default 500) | `{messages: [{key, name, type, protocol, src, dst, dir, count, bytes, firstUtc, lastUtc, firstTNs, lastTNs, intervalMinNs, intervalMeanNs, intervalMaxNs}], total, tracked, untrackedFrames, sinceUtc}` | `CaptureState::message_stats` |
| `trace_clear` | — (AU-023) | `{clearedFrames, running}` | `CaptureState::clear_trace` |
| `trace_analyze` | `{from?, sections?}` (SRS_analysis AN-007) | analysis report | `analysis::analyze` |
| `service_summary` | `{from?, service?}` | SOME/IP section | `analysis::analyze` |
| `timing_report` | `{from?, service, method}` | one service/method's periods, latency, gaps | `analysis::analyze` |
| `catalog_import` | `{path} \| {text} \| {paths}` (AU-012, SP-038) | `{source, services, signals, diagnostics}` | `CatalogState::import_blocking` (same install path as the UI's `catalog_import`) |
| `catalog_status` | — | `{loaded, source, sourceKind, serviceCount, signalCount, errors, warnings, lastError, diagnostics, services: [{serviceId, name, instanceId, majorVersion, minorVersion, methods, events: [{eventId, name, kind, byteOrder, payloadLength, layoutComplete, signalCount, e2e?}]}]}` | `CatalogState::status` |
| `catalog_signals` | `{serviceId?, eventId?, name?, limit?}` (limit 1..20000, default 500) | `{loaded, source, signalCount, truncated, events: [{serviceId, service, eventId, event, byteOrder, payloadLength, layoutComplete, e2e?, signals}]}` | `CatalogState::signals` |
| `signal_samples` | `{keys: [{service, event, signal}], after?, generation?}` | `{t, values, next, generation, reset, more, unknown, file?}` | `signals::samples` (AU-020: a recording opened or replaying is read whole from its file, GR-017) |
| `signal_subscribe` | `{signals: [SignalRef], minIntervalMs?}` (AU-030; paths or ids as `plot_set`, 1..64; interval default 100, floor 10, cap 60000) | `{sub, intervalMs, signals: [{signal, service, event, unit}]}`; then `signal_update` notifications `{sub, values: [{signal, t, value, unit}], dropped}` on the same connection | `signals::subscribe_resolve` + a per-connection pusher over `signals::scan` (the ring decoder of `signal_samples`); at most 16 per connection |
| `signal_unsubscribe` | `{sub}` (AU-030) | `{sub, unsubscribed: true}` | the connection's subscription list |
| `signal_poll` | `{sub, waitMs?}` (AU-031; waitMs ≤ 25000) | `{sub, values, dropped, updates, waitedMs}` | radeau-mcp only (`subs.rs`): MCP has no push; JSON-RPC clients get the notifications and receive `-32601` here |
| `plot_get` | — (AU-026) | `{panes: [{pane, signals: [{path, service, event, signal, unit, color, visible}]}], split, signalCount, reportAgeMs}` | `PlotState::view` (the Signals view's last report) |
| `plot_set` | `{panes: [[SignalRef]]}` (one or two lists; AU-026) | as `plot_get` plus `applied` (AU-027) | `plot::layout_for_set` + `plot:apply` → `plotStore.replace` |
| `plot_add` | `{signals: [SignalRef], pane?: 1 \| 2}` (AU-026) | as `plot_set` | `plot::layout_for_add` (same rules as a drop on a pane, `plotStore.assign`) |
| `plot_remove` | `{signals?: [SignalRef], all?: true}` (AU-026) | as `plot_set` plus `notPlotted` | `plot::layout_for_remove` |
| `plot_export_csv` | `{pane?: 1 \| 2, path}` (SRS_graphing MG-004; absolute path; clients on this machine only) | `{pane, path, rows, columns, bytes}` | `plot:export` → the Signals view builds the Export button's CSV (`src/graph/plotExport.ts`) → `plot_export_write` (`plot::write_csv`); waits up to 10 s |
| `diag_db_import` | `{path}` (SRS_diagnostics DG-046) | `{source, kind, version, ecus, services, errors, warnings, diagnostics}` | `DiagDbState::import_blocking` (same install path as the UI's `diag_db_import`) |
| `diag_db_status` | — (DG-046) | `{loaded, source, kind, version, ecuCount, serviceCount, errors, warnings, lastError, diagnostics, ecus: [{id, name, variant, layer, logicalAddress, functionalAddress, gatewayAddress, testerAddress, timings, sessions, securityLevels, serviceCount, didCount, routineCount}]}` | `DiagDbState::status` |
| `diag_services` | `{ecu?, query?, sid?, limit?}` (DG-047; limit 1..2000, default 50) | `{total, truncated, services: [{ecu, name, longName, sid, subfunction, did, rid, requestTemplate, addressing, sessions, security, matchedDids?}]}` | `DiagDbState::services` |
| `diag_service` | `{ecu?, name}` (DG-047) | `{ecu, service, dids}` | `DiagDbState::service` |
| `topology_snapshot` | — | `TopologySnapshot` (SRS_ecu_netsim NV-008) | `CaptureState::topology_snapshot` |
| `sd_state` | `{path?}` (SRS_ecu_netsim NV-002; a whole capture file instead of the session) | `SdSnapshot`: `{source, path, live, nowS, messages, reboots, services, subscriptions, transitions, droppedTransitions, droppedKeys}` | `CaptureState::sd_state` |
| `can_state` | `{path?}` (SRS_can CN-032, CN-033; a whole capture file instead of the session) | `CanSnapshot`: `{source, path, live, channels: [{channel, name, state, bitrate, dataBitrate, ratesAssumed, loadPercent, averageLoadPercent, peakLoadPercent, frames, errors, droppedIds, ids: [{id, idHex, extended, fd, length, name, sender, count, expectedCycleMs, cycleMs, jitterMs, gaps, ageMs}], nodes: [{name, seen, messages}]}]}` | `CaptureState::can_state` |
| `ptp_state` | `{path?}` (SRS_ecu_netsim NV-003; a whole capture file instead of the session) | `PtpSnapshot`: `{source, path, live, nowS, domain, grandmaster, clocks: [{identity, mac, name, role, ports, state, offsetNs, ratePpm, pathDelayNs, lastS, measurements, upstream, series: {tS, offsetNs, ratePpm}}], links, messages, droppedKeys}` | `CaptureState::ptp_state` |
| `sim_status` | — (AU-036) | `{control, scenario: {scenario, seed, timeMs, faultsApplied, faultsScheduled, counters, …}, nodes, services}` (SRS_ecu_netsim NS-005 listings) | `simctl::status` → the captured simulator's control channel |
| `sim_fault` | `{verb, service? \| node? \| port?, count?, ms?, durationMs?, us?, ppm?}` (AU-037; verbs and ranges of SRS_ecu_netsim §7) | `{applied: {verb, atMs, …}, trace: {afterIdx, tNs, utc} \| null}` | `simctl::fault` |
| `sd_client_get` | — (SRS_sd_client SC-008) | `{config: {localIp, sdPort, group, subscriptions: [{name, serviceId, instanceId, eventgroupId, majorVersion, ttl, eventPort, enabled}]}, options: {startWithSession, defaultPreset}, status}` | `settings.sdClient`, `SdClientState::status` |
| `sd_client_set` | `{config}` (SC-001, SC-002; refused while the client runs) | as `sd_client_get` | `sd_client::parse_config`, `SettingsState::update` |
| `sd_client_start` | — (SC-003) | `SdClientStatus` | `SdClientState::start` |
| `sd_client_stop` | — (SC-006) | `SdClientStatus`, final | `SdClientState::stop` |
| `sd_client_status` | — (SC-005, SC-007) | `SdClientStatus`: `{running, localIp, sdPort, group, startedAtMs, stoppedAtMs, error, counters: {findsSent, subscribesSent, stopSubscribesSent, sdReceived, offersReceived, malformed, otherEvents, sendErrors}, rows: [{index, name, serviceId, instanceId, eventgroupId, majorVersion, ttl, eventPort, enabled, state, reason, server, acks, nacks, ttlLeftS, ackedAgoS, events, eventBytes, lastEventAgoS}], log: [{atMs, row, from, to, reason}], droppedLog, startedBySession, sessionNote}` | `SdClientState::status` |
| `sd_client_presets` | — (SC-011) | `{presets: [{name, path, subscriptions, modifiedMs, error}], default}` | `sd_client::presets::list` |
| `sd_client_preset_save` | `{name, overwrite?}` (SC-011) | the set's info | `sd_client::presets::save` |
| `sd_client_preset_load` | `{name}` (SC-011; refused while the client runs) | as `sd_client_get` | `sd_client::presets::load` |
| `sd_client_preset_delete` | `{name}` (SC-011) | `{deleted: true}` | `sd_client::presets::delete` |
| `sd_client_preset_import` | `{path, name?, overwrite?}` (SC-012; loopback clients only) | the set's info | `sd_client::presets::import` |
| `sd_client_preset_export` | `{name?, path}` (SC-012; loopback clients only) | `{path, subscriptions, bytes}` | `sd_client::presets::export` |
| `sd_client_options` | `{startWithSession?, defaultPreset?}` (SC-013, SC-014) | `{startWithSession, defaultPreset}` | `sd_client::presets::set_options` |
| `restbus_load` | `{path} \| {text} \| {example: true}` (SRS_restbus RB-016) | `RestbusStatus` | `restbus::load_from` |
| `restbus_start` | `{target: {kind:"virtual"} \| {kind:"interface", interfaceId} \| {kind:"remote", address}}` | `RestbusStatus` | `restbus::start_with_capture` |
| `restbus_stop` / `restbus_status` | — | `RestbusStatus` | `RestbusState::stop` / `status` |
| `restbus_update` | `{name, enabled?, cycleMs?, payload?, pdu?}` | `RestbusStatus` | `RestbusState::update` |
| `restbus_send` | `{name}` | `RestbusStatus` | `RestbusState::send_once` |
| `restbus_catalog_add` | `{service, event, name?, node?, cycleMs?, dst?, srcPort?, enabled?, sender?: {mac, ip, name?}}` (SRS_restbus RB-022, RB-026) | `{message, notes, status}` | `RestbusState::catalog_add` |
| `restbus_signals` | `{name?}` (RB-020) | `MessageSignals[]` | `RestbusState::signals` |
| `restbus_set_signal` | `{name, signal, value: number \| label, pdu?}` (RB-020) | `MessageSignals[]` | `RestbusState::set_signal` |
| `restbus_export` | `{path?}` (RB-022, RB-028) | `{text}`, or `{path, bytes}` when `path` is given (clients on this machine only) | `RestbusState::export`, `settings::export_to` |
| `settings_get` | — (AU-014, SRS_visual_ui VU-031, VU-041) | `{autosave, capture, restbus: {target, last: {kind, source}}, catalogPath, diagDbPath, recording, doip, plot, ui, dir, savedAtMs, restoreNotes}` | `SettingsState::view` |
| `restbus_presets` | — (AU-014, RB-024) | `[{name, path, title, messages, nodes, modifiedMs, error}]` | `SettingsState::presets` |
| `restbus_preset_save` | `{name, overwrite?}` (AU-014, RB-024) | the preset's entry | `SettingsState::save_preset` |
| `restbus_preset_load` | `{name}` (AU-014, RB-024) | `RestbusStatus` | `SettingsState::load_preset` |
| `restbus_preset_import` | `{path, name?, overwrite?}` (RB-027) | the preset's entry | `SettingsState::import_preset` |
| `doip_discover` | `{address?, localIp?, timeoutMs?}` (SRS_diagnostics DG-006) | `{target, announcements: [{vin, logicalAddress, eid, gid, furtherAction, syncStatus, source, afterMs}]}` | `radeau_doip::discover` |
| `doip_connect` | `{conn?, entity, localIp?, protocolVersion?, testerAddress?, targets, functionalAddress?, activationType?, oemData?, timings?, maxMessageBytes?, reconnect?, silent?}`; `{conn}` alone uses the saved config (DG-001..008) | connection status (as `doip_status {conn}`) | `DoipState::connect` |
| `doip_disconnect` | `{conn?}` | connection status | `Tester::disconnect` |
| `doip_status` | `{conn?}` | `{connections, saved, allowRemoteClients}` or one connection: `{conn, config, state, since, entityAddress, routingCode, routingCodeName, lastError, lastRxAgeMs, writes, queued, outstanding, connectAttempts, silent, reconnect, testerPresent, recovering, lastRecovery, localAddr, peerAddr, captureClock}` | `DoipState::status` |
| `doip_events` | `{conn?, afterSeq?, kinds?, limit?}` | `{conn, events, nextSeq, firstSeq}` | the tester log |
| `uds_request` | `{conn?, hex \| hexFile, target?, addressing?, p2Ms?, p2StarMs?, giveUpMs?, wait?, waitMs?}` (DG-010..019) | request result (SRS_diagnostics §4) | `Tester::submit` |
| `uds_result` | `{id, waitMs?}` (DG-016) | request result | per-connection results |
| `uds_cancel` | `{id}` (DG-018) | request result | `Tester::cancel` |
| `doip_tester_present` | `{conn?, enabled, periodMs?, addressing?, target?, suppressResponse?}` (DG-020, DG-021, DG-024) | `{conn, testerPresent}` (null when off) | `Tester::set_tester_present` |
| `doip_silent` | `{conn?, silent}` (DG-022) | connection status | `Tester::set_silent` |
| `doip_recovery_arm` | `{conn?, target?, probe?}` (DG-030) | `{conn, target, recovering}` | `Tester::recovery_arm` |
| `doip_trace_history` | `{from?: {kind:"ring"} \| {kind:"file", path}, ecu?, tester?, sid?, outcome?, text?, events?, afterSeq?, changedSince?, limit?, wait?, brief?}` (SRS_diagnostics DG-049..054) | `{rows, matched, more, nextSeq, rev, total, counters, source, generation, progress?}`; rows carry the decoded `detail`, messages `decoded` (DG-055, DG-057), a download / upload its `transfer` (DG-056); read-only, not behind DG-007 | `DoipConsoleState::history` |
| `app_shutdown` | — (AU-025) | `{shuttingDown: true}` | `Engine::stop_all` + the host's shutdown hook |
| `ui_stats` | — | AU-011 (radeau-headless: `-32004` not supported, SRS_headless HL-005) | WebView frame-rate report |
| `script_run` | `{path, args?}` (AU-032; absolute path, ≤ 32 args; clients on this machine only) | `ScriptSummary`: `{id, path, name, args, interpreter, pid, running, stopping, stopped, exitCode, signal, error, startedMs, elapsedMs, lines, droppedStdout, droppedStderr}` | `ScriptState::run` (`python3 -u`, or `RADEAU_PYTHON`; no shell; `RADEAU_PORT`, `RADEAU_HOST`) |
| `script_status` | `{id?, afterLine?}` (AU-032; clients on this machine only) | without id `{scripts, running, max}`; with id `{script, lines: [{n, stream, tMs, text}], firstLine, nextLine, more}` (≤ 1000 lines per call) | `ScriptState::status` |
| `script_stop` | `{id}` (AU-032; clients on this machine only) | `ScriptSummary` once reaped (`stopped: true`) | `ScriptState::stop` (SIGTERM to the process group, SIGKILL after 2 s) |
| `nodes_list` | — (AU-035) | `{nodes: [{serial, id, name, peer, state, reason, connectedMs, stateMs, injected, injectErrors, delivered, dropped}], attached, active, max, queueFrames, port, injectChannel}`; attached nodes first, then the last 16 closed or rejected | `NodeHub::list` (`nodeplane.rs`) |

## 3. Response filter for every method (AU-016..019)

Requested 2026-12-06: agents must be able to handle very large answers
(raw frames, ring queries, catalogs, diagnostic databases) and take only
what they need into their context. Every method, over JSON-RPC and MCP,
takes one optional extra parameter `view`; without it nothing changes.
Reviewed with the DoIP design (SRS_diagnostics §12): one query language
instead of three, dumps confined to one folder.

```json
"view": {
  "jq": "[.rows[] | select(.protocol == \"DoIP\") | {idx, tNs, name}]",
  "maxBytes": 20000,
  "dump": true
}
```

- `jq`: a jq program run by the `jaq` crates (pure Rust, maintained) on the
  method's result. One output is returned as is; zero or several are
  returned as an array, and `view.outputs` gives the count. `grep`-style
  matching is `select(.name | test("…"; "i"))`. Not available (jaq or
  refused here): `env`/`$ENV` (would read the automation token), `input`,
  `inputs`, `halt`, `@csv`/`@tsv`, `tostream`, `IN`/`INDEX`, `getpath/2`;
  regexes have no look-around or back-references. Programs are at most
  16 KiB.
- `maxBytes` (1 B to 64 MiB): the answer is cut to this many bytes of
  compact JSON after the program ran, dropping whole trailing elements of
  the largest arrays first; `view.cut` lists each cut as `{path (JSON
  pointer), kept, of}`. When nothing short of dropping everything fits,
  `result` is `null` with a cut at path `""`.
- `dump: true`: the **unfiltered** result is written to
  `<app data>/automation-dumps/<method>-<epoch ms>-<seq>.json`; the answer
  carries `{dumpPath, dumpBytes}`. No other path can be named (a client on
  a remote bind must not write files where it likes); a non-boolean
  `dump` or any unknown key in `view` is refused. Dumps are capped at
  1 GiB in total, oldest deleted first; the newest is always kept.
- Answer of a call with `view`: `{result: <filtered>, view: {fullBytes,
  returnedBytes, outputs, truncated, cut?, dumpPath?, dumpBytes?}}` — the
  agent sees what it did not see.
- `view` is removed from the params in `server.rs` before dispatch (methods
  deny unknown fields) and applied after the method ran. A method that
  fails answers its own error; the view is not applied.
- **jq runs in a separate process** (as built, v0.1.31; the reviewed design
  said a worker thread). jaq has no step or depth limit: in the probe a
  recursion such as `def f: 1 + f; f` overflowed the native stack and
  aborted the whole process, and a thread running `def f: f; f` cannot be
  stopped. So the app starts a copy of its own executable with
  `--radeau-view-worker` per filtered call. The worker first compiles the
  program and answers before the method runs: an invalid program is
  refused with `-32602` and the method is not called. After the method,
  the result goes to the worker; at 2 s the worker is killed, past 64 MiB
  of output it stops, and the call fails `-32000 view: …` saying the method
  itself already ran (and where its dump is, if one was asked). A crash of
  the worker fails only that call.
- The filter never raises a method's own limits: `trace_query` still
  returns at most 500 rows per call, and its dump holds those rows; agents
  page with `afterIdx`, or use `export_jsonl` for a whole ring or file.
- `radeau-mcp`: every tool's input schema has `view` with one example; the
  four examples (pick fields, filter rows, count by key, regex), the jaq
  differences and the limits are in the MCP `initialize` instructions,
  sent once per session rather than in each of the 41 tools (with the
  short per-tool entry, `tools/list` grows from 24 KB to 42 KB).

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| AU-016 | Every automation method accepts an optional `view {jq?, maxBytes?, dump?}`, stripped before dispatch and applied after the method; without `view` answers are byte-identical | Must | Verified | Unit: `view` is stripped in the server before any method's dispatch and the method gets the same params; answers without it unchanged; the four documented examples; running app: `trace_query`, `catalog_signals`, `trace_frame` filtered |
| AU-017 | `dump` writes the unfiltered result into the dump folder only and returns its path and size; 1 GiB cap, oldest deleted first | Must | Verified | Unit: a 500-row `trace_query` dump equals the unfiltered answer while the agent gets 3 rows; cap deletes oldest, keeps newest; a path value is refused |
| AU-018 | Answers with `view` carry `{fullBytes, returnedBytes, outputs, truncated, cut?, dumpPath?}`; an invalid program is refused before the method runs; jq runs in a worker process with 2 s / 64 MiB limits | Must | Verified | Unit with the real worker: non-terminating programs stopped at the deadline, a stack-overflowing recursion fails only the call, runtime errors and `halt` reported, `maxBytes` cuts whole elements |
| AU-019 | `radeau-mcp` lists `view` with an example in every tool's input schema; the full guide (four examples, jaq differences, limits) is in the `initialize` instructions | Must | Verified | Unit: every tools/list schema has `view`; instructions hold the examples; `view` reaches the app unchanged |
| AU-020 | `signal_samples {keys: [{service, event, signal}], after?, generation?}` returns decoded catalog signal values as columns over one time axis, the same answer the Signals view reads: from a recording opened or replaying, the whole file (GR-017), else the retained frames; paged by `after: next` while `more` | Must | Verified | Unit: GR-017 file scan; running app over JSON-RPC: a 71,010-frame recording opened and not played returns 22,545 VehicleSpeed samples from 0 to 225.44 s |

## 4. Test-runner additions (AU-021..AU-025)

Added with the headless mode ([SRS_headless.md](SRS_headless.md)) so a test
runner can check cases without reading the 65,536-frame ring in slices.
They live in the engine, so the desktop app has them too.

- Absolute times are the capture source's clock in ns since the Unix epoch
  (a live capture: the kernel's timestamp; a replay: the file's), written as
  RFC 3339 UTC strings with ns, because JSON numbers lose ns past 2^53.
- `message_stats` counts every frame of the session from its start or the
  last `trace_clear`. A message is one (protocol, ids, message type, sender,
  receiver, direction); its `key` is the trace row's key, so
  `message_stats {key}` and `trace_query {key}` select the same frames. At
  most 65,536 distinct messages are tracked; frames of further ones are
  counted in `untrackedFrames`. A replay seek starts the statistics again.
- `trace_clear` keeps the session's time axis and frame numbering: rows
  after a clear continue at the next `idx` and `tNs`. The desktop trace view
  empties on the `trace:cleared` event.
- `recording_start {path}` writes exactly that file and never rotates it,
  so one case's evidence is one file. The file must not exist yet.

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| AU-021 | Every `trace_query` row carries `utc`, the frame's absolute time on the source clock (RFC 3339 UTC with ns), equal to the session's first-frame time plus the row's `tNs` | Must | Verified | Unit: two rows at 0 s and 2 s after a known axis zero give the two expected strings; cloud run: simulator rows carry wall-clock UTC |
| AU-022 | `message_stats` returns per-message count, bytes, first/last time (UTC and `tNs`) and min/mean/max interval over every frame of the session, filtered by protocols, name, key, direction and minimum count | Must | Verified | Unit: five frames at 10/12/8/10 ms gaps give min 8, mean 10, max 12 ms; two senders of one event are two messages; filters and `limit`; v0.1.64: a gPTP sender's frames are one message per type whatever their sequence id (1,000 Syncs and Follow_Ups → 2 messages; the soak had found one entry per sequence id, which filled the table to its 65,536 cap in ~33 min of simulator capture and left later messages untracked); cloud run: simulator SOME/IP event at 33 ms cycle (min 32.2, mean 33.0, max 34.0 ms over 92 frames) |
| AU-023 | `trace_clear` empties the frame ring and the message statistics while the capture runs; the time axis and frame numbering continue; the desktop trace view clears on `trace:cleared` | Must | Verified | Unit: after a clear the axis zero is kept, statistics are empty and the next frame's row has the right `utc`; web unit: the trace store clears on the event; running desktop app: the trace view restarted with 8 rows after an agent's `trace_clear` |
| AU-024 | `recording_start {path}` records to exactly `path` (parent folders created), one file without rotation; refused while a recording is open or when the file exists; with no session it waits for the next start (`nextPath`) | Must | Verified | Unit: 1.5 MiB through a 1 MiB rotation size stays one file with 1,500 frames; an existing file and a second path while open are refused; the next recording goes back to the recordings folder |
| AU-025 | `app_shutdown` answers `{shuttingDown: true}`, then stops the rest-bus and the capture, closes the recording and ends the process (radeau-headless exits 0, the desktop app closes); a host that cannot stop answers `-32004` | Must | Verified | Unit: no hook → -32004, with a hook the reply comes and the hook runs; running desktop app and radeau-headless both exited after the call |

## 5. Plotted signals for agents (AU-026..AU-028)

Requested by Constantin on 2026-12-10: "Agents should have the ability to
configure the list of signals active in the graph views". The graph views
are the Signals view's panes (one, or two when split).

- A `SignalRef` is either the string `Service.Event.Signal`, as
  `catalog_signals` lists it (exact match first, then case-insensitive; the
  signal part may hold dots, `Objects[1].PosX`), or `{service, event,
  signal}` as `signal_samples` keys take it, or `{path}`; the object forms
  take `visible: false` to plot a signal with its eye off.
- The view's plot store (`src/graph/plotState.ts`) stays the owner of what
  is drawn. It reports its panes, colours and visibility to the core after
  every change (`plot_report` command, coalesced per burst). An agent's
  change is resolved against the active catalog, stored with a new revision
  and sent as `plot:apply`; the view applies it and its next report carries
  that revision. A view that starts later reads it with `plot_state`.
- Colours stay the view's: a signal keeps its colour while it stays plotted,
  a new one takes the next free palette colour (VU-005), so `color` is null
  in an answer whose change the view has not yet applied.

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| AU-026 | `plot_get` returns the signals plotted in the Signals view per pane with path, ids, unit, colour and visibility; `plot_set` replaces them (one or two panes), `plot_add` adds to pane 1 or 2 (pane 2 splits; a signal in the other pane moves, one in the same pane stays), `plot_remove` removes named signals or `all`; signals are named by path or ids from the active catalog; unknown signals are refused with `-32602` naming each and nothing changes; no catalog gives `-32000`; at most 64 signals in all (the view reads them in one `signal_samples` call) | Must | Verified | Unit: refs by key, path, lower-case path and dotted signal name resolve to the same signal; unknown refs named; set / add / remove layouts, colour kept, split by pane 2, 65 refused; the dispatch table answers each method; MCP table matches this document. Running app (Linux, Xvfb, simulator capture): `plot_set` drew two panes plotting live and answered `applied: true` in 10 ms; a removal and an eye toggle by click showed in `plot_get`; the same through radeau-mcp; radeau-headless answered -32004; v0.1.62 re-run: `plot_set` two panes applied in 11 ms, `plot_add` pane 2 in 17 ms, `plot_remove` in 27 ms, an unknown ref answered -32602 naming it |
| AU-027 | A change answers once the window shows it (`applied: true`, colours filled) or after 1.5 s with `applied: false`; with no view running it answers at once; the view reports every user change, so `plot_get` reflects drags, removals, splits and eye toggles; a view started after an agent's change shows it | Must | Verified | Unit: the wait ends on the view's report of the revision, a running but silent view times out, no view answers at once; web unit: the sync applies an agent layout (split, hidden, colours kept), reports one burst once with the applied revision, ignores an older revision, reads the core's layout at start; v0.1.62 running app: every change answered `applied: true` with colours; an eye toggle by click showed in `plot_get` (reportAgeMs 1077) |
| AU-028 | `radeau-headless` keeps the four `plot_*` methods and answers `-32004` not supported (no Signals view), as `ui_stats` (HL-005) | Must | Verified | Unit: each method on a headless engine answers -32004; v0.1.62: release `radeau-headless` answered -32004 to `plot_get`, `plot_set`, `plot_add`, `plot_remove` and `ui_stats` |
| AU-029 | `trace_query` and `trace_frame` take `from: {kind:"file", path}` (same rows and detail as file mode, TR-025, frame numbers from 1); `replay_open` returns the open summary (CP-041); `settings_get` returns `settings.json` (VU-041); `doip_trace_history` (DG-053) is listed in the method catalog. v0.1.45 built the file source and the open summary; `settings_get` and `doip_trace_history` come with v0.1.42 and v0.1.44 | Must | Verified | Running app over radeau-mcp: the 3 rows of a Wireshark fixture filtered by `view`; `trace_frame` of frame 1 equals the ring detail after replay; v0.1.62 running app: `trace_frame` of file frames 1, 6 and 41 equals the ring detail (bytes, layers, decoded) after replaying the file; through radeau-mcp `trace_query`/`trace_frame` with `from: file` on `vlan10.pcapng` and `settings_get` answered |
| AU-030 | Pushed signal updates: `signal_subscribe {signals, minIntervalMs?}` (catalog paths or ids, interval default 100 ms, floor 10 ms) returns a subscription id; the server then sends JSON-RPC notifications `signal_update {sub, values: [{signal, t, value, unit}], dropped}` on that connection, latest value wins per signal within the interval, `dropped` counts overwritten values; `signal_unsubscribe {sub}`; a closed connection ends its subscriptions; with no subscriber no decoding work is done for them (plan v0.1.65) | Should | Verified | Unit: coalescing and drop count under a 1 kHz synthetic feed with a 100 ms interval; integration on 127.0.0.1:5555: subscribe to a simulator signal, receive updates at ≤ 10/s with values equal to `signal_samples`. v0.1.65: unit `au_030_coalesces_a_1khz_feed_per_100ms_interval_and_counts_drops` (10 updates over 1 s, 2×99 dropped per update, values equal `signal_samples`), `au_030_subscription_pushes_coalesced_updates_on_the_connection` (TCP, unsubscribe stops updates), `au_030_subscribe_params_clamp_the_interval_and_name_unknown_signals`. Running app (Linux, Xvfb, simulator capture) on 127.0.0.1:5555: 3 CameraObjects signals, 50 updates in 5 s (10.0/s, gaps 96–104 ms at the client), 309 dropped, 150 pushed values compared with `signal_samples` on the ring, 0 mismatched, 0 updates after `signal_unsubscribe`. Subscriptions read the frame ring (live or replay playback), not a whole opened file |
| AU-031 | MCP has no push: `radeau-mcp` exposes `signal_subscribe` / `signal_unsubscribe` and `signal_poll {sub, waitMs?}`, which returns the values pushed since the last poll (latest per signal) and the drop count, waiting up to `waitMs` (≤ 25 s) for the first (plan v0.1.65) | Should | Verified | Unit: poll returns latest values and drops; through radeau-mcp against the app. v0.1.65: radeau-mcp keeps one extra automation connection for subscriptions (`subs.rs`); unit `au_031_poll_buffer_keeps_latest_values_and_counts_drops`, `au_031_subscribe_poll_and_unsubscribe_over_a_connection`. Running app through radeau-mcp: `signal_subscribe` (200 ms) on two RadarTargets signals, `signal_poll waitMs 3000` answered after 201 ms with both values and units, a poll 1 s later held 4 updates and 30 dropped, a poll after `signal_unsubscribe` is a tool error. v0.1.66 review: after the app went away a poll answered an empty list forever; it now hands over what arrived and then says the subscription ended, unit `au_031_a_poll_after_the_app_went_away_says_the_subscription_ended` |
| AU-032 | Script runner: `script_run {path, args?}` spawns `python3 -u` (or the interpreter set in Settings) with `RADEAU_PORT` in its environment and no shell; stdout and stderr stream as line events (≤ 50 lines/s per stream, the rest counted) to the Automation view and to `script_status {id, afterLine?}`; `script_stop {id}` terminates and reaps the child (SIGTERM, then SIGKILL after 2 s) and completion is reported with the exit code; at most 4 scripts at once; scripts reach the app only through the automation port (plan v0.1.65) | Should | Verified | Unit: a script printing 10,000 lines is rate-limited with the rest counted, a stopped script reports its exit, a fifth run is refused; running app: a script that calls `capture_status` over 5555 shows its output. v0.1.65: unit `au_032_script_gets_the_port_and_both_streams_and_its_exit_code`, `au_032_ten_thousand_lines_are_rate_limited_and_the_rest_counted`, `au_032_a_stopped_script_reports_its_exit_even_when_it_ignores_sigterm` (SIGTERM, then SIGKILL after 2 s), `au_032_a_fifth_script_is_refused_and_paths_are_checked`, `au_032_scripts_are_local_only_and_need_the_port` (-32003 for non-loopback clients), web unit `automationDisplay.test.ts`. Running app: `scripts/examples/watch_signals.py` run from the Automation view called `capture_status` and subscribed over 5555, its 33 lines shown (exit 0); a 60 s run started by `script_run` over 5555 was stopped from the view (`stopped (SIGTERM)`, signal 15). The interpreter is `python3` or `RADEAU_PYTHON`; a Settings field for it is not built. v0.1.66 review: a browser POST to 5555 with a JSON-RPC body line used to reach every method, `script_run` included, after five header parse errors (measured on radeau-headless); now the request line closes the connection, unit `au_032_an_http_request_is_refused_before_its_body_is_read`. On app exit (window close, signal, `app_shutdown`, headless exit) running scripts get SIGTERM and, 2 s later, SIGKILL to their process group before the process ends; a crash of the app still leaves them running (they lose the automation port) |
| AU-033 | Node plane server (TCP 5562, loopback unless the §8.1 token and allowlist are set): JSON control messages `hello` (protocol version, node id, display name) → `welcome` (session info, capabilities), `subscribe`, `bye`; length-prefixed binary frame records shared with the simulator monitor link framing; state machine CONNECTED → DECLARED → ACTIVE → CLOSED, REJECTED with a reason on timeout (5 s), bad version or violation; transitions are logged and sent to the UI; at most 16 nodes (plan v0.1.66) | Should | Verified | Unit: state machine over every transition and rejection; integration: a test node connects, is welcomed, subscribes and is closed on `bye`. v0.1.66: `crates/radeau-engine/src/nodeplane.rs`; unit `au_033_state_machine_covers_every_transition_and_rejection`, `au_033_a_node_is_welcomed_subscribes_and_is_closed_on_bye` (every transition reached the UI as `nodes:state`), `au_033_bad_hellos_are_rejected_with_a_reason` (version 2, a bad id, a non-hello, a duplicate id), `au_033_silent_peers_are_rejected_after_5_s_in_connected_and_declared`, `au_033_the_17th_node_is_refused` (`node plane full (16 nodes attached)`, a freed slot takes a new node). Wire as shipped: one JSON line each way (`hello` → `welcome` / `rejected`), then `simlink` records both ways; control records are port 0xFFFE / direction 0xFE with a JSON body (`subscribe`, `bye`; `state`, `error`); `RADEAU_NODE_PORT` (`off` disables), `RADEAU_NODE_BIND` + `RADEAU_NODE_ALLOW` + the automation token, refused back to loopback as §8.1. Running app (Linux, Xvfb, ecu-netsim): two `scripts/examples/node_peer.py` nodes went CONNECTED → DECLARED → ACTIVE and closed on `bye` (`CLOSED`, reason `bye`) |
| AU-034 | Node fan-out and injection: an ACTIVE node receives every frame of the session except its own; a node's injected frame is tagged `remote` + node id, enters the pipeline like captured traffic (Trace, recording, signals) and is sent on the active channel when that is the virtual bus or the simulator link; injection without a running session is an error reply; per-node outbound queues are bounded (4,096 frames) with drop counters (plan v0.1.66) | Should | Verified | Integration: two test nodes exchange frames through the core with zero echo, over the virtual bus and the simulator link; a slow node's drops are counted while the other keeps receiving. v0.1.66: unit `au_034_au_035_two_nodes_exchange_frames_over_the_virtual_bus_with_zero_echo` and `..._over_the_simulator_link_with_zero_echo` (200 frames each way, every frame of the other node received, 0 of its own, 0 dropped), `au_034_a_full_queue_counts_drops_while_another_node_keeps_receiving` (5,000 frames: the reading node 5,000, the stalled one 4,096 queued and 904 dropped, then a gap record of 904), `au_034_injection_without_a_running_session_is_an_error_reply`, `au_034_frames_from_the_channel_reach_every_node_and_a_live_capture_refuses_injection`; ecu-netsim `au_034_inject_records_enter_the_switch_on_port_7_for_every_monitor_client`. Running app: on the simulator link two example nodes sent 269 frames each and each received the other's 269 with 0 of its own echoed and 0 dropped; on the virtual bus 100 each way, 0 echoed; with no session the frame got `no running session: …`. Origin tagging is a 2 s signature window over the frame bytes (the frame comes back through the channel); no injection onto a live NIC, a relay or a file (refused), and ecu-netsim keeps injected frames off `--udp-target`. v0.1.66 review: a refused injection no longer leaves its signature in the window (an identical channel frame within 2 s was taken for the node's and withheld from it), unit `au_034_a_frame_that_was_not_sent_is_not_taken_for_the_node`; a node that stops reading for 5 s is closed instead of staying ACTIVE with no writer |
| AU-035 | Node visibility: the Trace shows the originating node of an injected frame (source column `node:<id>`), the Network view lists attached nodes with their state, and `nodes_list` returns them over automation and MCP (plan v0.1.66) | Should | Verified | Unit: row source mapping and the Network list; JSON-RPC `nodes_list` while a test node is attached. v0.1.66: unit `au_035_nodes_list_over_json_rpc_while_a_node_is_attached`, `endpoints::au_035_node_endpoint_is_named_node_id`, the session endpoints of both exchange tests name `node:a` / `node:b`; web unit `frameModel.test.ts` (a node endpoint shows as `node:ecu-a`), `networkDisplay.test.ts` (node rows, caption); radeau-mcp method table. Running app: the Trace showed alternating `node:ecu-a` / `node:ecu-b` rows (filter `udp.port == 40000`), the Network view's Connection panel listed both ACTIVE with injected / received / dropped counts and the two earlier nodes CLOSED (`peer closed`); `nodes_list` over 5555 returned the same. `trace_query` rows keep the address as `src` (the node label is the Trace's source column) |

## 6. Simulator faults for agents (AU-036, AU-037)

Built for the launch demo Constantin approved on 2026-12-22: a user asks an
agent to trigger a fault, find out what happened and plot the signals it
affects. The simulator had the fault verbs since v0.1.55 (NS-005), but only
on its own control port, which no RadEAU method reached.

```
 agent ── sim_fault ──► automation port ──► control channel of the captured simulator
   ▲                                              │ the fault, at its next millisecond
   └── sd_state, timing_report, trace_query, … ◄── monitor link (Simulator link capture)
```

- **The simulator in the trace, no other.** The calls go to the simulator
  the running Simulator link capture is connected to. Its handshake names
  the control port (NS-007), so the in-process demo simulator (DM-001) and a
  separate `ecu-netsim` work alike on any port. Only the port is taken from
  the handshake; the host is the link's own peer. Nothing here can reach a
  real network, so remote automation clients may use both methods.
- **Where to look.** `trace.afterIdx` is the last frame seen before the
  fault: `trace_query {afterIdx}` lists everything after it.
- **Truth and diagnosis stay apart.** `sim_status` is the simulator's own
  view, which no real bench offers. A diagnosis comes from the methods that
  read traffic: `sd_state`, `ptp_state`, `timing_report`, `message_stats`.
- `verb` accepts the ten fault verbs only. Parameters are checked by the
  simulator and its message names the field.

**Try it.** Press **Try demo**, register `radeau-mcp` with an agent, and ask:

> Trigger a fault on the radar in the simulator. Then work out from the
> traffic alone what happened, plot the signals it affects, and bring the
> radar back.

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| AU-036 | `sim_status` returns the scenario state, nodes and services of the simulator the running Simulator link capture is connected to, and the control address used; with no simulator captured, the link down or no control channel offered it answers `-32000` saying which | Must | Verified | Unit: `au_036_no_simulator_captured`; integration: `radeau-headless/tests/simctl.rs`. Desktop app on Linux (2026-12-22) through radeau-mcp: refused before Try demo with what to press; after it, with a separate ecu-netsim holding 5560/5561, the call reached the in-process simulator on its free port and the separate one listed no fault; capturing the separate one switched the address to 5561; with that one killed, "the simulator link is not connected" |
| AU-037 | `sim_fault {verb, …}` applies one fault of SRS_ecu_netsim §7 to that simulator and returns it with the trace position from just before; other verbs and wrong parameters are refused with `-32602` naming the field | Must | Verified | Unit: `au_037_fault_params`, `au_037_simulator_errors_keep_their_meaning`; integration over radeau-mcp: `au_037_an_agent_stops_a_service_finds_it_and_brings_it_back` (StopOffer after `afterIdx`, service down in `sd_state`, no event until `resume_offer`, a second simulator untouched). Desktop app on Linux (2026-12-22): `stop_offer` gave `afterIdx` 3676 and the StopOffer at frame 3679; NearestRange stopped plotting and came back with `resume_offer`; `link_flap` 1500 ms showed as a 1549 ms gap in `timing_report` with the service still up; `clock_step` on the lidar showed as `converging` in `ptp_state`; on the fusion node it was refused naming the grandmaster |
