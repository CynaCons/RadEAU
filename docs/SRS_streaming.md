# SRS — Streaming and Performance

**Scope:** The core→UI streaming pipeline — batching, backpressure, consumer
registry, ring buffers, UI-thread and native-core discipline, consolidated
memory bounds, and CI performance gates. Product context: [PRD.md](../PRD.md)
§4. ID prefix: `PF-`; the normative bounds and gates below are the source the
rows cite.

## 0. Requirements

| ID | Requirement | Status | Test |
|---|---|---|---|
| PF-001 | Exactly one batched frame event (`frames:batch`) exists on the frame path; payloads are columnar arrays of primitives, never row objects. | Verified | `cargo test --workspace` (`capture::tests`) |
| PF-002 | Deadline-based batch cadence as a pure function `(elapsed, interval) → bool`, default 16 ms; emit ceilings hold for sparse and bursty arrivals. | Verified | `capture::tests::cadence_*` |
| PF-003 | Credit-based backpressure: emission pauses at 3 unacked batches; the UI acks exactly once per animation frame; credits reset on session start/stop. | Verified | `cargo test --workspace` (`capture::tests`) + UI ack loop (`TraceView.tsx`) |
| PF-004 | Bounded accumulator: 4,000 frames, drop oldest; cleared per session stop; an empty read never flushes a waiting batch. | Verified | `capture::tests::accumulator_evicts_oldest_at_cap` |
| PF-005 | UI render and paint budgets are measured under the devgen stress profile with the ring at its cap (`npm run test:perf`, scenarios per view) and enforced against `perf/budgets.json`; a regression past a budget fails the run. | Verified | `scripts/e2e-perf.mjs --check` |
| PF-006 | A soak harness (`scripts/soak.mjs`) runs `radeau-headless` (and, with `--app`, the desktop app under Xvfb with the Signals view plotting) against ecu-netsim for a named profile (`smoke` 10 min, `hour` 60 min, `overnight` 8 h): after a 30 s warm-up it samples resident memory (and JS heap through `ui_stats` for the app) every 5 s, asserts that the frame count rises at every sample, and fails past 80 MB/min resident or 40 MB/min heap slope; it writes an evidence bundle (samples CSV, summary JSON, logs) (plan v0.1.64) | Verified | `scripts/soak-verdict.test.mjs` (profiles, slope fit, progress stalls, each gate at and past its limit, CSV); v0.1.64 cloud runs (§9.1): `node scripts/soak.mjs --profile hour` green twice against release radeau-headless (0.21 MB/min after the fix; 1,403,175 frames, 0 stalls, 120 fault verbs), `--app` 25 min green on the debug app under Xvfb (WebKitGTK: JS heap not exposed, recorded as not measured); bundles in /mnt/project-files/soak/ |
| PF-007 | Overnight release gate: the `overnight` profile's resident-memory slope over its last 7 h is at most 5 MB/h for radeau-headless and 20 MB/h for the app, with no uncounted frame loss; the release checklist records the run (plan v0.1.64) | Implemented | `scripts/soak-verdict.test.mjs` (the last-7/8 window, 5 and 20 MB/h, enforced on `overnight` only); release checklist line in README.md. Not yet met: the overnight run on a bench or CI machine (owner task); in the cloud hour the advisory last-7/8 slope was 3.86 MB/h headless (§9.1) |

---

## 1. Batched streaming protocol

Frames reach the UI as **one event carrying an array of frames** per deadline
interval. Default 16 ms, runtime-configurable, hard-clamped 5–2000 ms; UI exposes
presets (16 / 33 / 100 ms foreground, 1000 ms background), not a free-form field.

- **Deadline-based cadence** as a pure function `(elapsed, interval) → bool`,
  testable without a network, with emit-count ceiling tests (≤10/30/58 events/s at
  100/33/17 ms for sparse and bursty arrivals; boundary cases asserted directly).
  An empty read never flushes a waiting batch.
- **Credit-based backpressure:** the core stops emitting at **3** outstanding
  unacknowledged batches. The UI sends **exactly one acknowledgment per animation
  frame** regardless of batches received (per-batch acks burst credits and
  measured ~96 Hz effective rate against a 60 Hz target). Backpressure is also
  what keeps Stop/Close reachable when the renderer starves.
- **Bounded accumulator:** 4,000 frames, drop oldest. Cleared per tick when
  emission is disabled. Credits reset on session start/stop/re-enable.
- **Single event shape.** Exactly one (batched) frame event exists on the frame
  path, from the first commit. A producer that can only emit single frames is
  adapted at the boundary into a one-element batch.

