# SRS — Trace View

The Trace view's behaviour as testable requirements. Visual composition
(rail, columns, widths, faces, chips, colors) is specified in
[SRS_visual_ui.md §5.2](SRS_visual_ui.md); per-class Name / Type / key tables
in [SRS_protocols.md §7](SRS_protocols.md); the streaming path that feeds the
view in [SRS_streaming.md](SRS_streaming.md). This document owns the `TR-`
prefix ([REQUIREMENT_IDS.md](REQUIREMENT_IDS.md)).

## 1. Model

The view projects a bounded UI ring of rows (one row per frame, fed by
`frames:batch`) through three stages, in this order: **filter** (per-column
selections) → **mode** (Fixed: latest matching row per key; Sequential: last N
matching rows) → **display** (virtualized table, only visible rows rendered).
Ingest never filters. Every stage is incremental: work per flush is
proportional to the rows that arrived, not to the ring size; only a change of
filter, mode or history window may re-project the whole ring once.

## 2. Requirements

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| TR-001 | The UI ring holds at most 200,000 rows and evicts oldest first; ingest is batched (one `frames:batch` event per backend batch) and published on an adaptive flush — 50 ms when the last batch held ≥ 64 frames, else 100 ms | Must | Verified | Unit: ring of cap N after N+k rows holds the last N in order; flush delay follows the last batch size |
| TR-002 | Exactly one backpressure credit is returned to the core per animation frame while capturing; no credit while stopped | Must | Verified | E2E: frames flow under the stress profile; ack loop present only while capturing |
| TR-003 | Fixed mode (the default) shows one row per key — the latest matching frame — pinned keys first, then key ascending; rows rewrite in place | Must | Verified | Unit: collapse over a random sequence equals the latest-per-key reference; pinned keys sort first |
| TR-004 | Sequential mode shows the last N matching rows (history window 10,000 / 50,000 / 200,000) in arrival order and follows the newest row from the moment it is chosen until the user scrolls up (wheel, keys, scrollbar), opens a row or jumps to a frame; Jump to newest, End or scrolling back to the end resumes | Must | Verified | Unit: window holds the last N matching rows; E2E: mode switch Fixed → Sequential keeps rows flowing |
| TR-005 | Fixed-mode keys follow SRS_visual_ui §5.2 and SRS_protocols §7 per class (service/method; protocol + source; flows; DoIP request and response share a key) — no class is hidden behind another's key | Must | Verified | Unit: key table per class; E2E: every class of the simulator mix has its own Fixed row |
| TR-006 | Δ global is the time since the previous row; Δ per key the time since the previous row of the same key | Must | Verified | Unit: projectRow deltas over a hand-built sequence |
| TR-007 | Column filters (Service:Method, Name, Protocol, Direction) project over the untouched ring before the mode stage, apply on Apply, clear when everything is selected, key Service/Name selections by (service, method) ids, and never filter ingest | Must | Verified | Unit: filtered Fixed shows the latest matching frame per key; E2E: Protocol/Direction/Name filters narrow the table and clear |
| TR-008 | While a filter is active a `Filtered · shown / total` chip shows and the empty state reads "No rows match the active filters" when the ring is not empty | Must | Verified | E2E: chip and empty-state text under a filter matching nothing |
| TR-009 | Pause stops display updates and stages up to 20,000 incoming rows (oldest dropped beyond) with a `Paused · n buffered` chip counting raw ingest; resume merges the staged rows in order | Must | Verified | Unit: pause/resume staging order and cap; E2E: paused table does not grow |
| TR-010 | Clear empties the UI ring, the staged rows and the per-key delta state | Must | Verified | Unit: clear resets rows, staging and Δ per key |
| TR-011 | Any row expands to the protocol-layer dissection fetched on demand from the core (`frame_detail`), never from the streaming batch; an evicted frame reads "frame no longer buffered" | Must | Verified | E2E: dissection spot checks per class (DoIP, ICMPv6 RA, DNS, TLS SNI, LLDP) |
| TR-012 | Time renders as session-relative seconds (4 decimals) or wall-clock when the session epoch is known; wall-clock is disabled with a stated reason otherwise | Must | Verified | Unit: formatTraceTime both modes; disabled reason without an epoch |
| TR-013 | Export writes the core's buffered frames as a pcap (default name `radeau-<session start>.pcap`) and is disabled with the reason "no frames buffered" when the core ring is empty | Must | Verified | Unit: ring export path; E2E: export produces a readable pcap |
| TR-014 | Work per flush is proportional to the arrived batch: no flush rebuilds an array or projection over the whole ring; only a filter, mode or history-window change re-projects once | Must | Verified | Unit: ingest of k rows into a full ring touches O(k) rows (instrumented); perf: trace-fixed script time within budget (perf/budgets.json) |
| TR-015 | A flush re-renders only the table subtree; toolbar, chips and popovers re-render only when the values they display change; an unchanged row does not re-render | Must | Verified | Render-count unit test; perf: trace row renders and view-trace commits within budget |
| TR-016 | While the Trace view is hidden it performs zero React commits; the ring keeps ingesting and the view shows the current state in one render on return | Must | Verified | Perf: network/recorder/settings-visible scenarios report view-trace commits ≤ 1/s; E2E: rows present after returning to Trace |
| TR-017 | Appending rows repaints only the table body: the table region is layout- and paint-contained and data-driven elements carry no transitions (VU-019) | Should | Verified | Perf: trace-sequential layout and paint within budget |
| TR-018 | The trace table fills the full width and height of its region at any window size; columns keep their nominal widths and Payload absorbs the spare width, and below the columns' total width the table scrolls horizontally | Must | Verified | Unit: table is width 100% with min-width = sum of columns and only Payload unsized; Visual: 2560×1440 and 1366×768 captures |
| TR-019 | An expanded row shows each protocol layer as one collapsed line (protocol + summary, malformed summaries in `error`) by default; a click opens that layer's fields. The decoded signal table stays open, and a signal with a value-table (TEXTTABLE) entry for its raw value shows the label beside the scaled value | Must | Verified | Unit: default render has every layer collapsed and no field rows, an opened layer shows only its own fields, a labelled signal renders its label after the scaled value; E2E smoke opens all layers before reading field text; v0.1.62 running app: a 1286-byte MapHorizon row opened with Ethernet II, IPv4, TCP, SOME/IP, SOME/IP (2) each on one collapsed line and the signal table open |
| TR-020 | An expanded row whose detail is taller than the table viewport scrolls smoothly: the row and its detail stay mounted while any part of the detail is visible, and the scroll position does not jump while scrolling through it | Must | Verified | Unit: the virtual item size of an expanded row includes its detail row and excludes the padding fillers, rows are never fixed-height, a remounted detail restores its content and open layers without a loading line; Visual: large PDU expanded and scrolled through on the running app; v0.1.62 running app: that row's detail (taller than the table) scrolled in steps of 13 hex lines (0x0076 → 0x0146 → 0x0226) with the header row gone, no jump and the detail kept mounted |
| TR-021 | The detail of a frame the capture cut (captured length below the length on the wire) starts with a Frame layer whose summary reads `n of m bytes captured`, with the length on the wire, the captured length and the missing bytes as fields; a frame captured whole has no such layer | Must | Verified | Unit: every frame of the 5 s fixture cut to 64 bytes starts with `64 of <len> bytes captured`; uncut frames keep their layer count |
| TR-022 | Every data column header has a resize handle on its right edge (not the expand and pin icon columns): dragging sets the width between 40 and 2000 px, double-click restores the default, arrow keys step 10 px; the table scrolls sideways when the columns are wider than the region (an open frame detail stays pinned to the visible width); the widths are kept between starts (`radeau.trace.columnWidths`) | Must | Verified | Unit: widths clamp and parse, a stored width survives a fresh parse, the handle resizes live through the wrapper's custom properties and stores once on release, double-click resets; Running app: Name widened to show the longest name, table scrolls sideways, width restored after reload; v0.1.62 running app: Name dragged 600 px wider (860 px), the table scrolled sideways with the open detail pinned to the visible width; `ui.trace.columnWidths {name: 860}` came back after a restart |
| TR-023 | Resizing a column never re-renders or remounts the virtual table: an expanded frame detail stays open, with its open layers, during and after the drag | Must | Verified | Unit: a drag changes the custom properties with zero React renders of the handle's parent; Running app: the open detail row is the same DOM node before, during and after a 800 px drag; v0.1.62 running app: during and after a 600 px drag (the Xvfb screen is 1600 px, so not 800) the open detail stayed open with its layers; DOM node identity is shown by the unit test only (WebKitGTK has no script access here) |
| TR-024 | Jump to frame: the Trace scrolls to a frame index given by another view (DoIP console, DoIP history), selects it and opens its detail (switching to Sequential, clearing column filters and widening the history window as needed); a frame no longer in the ring says so; agents read the same frame with `trace_frame {idx}` | Must | Verified | Unit: frame found in the middle of 50,000 rows, evicted and foreign indexes give the note, the request navigates to the Trace; running app: Show in Trace from the DoIP console opens the frame detail; v0.1.62 running app: Show in Trace (frame 3325, positive response) from the DoIP console opened the frame's detail in Sequential mode; `trace_frame {idx:3325}` gives the same layers. Fixed: a second capture session restarts frame numbers but the WebView kept the previous session's rows, so the jump's binary search failed with "no longer in the Trace"; the core now emits `trace:cleared` when a session starts |
| TR-025 | File mode: a pcap/pcapng file opened and not playing is listed whole in the Trace, frames numbered from 1 as in Wireshark, paged from the file through a frame index built in one background pass (progress shown); scrolling, column filters (run over the whole file in the core) and frame detail work as on the ring; Play feeds the live views as before and the Trace follows the replay; closing the file returns to the ring | Must | Verified | Unit: paging and filters against a 200,000-frame file; running app: a Wireshark fixture listed whole, a frame's detail equal to its ring detail after a replay |
| TR-026 | File mode scale: first rows of a 2,000,000-frame file in under 2 s, the index costs at most 16 bytes per frame (checkpoint every 256 frames), scrolling end to end stays within the frame budget | Should | Implemented | Release-build bench with a generated 2 M-frame pcapng: time to first rows, index memory, `ui_stats` while dragging the scrollbar; v0.1.62 bench (generated 2,000,000-frame pcapng, 303 MB, the 5 s fixture looped): `cargo test --release tr_026 -- --ignored`: index 0.18 s, first rows 0.18 s, 100 random pages worst 2 ms, index 250,016 B = 0.125 B/frame, SD filter over the file 0.28 s; release `radeau-headless` over JSON-RPC: first 200 rows of the unopened file 1.12 s, `someip.rc == 0` over the file 0.97 s; release app: `replay_open` 158 ms, List → rows on screen within 0.61 s. Not met here: dragging the scrollbar end to end held `ui_stats` at 34.3 fps median (min 25.3, 9 long frames/s) against 62 fps idle, and the live ring drags at 37.9 fps the same way (Xvfb, software GL), so scrolling within the frame budget is not shown; stays Implemented until measured on a GPU desktop |
| TR-027 | Display filter expression: a filter bar above the Trace accepts an expression over row fields (`proto`, `src`, `dst`, `sport`, `dport`, `port`, `vlan`, `len`, `dir`, `name`, `info`, `someip.service`, `someip.method`, `someip.type`, `someip.rc`, `doip.type`, `doip.sa`, `doip.ta`, `uds.sid`, `uds.nrc`) with `==`, `!=`, `<`, `<=`, `>`, `>=`, `contains`, `matches` (regex), `in {…}`, `&&`, `\|\|`, `!`, parentheses, decimal and hex literals and IP/CIDR and MAC literals; a parse error is shown in place with its position and the previous filter keeps applying; the filter is ANDed with the column filters and runs on the ring and, in the core, over a whole file (TR-025) (plan v0.1.59; `someip.rc` since v0.1.62: the batch column `rc` carries the SOME/IP return code, §2a) | Must | Verified | Unit: one shared grammar corpus passes in the TS and Rust parsers (valid, invalid with position, precedence); 50,000-row ring filtered within one frame budget; file mode filter over the 200,000-frame file; v0.1.62: `someip.rc` is carried (batch column `rc`, both parsers, corpus rows and cases); unit `someip_return_code_is_carried_tr_027`; running app: `someip.rc == 0 && someip.type == notification` filtered the ring to 9 rows and `someip.rc ==` showed its error in place; release headless: `someip.rc == 0` over the 2,000,000-frame file in 0.97 s |
| TR-028 | Filter history and agents: the last 20 applied expressions and named saved filters are `ui` settings (autosave); `trace_query` takes `filter: <expression>` and refuses an invalid one naming the position (plan v0.1.59) | Should | Verified | Unit: history order and cap; JSON-RPC `trace_query` with a filter returns the same rows as the UI |
| TR-029 | No captured bytes stop the Trace: a decoder accepts a message cut short, a frame whose decoder fails shows its bytes under a `Not decoded` layer, and a fault under the frame buffer's lock leaves frame details, export and signals working | Must | Verified | Cargo: `a_cut_gptp_message_decodes_tr_029`, `damaged_frames_never_crash_the_decoders_tr_029` (every fixture frame cut and overwritten), `the_frame_ring_survives_a_panic_under_its_lock_tr_029` |

