/**
 * What a pane's render loop hands its engine each frame (LM-003,
 * SRS_graphing §7).
 *
 * Push dedup: a frame passes new data to the engine only when the windowed
 * slice it would pass differs from the last one by row count, first and last
 * time, series count or the 4-sample tail of any column, or when the series
 * structure or styles changed. Every other frame records why it skipped —
 * `unchanged`, `no data`, `all hidden` or `live off` (the plot is paused) —
 * as an engine diagnostics counter (`feed.skip.<reason>`), and the ring gets
 * one entry each time the reason changes.
 *
 * Windowed fetch: the engine is fed the shown window — the live window
 * (default 300 s, minimum 5 s) or the explicit range — plus a 15 % guard on
 * each side and one row beyond each end, never the whole history. A pan that
 * stays inside the guarded window feeds nothing new. One recovery path: a
 * shown window holding no row while live follow is on and signals are
 * assigned (the source's clock ran backwards) feeds the whole history that
 * frame, logged at most once every 5 s.
 *
 * While paused the feed is frozen at the rows up to the newest time it had
 * when the pause began (`pausedAt`, or the newest time at its first paused
 * frame); the store keeps filling behind it, and a front trim of the store
 * does not unfreeze it.
 */
import type { ChartData, SeriesStyle } from "./engine/types";
import type { DiagLevel } from "./engine/diagnostics";
import type { Range } from "./layout";
import { lowerBound, shownXRange, upperBound } from "./viewport";

/** Guard on each side of the shown window, as a share of its span. */
export const FEED_GUARD = 0.15;
/** The recovery path logs at most once per this many ms. */
export const RECOVERY_LOG_MS = 5_000;
/** Tail samples per column compared by the push dedup. */
const TAIL = 4;

export type SkipReason = "unchanged" | "no data" | "all hidden" | "live off";

/** The series store as the feed reads it (`signalSeries`). */
export interface FeedSource {
  readonly x: Float64Array;
  readonly length: number;
  /** Bumped when columns are added, dropped, reset, trimmed or reallocated. */
  readonly structure: number;
  column(id: string): Float64Array | null;
  sampled(id: string): Uint8Array | null;
}

/** Where the decisions are recorded: the mounted engine's diagnostics. */
export interface FeedSink {
  count(name: string, by?: number): void;
  gauge(name: string, value: number): void;
  note(level: DiagLevel, context: string, message: string): void;
}

export interface FeedInput {
  readonly ids: readonly string[];
  /** Colour and visibility per id; read only when the frame feeds. */
  readonly series: () => readonly SeriesStyle[];
  /** Changes whenever a colour, visibility or the id list changes. */
  readonly styleKey: string;
  readonly allHidden: boolean;
  readonly paused: boolean;
  /** The newest axis time when the pause began (plotStore.pausedAt), if recorded. */
  readonly pausedAt?: number | null;
  readonly live: boolean;
  readonly windowS: number;
  /** The explicit (shared) X range while live follow is off. */
  readonly shared: Range | null;
  /** Clock for the recovery log's rate limit, in ms. */
  readonly now: number;
}

export interface FeedStep {
  /** New data for the engine this frame, or null (see `skip`). */
  readonly data: ChartData | null;
  /** Why the frame fed nothing; null when it fed. */
  readonly skip: SkipReason | null;
  /** The X range the pane shows. */
  readonly view: Range | null;
  /** Rows of history the view was computed over (frozen while paused). */
  readonly rows: number;
  /** The columns or their styles changed: bypass autoscale memos. */
  readonly structural: boolean;
  /** The last data fed (this frame's or an earlier one's). */
  readonly current: ChartData | null;
}

function guarded(view: Range): Range {
  const g = (view.max - view.min) * FEED_GUARD;
  return { min: view.min - g, max: view.max + g };
}

export class PaneFeed {
  private structure = -1;
  private styleKey: string | null = null;
  private frozenAt: number | null = null;
  private fetched: Range | null = null;
  /** Signature of the last fed slice: i0, n, first t, last t, series count, tails. */
  private sig: number[] = [];
  private scratch: number[] = [];
  private lastSkip: SkipReason | null = null;
  private lastRecoveryLog = -Infinity;
  private current: ChartData | null = null;