## 2. Consumer registry

A UI-side arbiter refcounts data consumers and maps count → emission tier:
zero consumers → emission disabled (accumulator cleared); background-only → 1 Hz;
any foreground → full rate. Disabling emission never disables capture, recording,
automation, or transmission. Transition rules: enable flushes immediately;
disable/downgrade debounce 25 ms; changes during an in-flight call coalesce;
last-sent guards suppress no-op calls. Renderer memory hints follow the registry
(low / normal), tracked in an atomic, skipped when unchanged.

## 3. Decode and per-frame caches

Identity-keyed per-frame caches per (service id, method id): subscribed signal
indices, preallocated typed-array scratch, touched-index list. Once warm,
**decoding allocates nothing per frame — asserted in a test**. Unsubscribed keys
exit after one map lookup.

## 4. Ring buffers everywhere

Any structure taking high-rate appends under a cap is a ring (a plain-array
`shift()` variant measured ~640 MB/s of useless pointer writes at 800 fps and an
OOM crash in 1–2 h in prior art). Evicted slots are explicitly nulled.

- **Frame history ring:** lean raw frames, 100,000 cap **and a 256 MB payload
  byte budget** (Ethernet payloads are up to ~1.5 KB, not 64 bytes — count alone
  is not a bound), plus a time window (30 s / 1 / 2 / 5 min / off; default
  1 min); eviction on a 5 s timer and on snapshot; cleared on simulation start,
  replay start, manual reset. Registers as a *background* consumer.
- **Signal streaming ring:** typed arrays only — one shared `Float64Array` time
  axis, one per series, plus a last-value vector (zero-order hold gives every
  series a value at every timestamp; no ragged arrays). Capacity
  `min(user depth, 200,000, 1,000,000 absolute)`.
- **Pane projections:** incremental — `copyWithin` head drop, wrap-aware
  two-segment tail append, reusable per-pane scratch via `subarray`; full rebuild
  only on capacity / revision / write-cursor mismatch. View-array identity changes
  only when the projected count changes (stable identity feeds memoization).

## 5. UI-thread discipline

- Per-frame values live in refs / external stores; re-renders driven by coarse
  revision counters at perceptible rates. Cursor motion repaints exactly two
  memoized leaf components (time chip, value cell) — never the chart shell.
- **Adaptive table flush:** 50 ms when batches ≥ 64 frames, else 100 ms; swap the
  pending buffer (don't copy), concatenate (don't double-spread), interval timer
  (not rAF — rAF stops in background exactly when long captures run).
- Chunked rehydration for table rebuilds: 1,000 rows per chunk, yield between
  chunks, gate live inflow into staging during rebuild.
- Every table over a screenful is virtualized; filtering memoized inside the
  memoized table; search input deferred over a prebuilt lowercased/hex index.
- Live numeric readouts at 10 Hz, gated on visibility.
- Hot row cells are plain elements: a live trace re-renders thousands of
  cells per second, and a styled component with a tooltip wrapper per cell
  (the Material `Tooltip` + `IconButton` pair) dominated the UI thread. Row
  action buttons keep their hover tooltip through the native `title`.
- Cold-path commands (`frame_detail`) are timed page-side; the last twenty
  round-trips are readable at `window.__radeauFrameDetail` so a "Loading…"
  stall can be attributed to IPC latency or a saturated main thread.
- Development build only: React's dev bundle streams one user-timing entry
  per component render into the Performance panel. Under a live trace that
  alone took half the UI thread and made dissection panels resolve in 10+ s,
  so the entry module disables that hook before React evaluates (production
  React never emits it). `RADEAU_E2E_PROFILE=<ms> npm run test:e2e` samples
  the UI thread under simulator load and prints the hottest frames.

## 6. Native core discipline

- Per-reader-thread name caches invalidated by the catalog version atomic.
- Recording: 256 KB buffered writer, flushed every 2 s (crash resilience) and on stop.
- Telemetry: lazily initialized system-info singleton refreshed in place (a fresh
  handle per poll grew the heap 300–400 MB over hours in prior art).
- TCP fan-out: short-circuit on zero subscribers (lock-free size counter first);
  hand-built JSON into a preallocated string (generic value trees cost ~21
  allocations/frame); coalesced socket writes (drain up to 512 lines into one
  reused 8 KB string); bounded per-client outbound queues (16,384, try-send,
  drop + count — a slow client never backpressures the reader); amortized map
  cleanup (every 256th insert). Command side: 256-command queue drained in 5 ms
  micro-batches, explicit rejection when full.