## 2a. Display filter expressions (TR-027, TR-028)

As built (v0.1.59). The bar above the Trace takes a Wireshark-flavoured
expression. Two parsers read it: `src/runtime/filterExpr.ts` filters the UI
ring (inside the frame budget: 50,000 rows in about 9 ms in the unit test)
and `crates/radeau-engine/src/filter_expr.rs` filters a listed file in the
core (TR-025) and answers `trace_query {filter}`. Both pass the same corpus,
`fixtures/filter-corpus.json`, which holds 12 rows, 95 valid expressions with
the rows each one matches, 55 invalid ones with the exact message and
position, and 122 `matches` patterns with the ECMAScript both parsers write
for them or their refusal. A change to the grammar changes both parsers and
the corpus.

- **Grammar.** From loosest to tightest: `||` / `or`, `&&` / `and`, `!` /
  `not`, parentheses. A test is `field op value`, `field in {v1 v2 …}`
  (commas optional) or a bare name. The operators are `==`, `!=`, `<`, `<=`,
  `>`, `>=` (or `eq` … `ge`), `contains` and `matches`. An expression is
  at most 2,000 characters and 64 `!` / `(` deep; whitespace is Unicode
  White_Space in both parsers.
- **Regular expressions.** `matches` takes one dialect that both engines
  read alike (the `regex` crate and ECMAScript differ on escapes, classes,
  flags and Unicode classes), checked and rewritten by both parsers:
  literals, `.` `^` `$` `|`, `(…)` and `(?:…)`, classes with ranges, `\d`
  `\w` `\s` (ASCII; `\D` `\W` `\S` outside classes), `\b` `\B`, `\t` `\n`
  `\r` `\f` `\v`, `\xHH`, `\uHHHH`, escaped metacharacters, and `*` `+` `?`
  `{n}` `{n,}` `{n,m}` (lazy too, counts summing to at most 1,000).
  Anything else (look-around, back-references, named groups, inline flags,
  `\p{…}`, POSIX classes, class set operations) is refused with "invalid
  regular expression". The UI matches on its thread with a backtracking
  engine, so both parsers also refuse what could freeze it: a repeated
  group that holds a repetition or `|` ("nested repetition in regular
  expression"), and more than two open-ended repetitions (`*`, `+`,
  `{n,}`, `{n,m}` with m > n + 1) or four of any kind ("too many
  repetitions in regular expression"). The worst accepted pattern costs
  about 0.4 ms on a 64-character text that almost matches.
- **Values.** Values can be decimal or `0x` hex numbers up to 2^32−1, `"text"`
  with `\` escapes, bare words (`rx`, `someip`, `Response`), IPv4 addresses,
  CIDR prefixes (`10.42.0.0/24`), and MAC addresses (`:` or `-`).
- **Fields (aliases).**
  - `proto` (`protocol`): the Protocol column. `SOME/IP` and `someip` compare
    equal.
  - `dir`: `rx`, `tx` or `unknown`.
  - `len` (`frame.len`): the length on the wire.
  - `name` and `info`: the Name and Type columns.
  - `src` (`ip.src`): the source IPv4 address and MAC, as text the address
    when there is one.
  - `dst` (`ip.dst`): the destination IPv4 address.
  - `addr` (`ip.addr`): either address.
  - `sport`, `dport` and `port` (`udp.*port`, `tcp.*port`): set for UDP, TCP
    and the application classes over them. They are not set for SOME/IP and
    DoIP, whose rows carry service or addresses there.
  - `vlan` (`vlan.id`).
  - `someip.service`, `someip.method` and `someip.session`: set for SOME/IP
    and SD.
  - `someip.type`: the message type byte on the wire (`0x80`) or its name
    (`response`).
  - `doip.type`: the ISO 13400 payload type (`0x8001`).
  - `doip.sa` and `doip.ta`.
  - `uds.sid`: the first UDS byte.
  - `uds.nrc`: the NRC of a `7F` reply.
- **Bare names.** A protocol name (`someip`, `sd`, `doip`, `arp`, `udp`, …)
  tests the Protocol column's class. The classes are exclusive, so `udp` does
  not match SOME/IP over UDP. `ip` means the row has an IPv4 source, `uds`
  means a DoIP diagnostic message with UDS data, and any other field means
  the row has that field.
- **Semantics.** A comparison on a field the row lacks is false, and that
  includes `!=`, as in Wireshark. Text comparisons and regular expressions
  ignore case. Positions count characters from 0, and the message shows
  column = position + 1.
- **Return code.** `someip.rc` (alias `someip.returncode`) reads the SOME/IP
  header return code, carried since v0.1.62 in the `frames:batch` column `rc`
  (−1 for rows that are not SOME/IP or SD). Both parsers read it, and the
  file-mode filter in the core reads the same column. A batch from an older
  core without `rc` reads as "no return code".
- **Name and info in the core.** `trace_query` and the file-mode filter read
  `name`/`info` from the core's row texts. These are the `name`/`type` of
  `trace_query` rows, for example `Service 0x1234.0x8001`. The UI ring
  reads its own Name and Type columns, which show catalog names. An
  expression over the other fields lists the same frames in both places.
- **UI.**
  - The bar shows its state as it is typed: green when applied, accent
    when valid but not yet applied, red when invalid.
  - An invalid expression shows a second line with the bad character
    underlined and `<message> at column N`, and the applied filter does not
    change.
  - Enter or Apply applies, Escape restores the applied text, and × clears.
  - The applied expression is saved with the column filters
    (`ui.trace.filter.expr`).
  - The history (`ui.trace.filterHistory`) keeps the last 20 applied
    expressions, newest first.
  - Named filters (`ui.trace.savedFilters`) save the applied expression.
  - In file mode the core runs the filter over the whole file, and the file
    strip shows `filtering the whole file… N %`.

## 3. File mode (TR-025, TR-026)

Requested 2026-12-10 (Constantin): "in the replay … similar to how Wireshark
displays the traces, I can just see all the trace, all the frames one by one,
in the Trace Explorer." The Trace shows the frame ring (65,536 frames in the
core, TR-001's 200,000 rows in the UI), so a replay of a larger file keeps
only its tail and nothing is listed until it plays. In file mode the Trace is
a window onto the file itself:

- `replay_open` (Recorder › Open, a file dropped on the window, or an agent)
  switches the Trace to the file: a header strip names the file, its frame
  count (growing while the index pass runs) and **Close file** (CP-044:
  stops a replay of the file and returns to the source used before it).
- The core builds a frame index in one background pass: the byte offset of
  every 256th record plus per-frame timestamps in a compact column; a page
  of rows is read by seeking to the nearest checkpoint and decoding forward.
  Rows carry the same fields as ring rows, plus the file frame number.
- Column filters run over the whole file in the core, with progress, and
  return matching frame numbers; the detail of a frame is dissected from the
  file.
- **Play** keeps today's behaviour: frames flow into the ring and the live
  views (Signals, Protocols, DoIP console); the Trace follows the playhead
  in the file list rather than switching to the ring.


### 3a. As built (v0.1.45)

- The index is the replay checkpoint index (every 256th record, with its
  section header); there is no per-frame timestamp column: rows read their
  times from the file. Pages are 200 rows, 60 pages cached in the UI.
- Browsers cap an element's height (WebKitGTK stops at row 1,048,575 of
  32 px), so a file above 500,000 frames is listed in windows of 500,000
  rows with **Previous / Next** and **Go to No.** in the strip; Go to No.
  opens the window holding that frame and scrolls to it.
- Column filters run in the core over the whole file and are cached per
  file and filter; distinct values in the filter menus are capped at 2,000.
- The detail of a file frame starts with a Link layer naming the original
  link type ("Linux cooked v2 · Ethernet header synthesised") and an EPB
  comment layer when there is one; the ring detail after a replay has
  neither and is otherwise equal.
- Bench (release build, 2,000,000 frames, 311 MB, warm page cache): index
  0.14 s, first rows 0.14 s, 100 random pages 0.01 s, index 250,016 bytes
  (0.125 B/frame), SD filter over the file 0.25 s (38,025 matches). In the
  debug app `replay_open` of that file took 0.81 s; frame 2,000,000 reached
  with Go to No. Frame budget while dragging the scrollbar not measured.
