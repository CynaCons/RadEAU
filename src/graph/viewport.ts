/**
 * Viewport policy: interaction math (SRS_graphing §6, ZM-001/002), Y
 * autoscale (§7, AS-001..005) and the binary searches over the monotonic X
 * array that both need. Pure functions — the plot component owns the state.
 */
import type { Range } from "./layout";
import { lineKeeps } from "./engine/pack";
import type { Interpolation } from "./engine/types";

export type YMode = "manual_locked" | "window_auto";

export interface Viewport {
  readonly xRange: Range | null;
  readonly yRange: Range | null;
  readonly yMode: YMode;
  readonly isLive: boolean;
}

export const ZOOM_IN = 0.85;
export const ZOOM_OUT = 1.15;
/** ZM-002/ZM-004: one microsecond, so single-µs timing can be read. */
export const MIN_X_SPAN = 1e-6;
export const MIN_Y_SPAN = 1e-6;
const EPS = 1e-9;

export function rangesEqual(a: Range | null, b: Range | null, eps?: number): boolean {
  if (a === null || b === null) return a === b;
  // ZM-004: a one-pixel pan of a microsecond window moves it ~1e-9 s, so the
  // tolerance shrinks with the span below a millisecond.
  if (eps === undefined) eps = Math.min(EPS, Math.max(1e-15, Math.min(a.max - a.min, b.max - b.min) * 1e-6));
  return Math.abs(a.min - b.min) <= eps && Math.abs(a.max - b.max) <= eps;
}

// ── Search over the monotonic X array ───────────────────────────────────────