## 7. Consolidated memory bounds

| Resource | Bound | Policy |
|---|---|---|
| Core batch accumulator | 4,000 frames | Drop oldest |
| Unacked batches in flight | 3 | Emission pauses |
| Recording write buffer | 256 KB / 2 s | Flush; also on stop |
| Per-client outbound TCP queue | 16,384 msgs | Try-send; drop and count |
| Inbound command queue | 256 | Reject with error; never block |
| Replay seek index | 1 checkpoint / 5,000 frames | Sparse by construction |
| Frame snap length | 1,522 bytes | Truncate; flag truncation |
| Frame history ring | 100,000 frames | Overwrite and wrap |
| Frame history payload budget | 256 MB | Byte-budget eviction alongside count/time caps |
| Frame history time window | 30 s–5 min / off | Timed eviction every 5 s |
| Frame table rows | 200,000 | Oldest dropped at flush |
| Signal streaming points | 200,000 (1,000,000 abs) | Ring overwrite |
| GPU geometry per series | 50,000,000 floats (~200 MB) | Clamp; log once |
| Renderer resident memory watchdog | 2,048 MB default | Notify, then soft reset renderer |
| Script console log | 200 entries | Drop oldest |
| Diagnostic timeline | 4 sessions × 1,200 entries | Drop oldest; flush ≤ every 30 s |

## 8. Performance gates (CI-enforced baseline script)

The baseline is a script driving the real application through fixed phases,
exiting non-zero past any threshold:

| Gate | Threshold |
|---|---|
| Batched-event rate, active frame table | ≤ 31 events/s |
| Batched-event rate, data views hidden | ≤ 1.2 events/s |
| Navigation input-to-paint p95 (accelerated) | ≤ 200 ms |
| Navigation p95 (software rendering, evidence required) | ≤ 400 ms |
| Post-warm-up resident memory slope | ≤ 80 MB/min |
| Post-warm-up JS heap slope | ≤ 40 MB/min |
| Low-frame-rate sample ratio (< 10 fps) | ≤ 75% |
| Warm-up / phase / sampling | 30 s / 30 s / 5 s; 20 navigation iterations |

**Overnight resident-set slope is a release gate from the first release** — while
a regression is still one commit wide. Renderer memory is a first-class budget:
keep frame data out of the JS heap where practical (workers over
transferable/shared buffers; coalesce at the producer so one user-visible update
is one allocation), and push decoding, projection, and signal processing off the
UI main thread — cheap before there are consumers, expensive after.

## 9. Soak harness (PF-006) and the overnight gate (PF-007)

`node scripts/soak.mjs --profile smoke|hour|overnight [--app]` starts
ecu-netsim (monitor link and control channel) and radeau-headless — or, with
`--app`, the desktop app on an X display, opened on the Signals view with four
catalog signals plotted in two panes (`plot_set` answering `applied` is also
the readiness probe: a capture started before the WebView listens leaves the
UI showing "stopped") — then starts a `sim` capture and, until the profile's
duration (`--minutes` overrides it):

- every 5 s samples the resident set of the target and all its descendants
  (the WebKit processes for the app) and CPU from `/proc`, the capture
  counters (`capture_status`: received, gaps, accumulator and kernel drops,
  malformed) and for the app `ui_stats` (fps, batches/s, `jsHeapBytes` where
  the WebView exposes `performance.memory`);
- once a minute reads `trace_stats` (ring frames), `signal_samples` for the
  four signals (incremental `after`) and a 200-row `trace_query`, as an agent
  would;
- every 30 s sends the next fault verb over the control channel (`stop_offer`
  / `resume_offer`, `drop_events`, `pause_node` / `resume_node`,
  `delay_events`, `clock_step`, `link_flap`, `reboot_node`), so SD, PTP and
  the rings churn.

The bundle (`--out`, default `$TMPDIR/radeau-soak/<profile>-<target>-<stamp>`)
holds `samples.csv` (rewritten every minute, so a crashed run keeps its
samples), `summary.json` (settings, ecu-netsim's final `scenario_status`, the
last `capture_status`, fault and RPC-error events, the verdict) and every
process's log. The verdict (`scripts/soak-verdict.mjs`, unit-tested in
`scripts/soak-verdict.test.mjs`) is a least-squares slope of resident memory
in MB (2^20 bytes):