  next(src: FeedSource, input: FeedInput, sink: FeedSink): FeedStep {
    const structural = src.structure !== this.structure || input.styleKey !== this.styleKey;
    const x = src.x;
    if (!input.paused) this.frozenAt = null;
    else if (input.pausedAt !== undefined && input.pausedAt !== null) this.frozenAt = input.pausedAt;
    else if (this.frozenAt === null) this.frozenAt = src.length > 0 ? (x[src.length - 1] as number) : -Infinity;
    const rows = input.paused ? frozenRows(x, src.length, this.frozenAt) : src.length;
    const view = shownXRange(x, rows, input.live, input.windowS, input.shared);

    let i0 = 0;
    let i1 = rows;
    let want: Range | null = null;
    if (view !== null) {
      // A view still inside the last fed window keeps that window: a pan or
      // a live step within the guard re-slices nothing.
      const inside =
        this.fetched !== null && !structural && view.min >= this.fetched.min && view.max <= this.fetched.max;
      want = inside && this.fetched !== null ? this.fetched : guarded(view);
      i0 = Math.max(0, lowerBound(x, rows, want.min) - 1);
      i1 = Math.min(rows, upperBound(x, rows, want.max) + 1);
      const shown = upperBound(x, rows, view.max) - lowerBound(x, rows, view.min);
      if (shown <= 0 && rows > 0 && input.live && input.ids.length > 0) {
        // The one recovery path: an empty window while following live data.
        i0 = 0;
        i1 = rows;
        if (input.now - this.lastRecoveryLog >= RECOVERY_LOG_MS) {
          this.lastRecoveryLog = input.now;
          sink.note("warn", "feed", "empty live window: fed the whole history");
        }
        sink.count("feed.recoveries");
      } else {
        // GR-022: the line runs through captured samples only, so the slice
        // reaches back and forward to each signal's nearest captured sample.
        const span = widenToSamples(src, input.ids, i0, i1, rows);
        i0 = span.i0;
        i1 = span.i1;
      }
    }
    const n = Math.max(0, i1 - i0);

    const s = this.scratch;
    s.length = 0;
    s.push(i0, n, n > 0 ? (x[i0] as number) : NaN, n > 0 ? (x[i1 - 1] as number) : NaN, input.ids.length);
    for (const id of input.ids) {
      const col = src.column(id);
      for (let k = TAIL; k >= 1; k--) {
        const r = i1 - k;
        s.push(col !== null && r >= i0 && r < col.length ? (col[r] as number) : NaN);
      }
    }
    const left = view !== null && this.fetched !== null && (view.min < this.fetched.min || view.max > this.fetched.max);
    const changed = structural || left || !sameSignature(s, this.sig);

    let skip: SkipReason | null = null;
    if (!changed) {
      skip =
        rows === 0 || input.ids.length === 0
          ? "no data"
          : input.paused && src.length > rows
            ? "live off"
            : input.allHidden
              ? "all hidden"
              : "unchanged";
    } else if (!structural && input.allHidden && rows > 0) {
      skip = "all hidden"; // nothing would be drawn: keep what the engine has
    }

    if (skip !== null) {
      sink.count(`feed.skip.${skip}`);
      if (skip !== this.lastSkip) sink.note("info", "feed", `skip: ${skip}`);
      this.lastSkip = skip;
      this.structure = src.structure;
      this.styleKey = input.styleKey;
      return { data: null, skip, view, rows, structural, current: this.current };
    }

    const moved = this.sig.length === 0 || this.sig[0] !== i0;
    this.sig = s.slice();
    this.fetched = want;
    this.structure = src.structure;
    this.styleKey = input.styleKey;
    this.lastSkip = null;
    const data: ChartData = {
      x: x.subarray(i0, i1),
      length: n,
      ys: input.ids.map((id) => src.column(id)?.subarray(i0, i1) ?? null),
      marks: input.ids.map((id) => src.sampled(id)?.subarray(i0, i1) ?? null),
      series: input.series(),
      dirty: structural || moved,
    };
    this.current = data;
    sink.count("feed.data");
    sink.gauge("feed.rows", n);
    sink.gauge("feed.historyRows", src.length);
    return { data, skip: null, view, rows, structural, current: data };
  }
}

/** Rows scanned per side and signal for the nearest captured sample (GR-022). */
export const SAMPLE_SCAN_ROWS = 50_000;

/**
 * Widens [i0, i1) so it starts at or before each signal's last captured
 * sample at or before row i0 and ends after its first captured sample at or
 * after row i1 - 1 (GR-022): a slow signal's line then enters and leaves the
 * window on its real slope, not from a held row. A side with no captured
 * sample within SAMPLE_SCAN_ROWS rows, or none at all, stays as it was;
 * the backward scan also stops at a gap (before the signal's first sample).
 * Runs every frame, before the push dedup, so it is bounded.
 */
export function widenToSamples(
  src: FeedSource,
  ids: readonly string[],
  i0: number,
  i1: number,
  rows: number,
): { i0: number; i1: number } {
  let lo = i0;
  let hi = i1;
  if (i1 <= i0) return { i0, i1 };
  for (const id of ids) {
    const mask = src.sampled(id);
    const col = src.column(id);
    if (mask === null || col === null) continue;
    const stopLo = Math.max(0, i0 - SAMPLE_SCAN_ROWS);
    for (let r = i0; r >= stopLo; r--) {
      if (!Number.isFinite(col[r])) break;
      if ((mask[r] as number) !== 0) {
        lo = Math.min(lo, r);
        break;
      }
    }
    const stopHi = Math.min(rows - 1, i1 - 1 + SAMPLE_SCAN_ROWS);
    for (let r = i1 - 1; r <= stopHi; r++) {
      if ((mask[r] as number) !== 0) {
        hi = Math.max(hi, r + 1);
        break;
      }
    }
  }
  return { i0: lo, i1: hi };
}

/** Rows shown while paused: those up to the newest time at the pause. */
export function frozenRows(x: ArrayLike<number>, len: number, at: number | null): number {
  return at === null ? len : upperBound(x, len, at);
}

function sameSignature(a: readonly number[], b: readonly number[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (!Object.is(a[i], b[i])) return false;
  return true;
}