/** First index in [0, len) whose value is >= v (len when none). */
export function lowerBound(x: ArrayLike<number>, len: number, v: number): number {
  let lo = 0;
  let hi = len;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if ((x[mid] as number) < v) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

/** First index in [0, len) whose value is > v (len when none). */
export function upperBound(x: ArrayLike<number>, len: number, v: number): number {
  let lo = 0;
  let hi = len;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if ((x[mid] as number) <= v) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

/** Index of the sample nearest to v, or -1 for an empty array. */
export function nearestIndex(x: ArrayLike<number>, len: number, v: number): number {
  if (len <= 0) return -1;
  const i = lowerBound(x, len, v);
  if (i <= 0) return 0;
  if (i >= len) return len - 1;
  return v - (x[i - 1] as number) <= (x[i] as number) - v ? i - 1 : i;
}

/**
 * Index span [start, end) covering `range` widened by `guard` × span on
 * each side, plus one sample per end so entering and leaving segments draw.
 */
export function windowSlice(
  x: ArrayLike<number>,
  len: number,
  range: Range,
  guard: number,
): { start: number; end: number } {
  const pad = (range.max - range.min) * guard;
  const start = Math.max(0, lowerBound(x, len, range.min - pad) - 1);
  const end = Math.min(len, upperBound(x, len, range.max + pad) + 1);
  return { start, end: Math.max(start, end) };
}

// ── Interaction ─────────────────────────────────────────────────────────────

/** Zoom `r` by factor `k` anchored at fraction `f` across it. */
export function zoomRange(r: Range, f: number, k: number): Range {
  const anchor = r.min + f * (r.max - r.min);
  const span = (r.max - r.min) * k;
  const min = anchor - f * span;
  return { min, max: min + span };
}

/** Pan from the range captured at drag start by a fraction of its span. */
export function panRange(start: Range, deltaFraction: number): Range {
  const d = (start.max - start.min) * deltaFraction;
  return { min: start.min - d, max: start.max - d };
}

/** Expand a degenerate range about its centre (applied before clamping). */
export function normalizeRange(r: Range, minSpan: number): Range {
  const span = r.max - r.min;
  if (span > minSpan) return r;
  const c = (r.min + r.max) / 2;
  const s = Math.max(minSpan, span, Math.max(Math.abs(c) * 0.2, 1));
  return { min: c - s / 2, max: c + s / 2 };
}

/**
 * Clamp pipeline in its fixed order (ZM-002): substitute bounds for
 * non-finite input, expand a sub-minimum span, translate (never compress) an
 * out-of-bounds window back inside, hard-clamp the endpoints, re-check span.
 */
export function clampRange(r: Range, bounds: Range | null, minSpan: number): Range {
  let { min, max } = r;
  if (!Number.isFinite(min) || !Number.isFinite(max)) {
    if (bounds === null) return r;
    min = bounds.min;
    max = bounds.max;
  }
  if (max < min) [min, max] = [max, min];
  const expand = () => {
    if (max - min < minSpan) {
      const c = (min + max) / 2;
      min = c - minSpan / 2;
      max = c + minSpan / 2;
    }
  };
  expand();
  if (bounds !== null && bounds.max > bounds.min) {
    const span = max - min;
    if (min < bounds.min) {
      min = bounds.min;
      max = min + span;
    }
    if (max > bounds.max) {
      max = bounds.max;
      min = max - span;
    }
    min = Math.max(min, bounds.min);
    max = Math.min(max, bounds.max);
    expand();
  }
  return { min, max };
}

// ── Autoscale ───────────────────────────────────────────────────────────────

/**
 * Raw min/max of the visible curves inside `xRange` (AS-002, AS-005): what
 * the engines draw there, not the rows that happen to fall in it. Per series
 * that is every line vertex inside the window (`lineKeeps`: captured samples
 * when `marks` has the series' mask) plus the curve where it crosses each
 * window edge, read off the segment from the last vertex before the edge to
 * the first after it: the interpolated value for a linear line, the held
 * value under sample and hold (GR-023). Held rows (mask 0) only repeat an
 * earlier value and are not on a linear line, so they are not counted.
 * Zoomed in between two samples of a slow signal, the window holds no
 * vertex at all and the range comes from the two edge crossings alone; it
 * used to come from held rows, put the drawn segment out of range and the
 * signal vanished. A segment touching a gap is not drawn and adds nothing.
 */
export function scanY(
  x: ArrayLike<number>,
  ys: readonly (ArrayLike<number> | null)[],
  len: number,
  xRange: Range,
  visible: readonly boolean[],
  marks?: readonly (ArrayLike<number> | null)[] | null,
  interpolation: Interpolation = "linear",
): Range | null {
  const start = lowerBound(x, len, xRange.min);
  const end = upperBound(x, len, xRange.max);
  const step = interpolation === "step";
  let min = Infinity;
  let max = -Infinity;
  const take = (v: number) => {
    if (!Number.isFinite(v)) return;
    if (v < min) min = v;
    if (v > max) max = v;
  };
  for (let s = 0; s < ys.length; s++) {
    const y = ys[s];
    if (!y || visible[s] === false) continue;
    const n = Math.min(len, y.length);
    const mask = marks?.[s] ?? null;
    const keeps = (i: number) => lineKeeps(y, mask, i, n);
    // The curve at `at` on the segment a→b (vertex indices; -1 or n: none).
    const edge = (a: number, b: number, at: number) => {
      if (a < 0 || b >= n || a === b) return;
      const ya = y[a] as number;
      const yb = y[b] as number;
      if (!Number.isFinite(ya) || !Number.isFinite(yb)) return;
      if (step) {
        take(ya);
        return;
      }
      const xa = x[a] as number;
      const xb = x[b] as number;
      const t = xb > xa ? Math.min(1, Math.max(0, (at - xa) / (xb - xa))) : 0;
      take(ya + (yb - ya) * t);
    };
    let left = Math.min(start, n) - 1;
    while (left >= 0 && !keeps(left)) left--;
    let first = -1;
    let last = -1;
    const stop = Math.min(end, n);
    for (let i = start; i < stop; i++) {
      if (!keeps(i)) continue;
      take(y[i] as number);
      if (first < 0) first = i;
      last = i;
    }
    let right = stop;
    while (right < n && !keeps(right)) right++;
    edge(left, first >= 0 ? first : right, xRange.min);
    edge(last >= 0 ? last : left, right, xRange.max);
  }
  return min <= max ? { min, max } : null;
}

/** 10% pad with zero-snapping; flat signals get max(|max|×0.1, 1) (AS-003). */
export function padY(raw: Range): Range {
  const span = raw.max - raw.min;
  if (span <= Math.max(Math.abs(raw.max), Math.abs(raw.min), 1) * 1e-12) {
    const half = Math.max(Math.abs(raw.max) * 0.1, 1) / 2;
    const c = (raw.min + raw.max) / 2;
    let lo = c - half;
    let hi = c + half;
    if (raw.min >= 0 && lo < 0) {
      hi -= lo;
      lo = 0;
    }
    if (raw.max <= 0 && hi > 0 && raw.min < 0) {
      lo -= hi;
      hi = 0;
    }
    return { min: lo, max: hi };
  }
  let min = raw.min - span * 0.1;
  let max = raw.max + span * 0.1;
  if (raw.min >= 0 && min < 0) min = 0;
  if (raw.max <= 0 && max > 0) max = 0;
  return { min, max };
}

/** Whether `next` differs from `prev` by more than the deadband (AS-004). */
export function exceedsDeadband(prev: Range | null, next: Range): boolean {
  if (prev === null) return true;
  const scale = Math.max(
    Math.abs(prev.max - prev.min),
    Math.abs(next.max - next.min),
    Math.abs(prev.min),
    Math.abs(prev.max),
    Math.abs(next.min),
    Math.abs(next.max),
    1,
  );
  const band = Math.max(0.05, 0.01 * scale);
  return Math.abs(next.min - prev.min) > band || Math.abs(next.max - prev.max) > band;
}

/**
 * Window-auto Y with a single-entry memo keyed on what can change the answer
 * (AS-002 / §7 memoize). `force` bypasses the deadband (Fit All, mode toggles,
 * resets, renderer switches).
 */
export class WindowAutoscaler {
  private key = "";
  private applied: Range | null = null;

  reset(): void {
    this.key = "";
    this.applied = null;
  }

  current(): Range | null {
    return this.applied;
  }

  fit(
    x: ArrayLike<number>,
    ys: readonly (ArrayLike<number> | null)[],
    len: number,
    xRange: Range,
    visible: readonly boolean[],
    force = false,
    marks?: readonly (ArrayLike<number> | null)[] | null,
    interpolation: Interpolation = "linear",
  ): Range | null {
    const tail = len > 0 ? ys.map((y) => (y ? (y[len - 1] as number) : NaN)).join(",") : "";
    const key = `${visible.join("")}|${len}|${len > 0 ? x[0] : ""}|${len > 0 ? x[len - 1] : ""}|${xRange.min}|${xRange.max}|${tail}|${ys.length}|${interpolation}|${marks ? marks.length : "-"}`;
    if (!force && key === this.key) return this.applied;
    this.key = key;
    const raw = scanY(x, ys, len, xRange, visible, marks, interpolation);
    if (raw === null) return this.applied;
    const next = padY(raw);
    if (force || exceedsDeadband(this.applied, next)) this.applied = next;
    return this.applied;
  }
}

/**
 * The X window a pane shows (MG-001: every pane shares it): live follow
 * shows the last `windowS` seconds, otherwise the shared range clamped to
 * the data, or all the data. Null with no rows. The chart draws this and
 * the CSV export (MG-004) cuts it.
 */
export function shownXRange(
  x: ArrayLike<number>,
  len: number,
  live: boolean,
  windowS: number,
  shared: Range | null,
): Range | null {
  if (len <= 0) return null;
  const first = x[0] as number;
  const last = x[len - 1] as number;
  const bounds = { min: first, max: Math.max(last, first + MIN_X_SPAN) };
  if (live) return normalizeRange({ min: Math.max(first, last - windowS), max: last }, MIN_X_SPAN);
  return clampRange(shared ?? bounds, bounds, MIN_X_SPAN);
}