| Gate | Window | Limit | Enforced |
|---|---|---|---|
| Run completed, no process exit | whole run | planned duration | always |
| Frame count rises at every sample | after the 30 s warm-up | 0 stalls | always |
| Resident-memory slope | after the warm-up | 80 MB/min | always |
| JS heap slope | after the warm-up | 40 MB/min | when the WebView reports it (WebView2; not WebKitGTK) |
| Resident-memory slope (PF-007) | last 7/8 of the run (the last 7 h of 8) | 5 MB/h headless, 20 MB/h app | `overnight` (or `--enforce-release`); advisory otherwise |

Exit 0 when every enforced gate passes, 1 otherwise, 2 when the harness
itself failed. The thresholds of PF-007 are a best guess made without the
owner (plan veto point): SRS §8 gives only the 80 MB/min CI slope.

### 9.1 Evidence (cloud, 2026-12-10, release radeau-headless and ecu-netsim, 4 shared cores)

Resident set in MB; slopes are least-squares fits from the harness's own
verdict code. Bundles (samples.csv, summary.json, logs, console) are in
`/mnt/project-files/soak/`. The machine was shared with another builder's
compiles and with the other runs listed here; CPU figures are the target's own.

| Run | Duration | Frames, stalls | Resident set (MB) at 5 / 10 / 30 / 60 min | Slope after warm-up | Slope over last 7/8 (PF-007, advisory) | Verdict |
|---|---|---|---|---|---|---|
| headless `hour`, before the fix | 3,600 s | 1,403,170, 0 | 62.9 / 70.6 / 96.0 / 97.5 | 0.77 MB/min | 30.85 MB/h | PASS (exit 0) |
| headless `hour`, after the fix | 3,600 s | 1,403,175, 0 | 58.9 / 61.4 / 62.7 / 64.8 | 0.21 MB/min | 3.86 MB/h (r² 0.95) | PASS (exit 0) |
| headless, no fault verbs (diagnostic) | 1,500 s | 596,005, 0 | 59.4 / 61.3 / — / — (61.9 at 25 min) | 0.85 MB/min | 2.21 MB/h; 0.86 MB/h after 15 min | PASS |
| headless, a verb every 10 s (diagnostic) | 1,500 s | 583,597, 0 | 57.1 / 59.2 / — / — (60.1 at 25 min) | 0.86 MB/min | 2.99 MB/h; 1.69 MB/h after 15 min | PASS |
| `--app`, debug build, Xvfb 1600×1000, Signals view, 4 signals in 2 panes | 1,500 s | 583,820, 0 | 1,090 / 1,292 / — / — (1,310 at 25 min; radeau 275 + WebKitWebProcess 1,019 + WebKitNetworkProcess 48 at 14 min) | 16.3 MB/min | 595.5 MB/h from 188 s; 1.45 MB/h over the last 10 min | PASS (exit 0) |

- **Leak found and fixed (AU-022 message statistics).** The message key
  included the gPTP sequence id (the classifier keeps it in `method` for the
  trace row), so every Sync, Follow_Up and Pdelay frame became a message of
  its own: 39,907 entries after 20 min, filling `MAX_MESSAGES` (65,536) at
  about 33 min — 34 MB of the 97.5 MB, and every message first seen after
  that went untracked. After the fix the same capture has 92 messages after
  20 min and the hour ends at 64.8 MB.
- **Residual growth.** After the fix the resident set still rises about
  4–5 MB/h over the second half hour (62.0 MB at 25 min, 64.8 MB at 60 min,
  in 1 MB steps). The 25-minute diagnostics with and without fault verbs do
  not separate it (0.9–1.7 MB/h after 15 min); allocator fragmentation under
  the 65,536-frame ring's variable payload sizes is a plausible cause but is
  not shown. It sits just under the 5 MB/h PF-007 limit, so the overnight run
  decides it.
- **App.** Growth stops once the Signals view's buffers fill (about 10 min);
  the last 10 min are flat (1.45 MB/h, r² 0.001). CPU 164 % mean (WebKit
  software rendering under Xvfb), fps mean 35.1, min 6.4. WebKitGTK exposes no
  `performance.memory`, so the JS heap gate is recorded as not measured; it
  is exercised only by the unit tests. A 25-minute debug run says nothing
  about the 20 MB/h release gate.
- **Found, not fixed.** A capture started through automation before the
  WebView has loaded leaves the UI showing "Start" (stopped) while the
  capture runs: `capture:state` is an event, not replayed, and the UI does
  not ask for the state at load. The harness waits for `plot_set` to answer
  `applied` first.
- **Not run:** the `overnight` profile (PF-007; needs a machine that stays
  up) and `--app` against a release build.
