# SRS — Graphing

**Scope:** The chart subsystem — stack architecture, WebGL2 engine, Canvas2D
fallback, axis mathematics, interaction, autoscale, the live render loop,
multi-pane, and the FFT view. Behavior and structure only; pixels (colors,
strokes, paddings' visual tokens) are [SRS_visual_ui.md](SRS_visual_ui.md) §6.
Product context: [PRD.md](../PRD.md) §5. ID prefixes: `GR-`, `ZM-`, `AS-`,
`LM-`, `MG-`, `FF-`.

---

## 1. Chart stack

Four pieces, top down: **plot component** (owns data, viewport, render loop,
autoscale policy — the only piece that knows what a signal is), **chart host**
(selects/mounts a renderer, hosts the error boundary), **engine** (draws; owns no
policy, timers, or data), **overlays** (SVG axes; Canvas2D crosshair on its own
layer so cursor motion never redraws series). Layout math is renderer-neutral
pure functions shared by both engines.

Engine handle: `setData(data, resetScales?)`, `setViewport(viewport)`,
`getViewport()`, `setCursor(cursor|null)`, `screenToData`/`dataToScreen`,
`resize(w,h)`, `redraw()`, `getDiagnostics()`. Data is one aligned block: index 0
the monotonic X array, 1..N index-aligned Y arrays; non-finite Y is a gap (break
the line, never interpolate). Viewport `{xRange, yRange, yMode, isLive}`, ranges
`{min,max}|null`, `yMode ∈ {manual_locked, window_auto}`.

Renderer resolution: global override → persisted preference → GPU default with a
probe; runtime fallback on self-reported unavailability, error-boundary catch, or
preference broadcast. The boundary offers exactly three actions: retry, switch
engine, copy logs. Every transition emits the now-active renderer. Diagnostics:
500-entry structured ring exportable as one text blob + per-phase timings
(pack / upload / draw / overlay).

## 2. WebGL2 engine

- Vertex shader projects from a `uBounds` uniform (pan/zoom = one uniform write);
  `1e-9` span floor against NaN full-screen triangles; reject non-finite bounds.
  Clip via `gl.viewport` + `SCISSOR_TEST` on the plot rect; round bottom padding up.
- Geometry cache: per series one persistent GPU buffer + reusable staging array,
  interleaved (x,y). Visible window ± **15% guard band**, one extra sample per
  end; sampled signature (length, head, midpoint, last four values, ×6-decimals,
  X + visible Ys) plus an unconditional dirty flag for structural changes.
- Allocation: start 64 floats, double to fit, cap 50,000,000 floats/series,
  shrink only when packed > max(4×need, 4096) *and* need < half packed.
  `bufferData` only on byte-size change; `bufferSubData` with explicit length otherwise
  (per-frame same-size `bufferData` orphans allocations → gigabytes over hours).
- Sample markers (GR-014, GR-018): when on, a marker at every captured sample
  at every zoom level; diameter `clamp(10 − 3 × samplesPerPixel, 6, 9)` CSS px
  (at least three times the stroke); zero guard band for the density probe.
  At every size a marker is a 1.5 px ring in the series colour around a hole
  filled with the plot background (`--surface-canvas`), drawn over the line,
  so each sample breaks the line and stays its own circle on flat or held
  stretches and in dense views. (Filled dots of the line's colour fused into
  a thicker line; a ring the line shows through still read as a bar where
  rings overlap on a flat line, and its filled-dot form below 7 px brought
  the original defect back whenever samples were denser than 1.25 per px.)
  A row whose value is held from an earlier frame (zero-order hold) gets no
  marker. The GPU engine packs the points into a per-series point buffer next
  to the line buffer and draws each as an instanced quad of two triangles
  (GR-025: `gl.POINTS` drew nothing on some WebKitGTK GL stacks), shading ring
  and hole in the fragment shader from the quad's corner coordinates;
  the Canvas2D engine stamps anti-aliased rings into one pixel buffer per
  series (source-over, so a later ring covers the one it overlaps) and
  composites it once (per-sample arcs held a dense live pane at 3 fps in a
  software canvas), skipping a marker whose centre pixel is already stamped.
- Line through captured samples (GR-022, v0.1.71): a series' line joins its
  captured samples only. Rows of the shared time axis where it only holds
  its value (another signal's timestamps) are not vertices: drawn through
  them, the line bent at each of those rows, the bend looked like a sample
  without a marker once zoomed in, and a curve changed shape whenever a
  signal of another rate was plotted. Gaps (non-finite) stay vertices; the
  line ends at the signal's last sample. The feed (`widenToSamples`) reaches back and forward to
  each signal's nearest captured sample (at most 50,000 rows per side, not
  past a gap), and both engines draw from the anchor before the window to the
  anchor after it, so a view between two samples shows the segment joining
  them. `pack.ts` `lineKeeps` is the one rule both engines use.
- Interpolation (GR-023, v0.1.71): `ChartOptions.interpolation` is
  `linear` (default) or `step`. In step mode `packLine` adds a corner point
  (new sample's time, previous value) before each change of value, not
  across a gap; Canvas2D adds the same corner with one more `lineTo`. The
  GPU line buffer is repacked when the mode changes (it is part of the
  series signature).
- Compu scale texts (GR-024, v0.1.72): `valueLabels.ts` maps a plotted
  signal to its catalog `valueTable` / `bitfield` (cached per catalog model)
  and recovers the raw value as (physical − offset) / factor before the
  lookup, since the chart holds physical values. The readout is a CSS grid
  (`minmax(8ch, max-content)` for the name, `minmax(min-content,
  max-content)` per value column) in a `max-content` box, so the name column
  shrinks first; a text may also break after `_` (`<wbr>`); before, a `<table>` under `overflow: hidden` with a 200 px
  name cell cut the values on the right in a narrow pane. The Y axis keeps
  numeric ticks.
- `gl.getError` sampled every ~300 draws (never per frame — it drains the
  pipeline); ~50 consecutive errors or 3 consecutive draw exceptions → fallback.
- Context loss: cancel default, mark unavailable, drop cached handles, **zero
  recorded GPU allocation sizes**, reset counters; rebuild on restore; forced
  re-init at 10 s; 30 s `isContextLost` liveness watchdog; loss budget 3 cycles
  with 60 s stable-render decay; 3 init retries one frame apart; replace a
  poisoned canvas outright.
- **Thick lines are triangle strips from day one** (native line width clamps to
  1.0 on essentially every desktop driver): ~5 floats/vertex (position, offset
  normal, side sign), pixel-space half-width offset after projection, miters
  capped near 4× half-width, degenerates at gaps. *As built (v0.1.50):*
  instanced, 3 floats per sample (x, y, valid); each instance reads the four
  points P, A, B, C and draws the quad of A→B plus a bevel triangle at A that
  collapses to nothing under a miter (GR-020). Never ship a line renderer
  whose visual weight depends on a driver hint.

## 3. Fallback engine

Canvas2D (uPlot, wrapped) behind the identical handle (callers cannot tell which
engine is mounted). Three behaviors matter more than library choice: series
diffing (never remount on add/remove/hide/recolor), redundant-redraw guard
(epsilon 1e-9, null==null), reshaping fast path (pass-through when shapes match;
NaN-pad to preserve index alignment).

## 4. Axis mathematics

One provisional layout pass breaks the rect↔ticks circularity (nominal 88/48 px
paddings → provisional ticks → measure → final). Label width estimated
arithmetically (`len × fontSize × 0.58`). Edge rules: left
`max(60, ceil(20 + widestYLabel + title))`; right `clamp(ceil(widestXLabel×0.2),
12, 24)`; top 8; bottom `max(32, ceil(14 + xFont + title))`; small-pane (<140 px)
minimums 44/24; skip overlays below 32 px. Ticks: 1-2-5 ladder,
`min(8, floor(px/60))` targets (floor 2, ≥60 px/tick), epsilon on the upper
bound, 20-iteration hard stop, one centered tick for zero span. Exponential
notation at |v| ≥ 1e6 or 0 < |v| < 1e-3; else fixed with
`clamp(ceil(−log10(step))+1, 0, 6)` decimals, trailing zeros stripped.

## 5. Interaction

All math in **plot-rectangle coordinates**. Wheel ×0.85 in / ×1.15 out anchored
at the cursor (never window center); zoom modes X (default) / Y / XY;
middle-button or Shift+left drag pans from the drag-start viewport + total
delta (never accumulated increments); a plain left press measures (GR-015);
double-click = Fit All (X to data, Y to window-auto); window-level move/release
binding.

Measurement cursors (GR-015, GR-016): a left press sets cursor 1 at the nearest
row of the shared time axis; moving 3 px or more sets cursor 2 at the pointer,
kept at the release point; Escape clears both (not while a text field has the
focus). Cursors are stored as times, drawn in every pane as solid numbered
lines with the span between them shaded, and read out per pane: both times,
Δt, and for each visible signal its value at both cursors and the difference.
The value at a cursor is the column value at that row, which is the signal's
latest captured value at or before the cursor. A double-click (Fit All) drops
a lone cursor 1 its own presses set. Clamping: min X span 0.1 s, min Y span 1e-6; fixed order — substitute
data bounds for non-finite, expand sub-minimum spans about center, **translate**
out-of-bounds windows (never compress mid-drag), hard-clamp, re-check span.
A no-change gesture applies nothing and fires no callback (callbacks disable live
follow). Hover throttled in three stages: ~60 Hz DOM throttle, per-frame
coalescing, snapped-index dedup (skip the entire fan-out if the snapped index and
origin are unchanged). *As built (v0.1.61):* `src/graph/hover.ts` — the throttle
keeps slots on a 1000/60 ms grid with no early tolerance (each emission moves
the slot one interval on; a frame more than an interval late restarts the
grid), so a 144 Hz display alternates 2- and 3-frame gaps at ~60/s and never
puts 61 in a second; the dedup is `SnapDedup`.

## 6. Y autoscale

Window-auto (default) fits data inside the visible X window: binary-search the
window (never full history), skip hidden series and non-finite values, pad 10%
with **zero-snapping** (non-negative data never shows a negative axis region;
data crossing zero never snapped), flat signals get `max(|max|×0.10, 1.0)`
centered. Deadband: apply only when a bound moves > `max(0.05, 1% of span)`
against a magnitude scale covering span and bounds; Fit All / mode toggles /
resets / renderer switches bypass with a force flag. Single-entry memo keyed on a
composite signature. Manual-locked freezes Y (user zoom/entry); Fit All returns
to window-auto.

## 7. Live mode and render loop

Exactly one rAF loop per plot component; engines draw only inside handle calls.
Frame budget 16 ms, degrading to 33 ms once
`visiblePoints × seriesCount ≥ 200,000` (halve the rate, never the data).
Live off = loop body returns immediately; acquisition continues. Zoom/pan
auto-disables live follow; re-enabling snaps to newest preserving window width.
Push dedup on length + last timestamp + series count + 4-sample tail signature,
**with recorded skip reasons** (unchanged / no data / all hidden / live off).
Windowed fetch: live window (default 300 s, min 5 s) or explicit range + 15%
guard, clamped; one recovery path — an empty windowed result with live on and
signals assigned refetches unwindowed that tick (log ≤ 1/5 s). Throttles:
interaction bounds 250 ms; window-auto refit 120 ms or on data change; legend
10 Hz; hover ~60 Hz; spectrum 100 ms. **The loop reads refs, never framework
state**, and the loop-start effect excludes viewport state from its deps (both
halves required); interaction handlers write the ref first; the active renderer
identity stays a dependency.

## 8. Multi-pane

One or two stacked panes with a draggable divider; per-pane signal assignment,
Y axis/mode, legend; drag between panes; model the pane list as a general array;
collapsing **merges** assignments (dropping them is data loss). Persist layout /
assignments / colors / split on a 500 ms debounce gated behind restore-complete.
**One shared X range across panes** (the entire point of stacking); Y, live
follow, autoscale stay per-pane. Cursor sync through a small external
subscribe/snapshot store — origin tag + applying-guard flag against echo and
re-entrant loops; setter short-circuits on equal values; shared X range uses the
same publisher-tag discipline and clears live follow in receiving panes. Readout
isolation: only the time chip and value cells subscribe. One ring buffer per
signal shared across panes; pane data is a projection. CSV export of the visible
window (timestamp first, one column per visible signal, units in header) — the
visible window *is* the selection.

## 9. Frequency-domain view (FFT)

Reuses the same chart stack (X in Hz, Y in dB). Recompute on a fixed 100 ms timer
independent of the render loop, gated on tab visibility. Pipeline: sample-rate
estimate = 1 / median positive delta over ≤ 512 timestamps; zero-order-hold
resample onto N uniform samples ending at the newest timestamp (single advancing
index); Hann window; in-place radix-2 Cooley-Tukey over separate real/imaginary
f64 arrays; one-sided magnitudes scaled 1/N at DC and Nyquist, 2/N between,
floored at 1e-20 before `20·log10`. N selectable 256–4096 (clamped down to a
power of two, hard cap 65536 programmatically); display fs/N resolution and N/fs
span beside the selector. dB axis uses an **asymmetric hold**: expand instantly,
contract by exponential decay ~3%/s (`held = fit + (held − fit) × exp(−0.03·dt)`);
reset held range on transform-size / rate-mode / signal-set changes + manual
reset. Detachable picture-in-picture panel through a root-level portal
(geometry: [SRS_visual_ui.md](SRS_visual_ui.md) §5.1). **One compute module, one
result object, two thin mounts** — compute once, render twice.

## 9a. As built (v0.2.0-pre, December 2026)

What exists in code, and where it departs from the sections above.

**Data source (GR-009).** The Signals view plots signals defined by the loaded
service catalog (ARXML). `signal_samples` in `crates/radeau-engine/src/signals.rs` walks
the retained frame ring once per call, splits each UDP payload into all its
SOME/IP messages, and decodes the requested signals of matching events with
the allocation-free `radeau_catalog::decode_scaled`. Replies are columnar and
incremental (`after` cursor + ring `generation`; a cleared ring answers
`reset`). The scan holds the ring lock for at most 20,000 frames per call. The
UI store (`src/runtime/signalSeries.ts`) keeps one shared Float64 time axis
and one column per plotted signal, zero-order-holds missing values, polls at
100 ms only while the view is visible, and is bounded at 2,000,000 rows
(oldest eighth dropped at once). Adding or removing a signal refetches from
the oldest retained frame, so a newly added signal's history is bounded by
the core frame ring (65,536 frames).

**Engines.** `src/graph/engine/webgl2.ts` and `canvas2d.ts` implement one
handle over shared state in `base.ts`; layout is `src/graph/layout.ts`.
Thick lines are drawn instanced from 3 floats per sample, with mitred joins
capped at 4 × half-width and bevelled beyond (GR-020, v0.1.50; before, each
segment was its own quad and corners notched). A segment under 0.01 px on
screen (dense or held rows) has no reliable direction: it is drawn along +X
with square ends and no joins, never dropped, so a dense flat run stays a
continuous stroke. Context loss (GR-006, v0.1.50):
a restored context re-initialises on the same canvas; with no restore after
10 s the engine re-initialises on a new canvas inserted in the poisoned one's
place (the host's canvas is hidden, not removed, since React owns it); a
failed attempt is retried one frame later on a fresh canvas, three attempts
in all; the fourth loss within the budget, or three failed attempts, hands
the pane to Canvas2D. A loss is forgiven by stable rendering, not by the
clock (v0.1.51): the first successful draw 60 s or more after the last loss,
recovery, draw exception or forgiveness forgives one counted loss (before, a
fixed 60 s interval from mount did, so a loss just before a tick was
forgiven seconds after its recovery). Each step is in the
engine diagnostics, and `ui_stats.graph` counts engines, losses, recoveries
and fallbacks. A debug build loses every chart's context on Ctrl+Alt+Shift+L.
The Canvas2D engine is hand-written (no uPlot).

**Replay playhead (GR-021, v0.1.50).** `src/graph/playhead.ts`: while the
plot reads the recording that the replay has open (same path) and the replay
is playing or paused, each time pane draws a 1.5 px `accent-primary` line at
`replay:position` (seconds from the file's first frame, the plot's own X) on
its cursor layer, under the measurement and hover cursors; every position
event redraws it. Hidden when ended, outside the window, live or closed.

**Loop and policy.** `src/graph/ChartPane.tsx` runs the single rAF loop per
pane, reading refs and stores; the effect depends on the engine identity
only. Windowed feed and push dedup (LM-003, v0.1.51, `src/graph/feed.ts`):
the store holds history in the UI (the engine is the GPU/Canvas2D handle, so
the "fetch" of §7 is what the loop hands the handle). Each frame the pane
passes the handle only the shown window — the live window or the explicit
range — plus 15 % on each side and one row beyond each end; a view that
stays inside the last fed window (a pan, a live step) keeps that window, so
the fed rows stay within window + 30 % however much history the store holds.
A frame feeds only when that slice differs by row count, first and last time,
series count or a column's 4-sample tail, or the columns or styles changed;
otherwise it records why in the engine diagnostics: counters
`feed.skip.unchanged`, `feed.skip.no data`, `feed.skip.all hidden`,
`feed.skip.live off` (paused: the feed is frozen at the rows up to the
newest time when the pause began, `plotStore.pausedAt`, so a front trim of
the store does not unfreeze it), one ring entry per change of reason, and `feed.rows` /
`feed.historyRows` for the last feed. The one recovery path: a live window
holding no row (the source's clock ran backwards) feeds the whole history
that frame, logged at most once per 5 s. Hover (ZM-003, v0.1.61) is throttled to
~60 Hz on a slot grid, coalesced per animation frame and deduplicated by
snapped index (`src/graph/hover.ts`); before v0.1.61 the ~60 Hz stage was
missing and a 144 Hz display published the cursor up to 144 times a second.
The frame budget (LM-002) counts the rows inside the shown window times the
visible series. A recovered WebGL2 engine asks the pane for a redraw
(`onRecovered`) rather than drawing from the restore event (LM-001). A
render-loop exception keeps the failed engine's log for Copy logs, ending
with the fatal entry and its stack (GR-008).

**Paused state (VU-015, v0.1.51).** While the plot is paused each time pane
shows a 2 px `warning` rule along its top edge (as the Trace table does) and,
once it holds samples, a `Paused` tag at the top-left of the plot rectangle.

**Panes.** Up to two panes share one X range and the cursor through
`src/graph/plotState.ts`. Signals move between panes by dragging an explorer
or legend row; collapsing merges. A legend row is a move drag, so panes
answer it with a move effect (MG-005; before v0.1.25 the panes only offered
copy, which the browser refuses for a move-only drag, so the move never
happened). The signal list has word search (GR-011) and no-wrap rows
(GR-013); both side lists resize and keep their widths in the `ui` setting
`signals.panelWidths` (GR-010; localStorage before the settings file); the plotted list takes catalog drops
(GR-012). Pane layout persistence came with v0.1.42 (VU-040). The rule between the two panes is a resize grip
(MG-006, v0.1.49): pane 1's share is the `ui.signals.paneSplit` setting, clamped
to 15–85 % and 80 px a pane at layout. Each pane exports its visible window as
CSV (MG-004, v0.1.49) from `src/graph/plotExport.ts`; while paused the file
holds what the frozen chart shows (the window and rows up to the pause time),
never the rows received since; the automation method
`plot_export_csv` asks the view for the same file (`plot:export` →
`plot_export_write`). Not built yet: legend virtualization. The measured legend width (VU-011) gave way to the user-set width of GR-010.

**FFT view (v0.1.48, FF-001..FF-005).** One module, `src/graph/fft.ts`,
holds the pipeline, the dB hold and the store with the 100 ms timer; the
timer exists only while the FFT tab of the shown Signals view or the
detached panel is visible (and the plot's pause freezes it). Signals enter
the spectrum through the legend's spectrum toggle (off for a newly plotted
signal since v0.1.70, FF-006; kept in the plot store). Each signal's rate is estimated from its own
captured rows on the shared time axis (the GR-014 mask); auto rate takes the
**highest** of the signals' estimates so no signal aliases on the one
frequency axis, and every signal is resampled from the held column onto N
points ending at the newest row. Scaling is 1/N at DC and Nyquist and 2/N
between, on the windowed samples with **no window-gain correction**: a
bin-centred sine of amplitude A reads 20·log10(A/2) dB under Hann. The
window select offers Hann (default) and rectangular. The peak caption skips
DC's main lobe (2 bins under Hann). The fitted dB range is padded 3 dB, at
least 20 dB tall and at most 160 dB deep below the highest bin, then held
(expand at once, decay 3 %/s); N, rate mode, the manual rate, the signal set
and Reset Y reset the hold, the window does not. `src/graph/SpectrumChart.tsx`
is the thin mount (same engine handle and fallback as the time panes, 1.5 px
strokes); the tab and the picture-in-picture panel (`SpectrumView.tsx`,
portaled to `document.body`) both mount it over the one result. The panel's
geometry is the `ui.signals.fftPip` setting, clamped on load and on window
resize; its title bar never goes above the top edge. While it is open the
series store keeps polling when another view shows.

## 10. Requirements

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| GR-001 | Plot every sample in the visible window with no decimation, bucketing, stride sampling, or envelope reduction | Must | Verified | With 1,000,000 in-window samples, drawn vertex count equals in-window sample count; a single-sample spike renders at full amplitude at every zoom level containing it. Done (`engine/conformance.test.ts`, both engines over fake contexts): 1,000,000 in-window samples → 1,000,000 drawn line vertices; a one-sample spike of 1000 in 200,000 rows is drawn at 1000 at 200, 50, 10, 1 and 0.1 s windows (plan v0.1.61) |
| GR-002 | Data ownership, viewport policy, autoscale above the engine layer; one identical handle across engines | Must | Verified | One conformance suite passes unmodified against both engines; same plot rect and ticks within 1 px for identical input. Done: `engine/conformance.test.ts` runs one `describe.each` suite unmodified against WebGL2 (fake GL) and Canvas2D (fake 2D context): identical rect, ticks, viewport and coordinate mapping; locked Y kept, window-auto over the window, hidden series skipped |
| GR-003 | Default to GPU, fall back automatically when WebGL2 is unavailable or fails | Must | Verified | With WebGL2 disabled, a chart renders within 1 s of mount, no modal error, active-renderer event reports fallback. Done (`ChartPane.verify.test.tsx`): WebGL2 disabled → Canvas2D draws on the first frame (16.7 ms), no error panel or dialog, `onRenderer` reports `canvas2d`; a WebGL2 init failure and three draw failures both hand the pane to Canvas2D without the panel |
| GR-004 | Clip-space projection from a bounds uniform; clip to plot rect | Must | Verified | Viewport change with unchanged data → zero buffer uploads; no series pixel outside the rect at DPR 1.0/1.25/1.5/2.0. Done (`engine/conformance.test.ts`): pan, zoom in/out and the minimum span over unchanged data → zero `bufferData`/`bufferSubData`, one new `uBounds` each (inside the ±15 % guard band when the engine holds more history than the window); at DPR 1, 1.25, 1.5, 2 the only scissor box is the device plot rect, set before the draw, every pixel of it touching the CSS rect; Canvas2D clips to the same rect before any vertex |
| GR-005 | Reallocate only on size change; 50M-float cap/series; hysteresis shrink | Must | Verified | Over 1 h at 60 Hz, post-warm-up reallocations equal capacity changes and memory grows < 10%; above-cap requests refused with a logged error, no crash. Done (`engine/conformance.test.ts`): 216,000 frames (1 h at 60 Hz) of a 900–1,100-row live window: after the first minute reallocations = capacity changes of the policy, GPU bytes at the end < 1.1 × at warm-up, one upload per frame; a 16.7M-row series (> 50M floats) is refused with one `alloc` error entry, no throw, and the next series draws |
| GR-006 | Context-loss recovery ×3 then permanent fallback; 10 s forced re-init; 30 s watchdog | Must | Verified | Three forced losses each recover within 10 s; the fourth falls back; a silent loss detected within 30 s |
| GR-007 | Strokes wider than 1 px via triangle geometry | Must | Verified | A 3 px stroke measures 3 device px ± 1 on a driver clamping native width to 1.0. Done (`engine/conformance.test.ts`): a 3 px stroke sets `uHalf` = 1.5 × DPR and draws `TRIANGLES` only, never `lineWidth`/`LINES`; the shader's geometry (CPU mirror `segmentVertex`) spans 3 device px at DPR 1 and 6 at DPR 2. Geometry, not a pixel read-back from a real driver (plan v0.1.61) |
| GR-008 | Error boundary with retry / switch / log export | Must | Verified | Engine exception shows the panel, app stays interactive, export yields the last 500 entries including the fatal stack. Done (`ChartPane.verify.test.tsx`): a Canvas2D exception in the loop shows the panel with Retry / Switch engine / Copy logs; the store keeps answering and Retry redraws; Copy logs yields exactly 500 entries ending with `fatal [render]` and its stack (v0.1.61: the log was lost with the disposed engine and the loop logged no fatal entry) |
| ZM-001 | Wheel ×0.85/×1.15 on mode-selected axes, cursor-anchored, plot-rect coords | Must | Verified | One notch changes span within 0.1%; after 10 notches the value under the pointer stays within 1 px. Done (`viewport.test.ts`; `ChartPane.verify.test.tsx` through real wheel events): one notch ×0.85 / ×1.15 within 0.1 %; after 10 notches the value under the pointer is within 1 px |
| ZM-002 | Min spans 1 µs (X, 0.1 s before v0.1.75, ZM-004) / 1e-6 (Y); shift not compress at bounds; no-op gestures apply nothing | Must | Verified | Zoom-in halts at minimum; window width unchanged within 1e-9 when panning past the first sample; wheeling at the clamp keeps live follow. Done (`viewport.test.ts`, `ChartPane.verify.test.tsx`): zoom-in stops at 1 µs (Y 1e-6); panning past either end keeps the width within 1e-9; wheeling out at the data bounds keeps live follow and fires nothing; at the minimum span a notch is a no-op (v0.1.61: it used to creep the window toward the pointer) |
| ZM-003 | Hover: ~60 Hz throttle, frame coalescing, snapped-index dedup | Should | Verified | At 1 kHz synthetic input ≤ 60 emissions/s and ≤ 1/frame; no-index-change travel → zero notifications. Done (`hover.test.ts`, `ChartPane.verify.test.tsx`): 1 kHz input at 144 / 165 / 240 Hz → ≤ 60 per whole second, ~60/s, ≤ 1 per frame; in the pane 1 s of 1 kHz input at 144 Hz → ≤ 60 cursor publishes; travel inside one row → none (v0.1.61: the ~60 Hz stage was missing; only rAF coalescing existed) |
| ZM-004 | Microsecond zoom: the X window zooms down to 1 µs, and at that span the plot stays exact anywhere in a long session: WebGL2 stores X in float32 relative to the window centre and repacks once the window moves more than 1000 spans from it; Canvas2D cuts each segment to a band of 100,000 px round the plot along its own line (the samples either side of a µs window lie millions of px away); X tick labels stay fixed-point seconds down to nanosecond steps (`1234.5678905`, never exponential); cursor times and the CSV time column keep nanosecond digits when they have them; cursor differences read ns below 1 µs, µs with 3 decimals below 1 ms; a one-pixel pan of a µs window is a change (range tolerance shrinks with the span) (Constantin, 2026-12-17: the maximum zoom is not enough, he needs microseconds) | Must | Verified | Unit (`viewport.test.ts`, `layout.test.ts`, `measure.test.ts`): zoom stops at 1 µs; a 1 µs window at 1234.5678901 s gets distinct fixed-point tick labels; times `12.345678125 s`, deltas `+250 ns`; a 1 px pan of a 1 µs window at 3605 s is not equal. Conformance (`engine/conformance.test.ts`): a 1 kHz ramp starting 3600 s in, viewed through a 1 µs window: WebGL2 repacks, its float32 bounds span 1 µs within 1e-9 s and every packed sample reads back within 1 ns; Canvas2D draws nothing past the band and every vertex stays on the ramp. `ChartPane.verify.test.tsx`: 150 wheel notches stop at 1 µs, more are no-ops. App UI in Chromium (browser mode, synthetic data at 3601 s): a 37.25 µs request–response gap read by the cursors as +37.250 µs; 1 µs window on WebGL2 and Canvas2D. Desktop app on Linux (WebKitGTK, replay fixture): the wheel stops at a 1 µs window and both engines draw the same lines; Windows (WebView2) not checked |
| AS-001 | manual_locked and window_auto modes; explicit Y set switches to locked | Must | Verified | Locked bounds unchanged after 10,000 appends; Y zoom locks; Fit All restores auto. Done (`ChartPane.verify.test.tsx`): a Y wheel zoom turns autoscale off and the engine to `manual_locked`; its range is unchanged after each of 100 appends of 100 rows far outside it; Fit All returns to `window_auto` covering the new data |
| AS-002 | Window-auto scans only in-window samples via binary search, skipping hidden series | Must | Verified | Out-of-window outliers don't change the range; scan cost scales with visible samples. Done (`viewport.test.ts`): out-of-window ±1000 outliers ignored; at 10,000 and 1,000,000 rows of history a 5 s window reads ~500 Y values, X by binary search (≤ 2·log2 n reads), hidden series zero |
| AS-003 | 10% pad with zero-snapping; flat-signal span max(\|max\|×0.10, 1.0) | Must | Verified | Non-negative series never shows a bound below zero; constant series renders centered. Done (`viewport.test.ts`): non-negative series never below 0; a constant v gets span max(\|v\|×0.1, 1) centred on v unless zero-snapped |
| AS-004 | Deadband max(0.05, 1% of span) per bound | Must | Verified | Sub-1% drift → unchanged range and labels over 60 s. Done (`viewport.test.ts`): 3,600 fits (60 s at 60 Hz) with 0.8 % drift return the same range object and the same Y labels; a 5 % move refits |
| AS-005 | Window-auto fits the curve the engines draw in the window, not the rows in it: per visible series every line vertex inside the window (captured samples, GR-022) plus the curve where it crosses each window edge, from the segment between the last vertex before the edge and the first after it (interpolated for linear, the held value for sample and hold, GR-023); rows that only hold an earlier value count for nothing; a segment touching a gap adds nothing; nothing after a signal's last sample. The same fit in both engines (Constantin, 2026-12-16: zooming in between samples could make a slow signal disappear) | Must | Verified | Unit (`viewport.test.ts`): a slow signal with samples 0 at 0 s and 100 at 10 s on a shared axis with held rows every 1 s, window 4.5..5.5 s → 45..55 linear, 0 held (before: 0..0, the line off screen); a window holding no row → the segment's range; a gap ends a segment; nothing after the last sample; the memo refits on an interpolation change. Conformance (`engine/conformance.test.ts`, both engines): a 0.1 s window between two samples 10 s apart puts the drawn segment inside the engine's own Y range, linear and step. Running app: a slow signal zoomed in between two samples stays on screen on WebGL2 and Canvas2D |
| LM-001 | One rAF loop per plot; engines draw only in handle calls | Must | Verified | One callback per mounted plot; no draw outside handle calls. Done (`ChartPane.verify.test.tsx`, `webgl2.test.ts`): two mounted panes → exactly two frame callbacks per frame; no engine-canvas call outside a handle method over 30 streaming frames; a recovered WebGL2 engine (GR-006) under the pane asks for a redraw (`onRecovered`) instead of drawing from the restore event (v0.1.61) |
| LM-002 | 16 ms budget → 33 ms at 200k points×series; no chart work with live off | Must | Verified | Threshold crossing → 33 ± 2 ms with unchanged drawn count; live off → < 0.1 ms/frame, no gap on resume. Done (`ChartPane.verify.test.tsx`, 60 Hz frames): a live window crossing 200,000 shown rows × series goes from 16.7 ms to 33.3 ms between draws with every row drawn; paused, 600 frames cost 0.004 ms each with no engine call; resuming feeds every row received meanwhile, gap-free. The budget now counts rows inside the shown window × visible series, not the fed guard band (v0.1.61) |
| LM-003 | Push dedup by length/timestamp/count/tail; fetch window + 15% guard | Must | Verified | Static data → zero engine data calls over 600 frames with recorded reason; fetch ≈ window + 30% regardless of history |
| LM-004 | Loop inputs via refs; start effect independent of viewport | Must | Verified | 100 wheel notches during streaming → zero loop restarts, zero viewport reversions. Done (`ChartPane.verify.test.tsx`): 100 wheel notches during streaming → zero `cancelAnimationFrame` (no loop restart), the engine shows the wheel's range after every frame, one engine throughout |
| LM-005 | A user setting caps the frame rate of every render loop (plots and the frame-rate clock) at 30, 60 or 120 fps or leaves it unlimited, default 60, kept between starts (`radeau.ui.maxFps`); the cap holds its average on displays that are not a multiple of it (144, 165, 240 Hz) and tolerates timestamp jitter; while the display is within 10 % of the cap the gate stands aside and every animation frame draws; a late frame keeps the cadence's phase, so the frame after a hitch is not dropped; the backpressure credit loop (TR-002) is not capped; `ui_stats` reports the drawn `fps`, the raw `displayHz` and the `maxFps` in force | Must | Verified | Unit: simulated 60–240 Hz displays draw the cap ±2 %, 60 Hz with ±3 ms jitter drops no frame, a stall restarts the cadence without a burst, the monitor reads fps ≈ 60 and displayHz ≈ 144 on a 144 Hz clock; Running app (Chromium, vsync off, ~2,000–4,000 rAF/s): readout 30 / 60 / 120 at those caps, ~2,000 unlimited. Done: unit (`frameLimit.test.ts`, `frameRate.test.ts`) as listed; running app as recorded in plan v0.1.45 (Chromium, vsync off: readout 30/60/120 at those caps). Not yet on a physical > 60 Hz panel |
| MG-001 | ≤ 2 stacked panes, drag-and-drop assignment, one shared X range | Must | Verified | Cross-pane drag lossless; collapse merges; zoom updates all panes same frame. Done (`plotState.test.ts`; `ChartPane.verify.test.tsx`): a cross-pane move keeps the signal, collapse merges; a wheel zoom in pane 1 puts the same X range in both panes' engines in the same frame |
| MG-002 | Cursor sync via external store without echo | Must | Verified | Pane-A cursor appears in pane B within one frame; exactly one publish per gesture. Done (`plotState.test.ts`, `ChartPane.verify.test.tsx`): 20 hover events in one frame → one publish with origin pane-1, and pane 2 draws the dashed cursor in that frame; 30 frames of travel inside the row → no further publish |
| MG-003 | Cursor motion re-renders only chip and cells; one shared buffer per signal | Must | Verified | Chart/toolbar/list render counts unchanged across 100 moves; two-pane memory within 5% of one. Done (`SignalsView.verify.test.tsx`, `ChartPane.verify.test.tsx`): 100 cursor moves → zero SignalsView and ChartPane renders, DOM changes only in the time chip and the legend rows' value cells; both panes' fed arrays are views of the store's one buffer per signal (no per-pane copy, so two panes hold the same series memory as one) |
| MG-004 | Per-pane CSV export of the visible window with units: the Export button (Session cluster; split, a menu picks the pane) writes through the save dialog `time [s]` first (file-relative for a recording, session-relative live), then one `name [unit]` column per visible signal of the pane; one row per axis row in the shown X window where at least one of them was captured, cells empty where a signal only holds its value; `plot_export_csv {pane, path}` writes the same file for agents (plan v0.1.49) | Should | Verified | Row count = visible samples; header has one column per visible signal with unit. Unit (`plotExport.test.ts`): rows = captured samples in the window, held cells empty, hidden signals out, live window and shared range cut, quoting; cargo: `plot_export_csv` waits for the view's file, refuses a relative path, a missing pane, a view not started; headless -32004. Running app (5 s recording, two panes): pane 2 = 202 rows, equal to `signal_samples` rows carrying either signal; zoomed to ≈1.0–3.6 s, the button's file (104 rows) and `plot_export_csv`'s are byte-identical |
| MG-005 | With two panes, dragging a row of the plotted signals list onto the other pane moves the signal there (the pane accepts it as a move; a catalog drag stays a copy) (request 10) | Must | Verified | After the drop the signal is gone from pane 1, plotted in pane 2, and its row says pane 2. Done (`SignalsView.lists.test.tsx` MG-005, `signalLists.test.ts`): the move drop empties pane 1, plots in pane 2, and the row's `data-pane` reads 2 |
| MG-006 | In split view the 2 px rule between the panes is a resize grip (4 px hit area, `row-resize` cursor): dragging sets pane 1's share between 15 % and 85 % with each pane at least 80 px, double-click restores 50/50, arrow keys step 5 % when the grip has focus; the split is a `ui` setting under autosave (§4.3a) and comes back at start; collapsing to one pane keeps the saved split for the next split (plan v0.1.49) | Should | Verified | Unit: clamp, keyboard step, double-click reset, saved and restored through uiSettings; running app: drag the grip, restart, same split. Done (`signalsSettings.test.ts`, `SignalsView.lists.test.tsx`); running app (Xvfb): a mouse drag saved 0.286, ArrowDown 0.336, and after a restart the panes opened at 34 / 66 % |
| GR-009 | Plot decoded catalog signals: the core decodes the requested signals of every retained SOME/IP message (all messages of a datagram) into one columnar, incremental batch; the UI keeps one shared time axis with zero-order hold and resets on a new capture session | Must | Verified | Signals across two events decode with correct values and nulls; a second read returns only new frames; a ring cleared by a new session returns `reset`; an undefined signal is reported, never invented. Done: cargo `signals.rs` (`decodes_requested_signals_columnar_gr_009`, `incremental_cursor_and_session_reset_gr_009`, `several_messages_in_one_datagram_gr_009`, `no_catalog_returns_no_rows_but_advances_gr_009`) and `signalSeries.test.ts` (zero-order hold, reset, unknown signals) |
| GR-010 | The signal list and the plotted signals list each have a drag handle on their right edge, limited to 220–720 px and 180–560 px; arrow keys step 16 px, double-click restores the default; the widths are kept between starts (Constantin's request 3, 2026-12-05) | Must | Verified | Dragging the handle shows a long name in full; out-of-range widths clamp; after a restart both lists open at the saved widths; a corrupt saved value falls back to the defaults. Done (`SignalsView.lists.test.tsx`, `SignalsView.verify.test.tsx`, `signalLists.test.ts`): a pointer drag widens the list +260 px and clamps at 720, the width is saved on release, double-click restores 340, arrow keys step 16, saved widths come back at start, a corrupt value falls back |
| GR-011 | A search box above the signal list: a signal matches when its name contains every typed word, in any order, ignoring case; Escape or the clear button empties it; matching events open; above 500 matches only the first 500 rows render, with a note (request 6) | Must | Verified | Two words narrow 4,002 signals to 2; the header reads "n of N"; Escape restores the full list. Done (`signalLists.test.ts`, both SignalsView tests): 4,002 → 2 with two words, "2 of 3" header, Escape and the clear button empty it, a match opens its closed service and event, 600 matches render 500 rows with the note |
| GR-012 | The plotted signals list accepts a signal dragged from the signal list, highlights while the drag is over it, and plots the signal in the first pane (a signal already plotted stays where it is); it ignores its own rows; drops on a plot pane keep working (request 7) | Must | Verified | A drop on the list plots the signal; dragover of a plotted row is not accepted; a drop on a pane still assigns to that pane. Done (`SignalsView.lists.test.tsx`, `SignalsView.verify.test.tsx`): a drop on the list plots in pane 1 and highlights while over; a plotted row's dragover is refused; a catalog drop on pane 2 assigns there; a list drop of a signal already in pane 2 leaves it there |
| GR-013 | Signal list rows never wrap: id, event count and unit cells keep their width and the name is shortened with an ellipsis, full name on hover (request 14) | Must | Verified | At the default width every service, event and signal row is one line high, including names far longer than the list. Done (`SignalsView.verify.test.tsx`, computed styles in happy-dom): service, event and signal rows have a fixed 26/28 px height; names `nowrap` + `ellipsis` with the full name in `title`; id, count and unit cells `nowrap`, `flex-shrink: 0` |
| GR-014 | Sample markers: when the option is on, a dot at every captured sample in the window, in both engines, at every zoom level; none on rows that only hold an earlier value; none when the option is off | Must | Verified | Unit: diameter ≥ 4 px at any density; packed points = captured samples (held rows and gaps excluded, isolated sample included). Running app with traffic: dots visible zoomed in and fully zoomed out, gone when the option is off |
| GR-015 | Measurement cursors: a left press sets cursor 1, a drag sets cursor 2 at the release point, both snapped to the shared axis; Escape clears; pan (middle or Shift+left drag), wheel zoom, hover cursor and drops keep working | Must | Verified | Unit: press/drag/clear state and snapping. Running app: cursors set by a real mouse drag, cleared by Escape; pan, zoom, hover and a drop still work |
| GR-016 | Measurement readout per pane: time of both cursors, Δt, and each visible signal's value at both cursors with the difference, in the signal's unit | Must | Verified | Unit: Δt and values over a held two-signal axis. Running app: Δt and values equal the Trace's frame times and decoded values for a known signal |
| GR-017 | A recording is analysed whole: once a pcap/pcapng file is opened for replay (`replay_open`) or replays, the Signals view (and `signal_samples`) decodes the plotted signals from the file itself, start to end, in pages, without playing it and whatever the frame ring retains; times are seconds since the file's first frame, as in the replay. Re-opening the same file keeps the plot; another file or a capture from any other source resets it (the ring is used again). The Signals view names the source (`Recording <file> · whole file`, `Reading <file>…`, `Capture`) | Must | Verified | Unit: a 70,001-frame file (more than the 65,536-frame ring) gives every row in two pages, first at 0 s, last at its true time; polling at the end returns nothing; same file keeps, other file resets, live source falls back to the ring; a cursor mid-file resumes there. Running app: a 225.44 s, 71,010-frame recording opened and not played plots VehicleSpeed over 0–225 s (22,545 samples read in 0.34 s) |
| GR-018 | Sample markers stand out from their own line and from each other at every density: a marker is a ring (1.5 px stroke) in the series colour around a hole of plot background, drawn over the line, so the line breaks at each sample; diameter 9 px sparse down to 6 px dense, in both engines. Before, a filled dot of the line's own colour only thickened the line, so samples could not be told apart (reported 2026-12-06) | Must | Verified | Unit: diameter bounds; a hole wider than the 2 px stroke at every size, the densest included. Running app: a flat signal and a sine over a whole 5 s file, zoomed in, and a 45 s dense live view show every sample as a separate ring on WebGL2 and Canvas2D; none with the option off |
| GR-019 | GR-017 holds for files RadEAU did not write: a Wireshark capture (SLL, SLL2, raw IP, VLAN, several interfaces, nanosecond, gzip; CP-038..040) opened and not played shows its catalog signals in the Signals view and through `signal_samples` | Must | Verified | Wireshark fixtures of ecu-netsim traffic: the samples of one signal equal those from the Ethernet original |
| GR-020 | Thick-line segments meet in mitred joins: the shared vertex of two segments is offset along the miter direction, capped at 4 × half-width (bevel beyond the cap), in the WebGL2 packer; a gap (NaN or held-row break) ends the strip with no join; Canvas2D keeps `lineJoin = miter`, `miterLimit = 4`, so both engines draw the same corner (plan v0.1.50) | Should | Verified | Unit (`pack.test.ts`): a 90° turn yields a miter vertex at √2 × half-width, a 170° turn is bevelled at the cap, a gap yields no join; running app at 6 px stroke (test setting): no notch at a sawtooth's corners on both engines |
| GR-021 | Replay playhead: while the Signals view shows a recording whole (GR-017, GR-019) and that file replays or is paused mid-file, every pane draws a vertical playhead line at the replay position (1.5 px solid `accent-primary`, full plot height, clipped to the plot box) following `replay:position`; a seek moves it within one frame; it is not drawn outside the X window, for a live source, or when the file is closed; it never moves the X window by itself (plan v0.1.50) | Should | Verified | Unit: position→pixel mapping, hidden outside the window and for live sources; running app: open the 5 s fixture, play at 1×, line advances with the time bar, seek to the middle moves it |
| GR-022 | Each signal is drawn from its own captured timestamps and values only: a row of the shared time axis where it only holds an earlier value (another plotted signal's timestamp) is never a vertex, so adding, removing or hiding another signal does not change its curve, no plateau or intermediate vertex appears that the signal did not capture, every bend has a sample marker, a gap still breaks the line, uneven timing and missing samples stay visible, the line ends at the signal's last sample, and a view between two samples draws the segment joining them; WebGL2 and Canvas2D draw the same vertices. Decoding and timestamps are unchanged (Constantin, 2026-12-15: samples without markers when zoomed in; artificial intermediate points with signals of different rates) | Must | Verified | Unit (`pack.test.ts`): packed vertices = captured rows, held rows skipped also at the newest row, a slice of held rows framed by the samples on each side. Conformance (`engine/conformance.test.ts`, both engines): 1,000 rows captured on every other row draw 500 vertices; a window inside one held row draws the segment between its samples; a 10 Hz signal draws the same vertices alone and on a shared axis with a 7 Hz signal, linear and step; WebGL2 and Canvas2D vertices equal. Feed (`feed.test.ts`): a 2 s window between a slow signal's samples 20 s apart feeds both samples. Running app: NearestRange (radar) with ExposureTime (camera) zoomed in: straight line through the markers, no staircase, on WebGL2 and Canvas2D |
| GR-023 | Interpolation between consecutive captured samples: linear (default) joins them directly; sample and hold keeps the previous value until the next sample and steps vertically there; a gap is never bridged; markers only at captured samples in both modes; the Signals toolbar's Sample and hold toggle switches every pane and is saved with the plot options (`ui.signals.plotOptions.interpolation`) | Must | Verified | Unit: step packing adds one corner per change of value and none across a gap or for an unchanged value; an unknown saved value parses as linear. Conformance: both engines draw the same vertices in either mode, and a signal's step curve is the same alone or with a 7 Hz signal. Running app: the toggle on a replayed file shows steps on WebGL2 and Canvas2D, off returns to linear, and the choice comes back after a restart |
| GR-025 | The WebGL2 engine draws every sample marker (GR-014) as an instanced quad of two triangles around the sample, its ring and hole shaded in the fragment shader from the quad's corner coordinates, never as a `gl.POINTS` primitive (some WebKitGTK GL stacks on Linux draw no points, so every marker was invisible); same diameters, ring width and look as GR-014/GR-018, one draw call per series (Constantin, 2026-12-16) | Must | Verified | Conformance (`engine/conformance.test.ts`): markers on → one `drawArraysInstanced(TRIANGLES, 0, 6, n)` per series with n = captured samples, no `drawArrays(POINTS)`; the quad template after the line template covers the 2 × 2 corner square. Running app (WebKitGTK, software GL): rings at every sample on WebGL2 match Canvas2D |
| GR-024 | Compu scale texts on the graph: a plotted signal whose catalog compu method has text entries (TEXTTABLE, SCALE_LINEAR_AND_TEXTTABLE, BITFIELD_TEXTTABLE) shows, wherever the graph shows its value, the text beside the number (`Drive (3)`; matching bitfield entries joined with ` \| `), looked up from the raw value behind the physical one; a value with no entry stays a number. The measurement readout (GR-016) sizes to its content: value columns keep their full width (wrapping at spaces only when the pane is narrower than the box) and a long signal name gives way first with an ellipsis (down to 8 characters), and a compu scale text may break after `_`; the legend shows the texts too (how: GR-026, v0.1.77, which replaced the one-line legend cells and the 24-line name tooltip of v0.1.72) (Constantin, 2026-12-15: the cursor pop-up was too small to show the compu scale value; a way to see compu scale values) | Must | Verified | Unit (`valueLabels.test.ts`): table lookup, raw value recovered through factor and offset (raw 255 of 0.5 × raw − 40 = 87.5 → `Invalid`), non-integer and out-of-table values stay numbers, bitfield flags joined, tooltip lines cut at the limit, cache per catalog model. Render (`MeasureReadout.labels.test.tsx`): readout cells read `Drive (3)` / `9` / `12.25 m/s`, the box is `max-content` with the name column ellipsized. Running app: a catalog with a TEXTTABLE signal over live ecu-netsim traffic, the readout and legend show the texts in full in a narrow pane |
| GR-026 | Long compu scales readable: a signal with a compu scale has a list button on its legend row and on its signal list row that opens the compu scale panel, a popover that stays open until dismissed (click outside or Escape), up to 640 px wide and 70 % of the window high, scrolling: every entry (no cut before 2,000 rows) as value (physical, or mask/value for a bitfield) and text, long texts wrapped; a filter keeps the entries whose text or value contains every typed word, ignoring case (Escape empties it first); the entry of the live value is marked and scrolled into view on opening, the entry at the cursor marked too. The legend shows a value's number alone on its line, never cut, and the live and cursor texts on a line of their own under it, wrapping over the row width; clicking that line opens the panel. The legend name's tooltip says how many entries there are and how to open them (Constantin, 2026-12-17: compu methods too long to see, even on hover) | Must | Verified | Unit (`valueLabels.test.ts`): rows with physical and raw values, bitfield rows, word filter, the rows a value lands on. Render (`MeasureReadout.labels.test.tsx`): numbers whole and unshrinkable, texts on their own wrapping line, no line or button without a compu scale; the list button opens the panel with every entry, the cursor's row marked, the filter narrows it; the text line opens it; the signal list button opens it. Running app: a 256-entry TEXTTABLE over live ecu-netsim traffic, panel opened from the legend and the signal list, scrolled and filtered |
| FF-001 | Reuse the chart stack; 100 ms recompute gated on visibility | Must | Verified | Same engine handle; hidden tab executes zero transforms over 60 s |
| FF-002 | Median-delta fs over ≤ 512 stamps; ZOH resample; Hann; radix-2; N 256–4096 pow2, cap 65536 | Must | Verified | 100 Hz stream with a 5 s gap → fs within 1%; 50 Hz sine at 1 kHz, N=1024 → peak within one bin; non-pow2 clamps down |
| FF-003 | One-sided scaling 1/N (DC, Nyquist), 2/N elsewhere; 1e-20 floor | Must | Verified | Peak within 0.5 dB of documented scaling; all-zero input finite near −400 dB, no NaN/∞ |
| FF-004 | Expand instantly, contract ~3%/s exponential decay | Must | Verified | Step reflected within one update; 95% of gap closed in ~100 s after source removal; no oscillation |
| FF-005 | Detached panel via root portal, persisted clamped geometry, one compute module | Must | Verified | View switches don't destroy the panel; off-screen positions clamp on load; both views read one result |
| FF-006 | Spectrum off by default: a newly plotted or restored signal starts with its spectrum off; only the user's toggle turns it on; a move between panes keeps the choice | Must | Verified | Plotting two signals leaves the FFT list empty; a moved signal keeps its toggle; a replaced layout turns no new signal on |
