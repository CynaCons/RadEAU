/**
 * Geometry packing and buffer allocation policy for the GPU engine
 * (SRS_graphing §3.2–3.4, §3.7). Pure, so the policy is unit-tested without
 * a GL context.
 */
import tokensJson from "../../theme/tokens.json";

/**
 * Floats per packed point: x relative to the slice origin, y, and a valid
 * flag (1 = finite sample, 0 = gap). The line is drawn instanced: instance i
 * reads four consecutive points P, A, B, C as per-instance attributes (stride
 * one point), draws segment A→B and the join at A (GR-007, GR-020). Markers
 * use the same point layout (GR-014).
 */
export const FLOATS_PER_POINT = 3;
/**
 * Vertices of one segment instance: the quad (two triangles, GR-007) and the
 * join triangle at its start A, degenerate under a miter (GR-020).
 */
export const VERTS_PER_SEGMENT = 9;
/** Miter cap in half-widths (GR-020; Canvas2D `miterLimit = 4`). */
export const MITER_LIMIT = 4;
/**
 * The 9-vertex template every segment instance is drawn from, three floats
 * per vertex: end (0 = at A, 1 = at B), side (+1 left of travel, -1 right,
 * 0 centre), role (0 quad, 1 join corner of the previous segment at A, 2 join
 * corner of this segment at A). The join triangle takes the outer side of the
 * turn in the shader; its side value only says centre (0) or corner (1).
 */
export const LINE_TEMPLATE: Float32Array = Float32Array.from([
  // Quad: [A+, A-, B+] and [B+, A-, B-].
  0, 1, 0, 0, -1, 0, 1, 1, 0,
  1, 1, 0, 0, -1, 0, 1, -1, 0,
  // Join at A: centre, previous segment's corner, this segment's corner.
  0, 0, 1, 0, 1, 1, 0, 1, 2,
]);
/**
 * Vertices of one sample marker instance (GR-014): a square of two
 * triangles around the sample, shaded as a ring in the fragment shader. Not
 * a point primitive: some WebKitGTK GL stacks draw no `gl.POINTS` at all, so
 * every marker was invisible there.
 */
export const VERTS_PER_MARKER = 6;
/**
 * The marker quad, three floats per vertex like LINE_TEMPLATE: corner x and
 * y in units of the marker radius (-1 or +1), third float unused. Stored
 * after LINE_TEMPLATE in the same GPU buffer.
 */
export const MARKER_TEMPLATE: Float32Array = Float32Array.from([
  -1, -1, 0, 1, -1, 0, 1, 1, 0,
  -1, -1, 0, 1, 1, 0, -1, 1, 0,
]);
/** ±15% of the window span on each side (§3.2). */
export const GUARD_BAND = 0.15;
/** About 200 MB of float32 per series (GR-005). */
export const MAX_FLOATS = 50_000_000;
const START_FLOATS = 64;

/**
 * Capacity in floats for `need`, starting from `current`. Grows by doubling
 * from 64; shrinks only when current > max(4 × need, 4096) and need < half of
 * it, so a count near a boundary cannot oscillate. Returns null above the cap.
 */
export function nextCapacity(current: number, need: number): number | null {
  if (need > MAX_FLOATS) return null;
  if (current >= need) {
    const shrink = current > Math.max(4 * need, 4096) && need < current / 2;
    if (!shrink) return current;
  }
  let cap = START_FLOATS;
  while (cap < need) cap *= 2;
  return Math.min(cap, MAX_FLOATS);
}

/**
 * Sampled signature (§3.2): length, head, midpoint and last four values of X
 * and every visible Y, six decimals each. Deliberately not collision-free.
 */
export function sampledSignature(
  x: ArrayLike<number>,
  ys: readonly (ArrayLike<number> | null)[],
  visible: readonly boolean[],
  len: number,
): string {
  const parts: string[] = [String(len)];
  const sample = (a: ArrayLike<number>) => {
    if (len <= 0) return;
    const idx = [0, len >> 1, len - 4, len - 3, len - 2, len - 1];
    for (const i of idx) if (i >= 0) parts.push((a[i] as number).toFixed(6));
  };
  sample(x);
  ys.forEach((y, s) => {
    parts.push(visible[s] === false ? "h" : y ? "y" : "n");
    if (y && visible[s] !== false) sample(y);
  });
  return parts.join(",");
}

/**
 * Whether row `i` of a series is a vertex of its line (GR-014, GR-022). Rows
 * of the shared time axis that only hold the series' earlier value (mask 0)
 * are not: drawing through them put a bend in the line at another signal's
 * timestamp, a corner that looked like a sample without a marker, and the
 * curve changed whenever another signal was plotted. Kept: every captured
 * sample, every gap (non-finite) and the frame indices -1 and `len`; a held
 * row is never a vertex, so the line ends at the signal's last sample.
 * Without a mask every row is a vertex.
 */
export function lineKeeps(
  y: ArrayLike<number>,
  mask: ArrayLike<number> | null | undefined,
  i: number,
  len: number,
): boolean {
  if (i < 0 || i >= len || !mask) return true;
  return (mask[i] as number) !== 0 || !Number.isFinite(y[i]);
}

/**
 * Writes the line points for samples [start, end) of one series into `out`
 * (FLOATS_PER_POINT each), X relative to `xOrigin` (keeps float32 precision
 * over long sessions), reaching to the neighbour vertex on each side so the
 * first and last segment join correctly (GR-020). With a captured-sample mask, held rows are skipped and the frame
 * is the nearest captured sample outside the slice (`lineKeeps`, GR-022). A
 * non-finite sample is written as a gap point: segments touching it are not
 * drawn and no join crosses it. The segments from the anchor before the
 * slice to the anchor after it are drawn; one more vertex beyond each anchor
 * (or a gap point at the array's ends) frames the joins. Returns the number
 * of floats written; `out` must hold `lineCapacity(end - start, step)`
 * floats. With `step` (GR-023) each change of value gets a corner point at
 * the new sample's time and the old value. Draw `segmentCount(floats)`
 * instances.
 */
export function packLine(
  x: ArrayLike<number>,
  y: ArrayLike<number>,
  start: number,
  end: number,
  xOrigin: number,
  out: Float32Array,
  mask: ArrayLike<number> | null = null,
  step = false,
): number {
  const len = Math.min(x.length, y.length);
  let o = 0;
  let lastX = NaN;
  let lastY = NaN;
  let left = start - 1;
  while (!lineKeeps(y, mask, left, len)) left--;
  let right = end;
  while (!lineKeeps(y, mask, right, len)) right++;
  const emit = (i: number) => {
    const inside = i >= 0 && i < len;
    const px = inside ? (x[i] as number) - xOrigin : NaN;
    const py = inside ? (y[i] as number) : NaN;
    // A repeat of the previous point (rows of other signals at the same
    // instant, held values) is a zero-length segment: on the GPU its
    // direction is rounding noise and would twist the neighbours' joins.
    if (px === lastX && py === lastY) return;
    // GR-023 sample and hold: the previous value runs to this sample's time,
    // then a vertical step to the new value.
    // Two samples at one instant already make a vertical segment: a corner
    // there would repeat the previous point, and a zero-length segment's
    // direction is rounding noise that removes the step on the GPU.
    if (step && py !== lastY && px !== lastX && Number.isFinite(lastY) && Number.isFinite(py) && Number.isFinite(lastX)) {
      o = point(out, o, px, lastY);
    }
    lastX = px;
    lastY = py;
    o = point(out, o, px, py);
  };
  // An instance draws A→B of its four points P, A, B, C, so the line's
  // first and last points are frames only (joins). The anchors themselves
  // are drawn: a view between two samples, with no sample inside the slice,
  // still shows the segment joining them.
  if (left >= 0) {
    let frame = left - 1;
    while (!lineKeeps(y, mask, frame, len)) frame--;
    emit(frame);
  }
  emit(left);
  for (let i = start; i < end; i++) if (lineKeeps(y, mask, i, len)) emit(i);
  emit(right);
  if (right < len) {
    let frame = right + 1;
    while (!lineKeeps(y, mask, frame, len)) frame++;
    emit(frame);
  }
  return segmentCount(o) > 0 ? o : 0;
}

/** Floats `packLine` may write for a slice of `rows` rows (GR-022, GR-023). */
export function lineCapacity(rows: number, step: boolean): number {
  const points = Math.max(0, rows) + 4;
  return (step ? 2 * points : points) * FLOATS_PER_POINT;
}

/** Segment instances drawn for the floats `packLine` wrote. */
export function segmentCount(floats: number): number {
  return Math.max(0, floats / FLOATS_PER_POINT - 3);
}

function point(out: Float32Array, o: number, px: number, py: number): number {
  const ok = Number.isFinite(px) && Number.isFinite(py);
  out[o] = ok ? px : 0;
  out[o + 1] = ok ? py : 0;
  out[o + 2] = ok ? 1 : 0;
  return o + FLOATS_PER_POINT;
}

// ── CPU mirror of the line vertex shader (webgl2.ts VERT). The shader works
// in screen pixels; these functions take screen-pixel points so the join
// geometry is unit-tested without a GL context. Keep both in step.

export interface Vec2 {
  readonly x: number;
  readonly y: number;
}

/** A packed point as the shader sees it, already in screen pixels. */
export interface LinePoint extends Vec2 {
  readonly valid: boolean;
}

/**
 * Screen segments shorter than this (px) have no reliable direction on the
 * GPU (rounding of the projection): such a segment is drawn along +X with
 * square ends (a dense or held run must stay a continuous stroke) and makes
 * no join with its neighbours.
 */
export const MIN_SEGMENT_PX = 0.01;

const ZERO: Vec2 = { x: 0, y: 0 };
const perp = (v: Vec2): Vec2 => ({ x: -v.y, y: v.x });
const unit = (v: Vec2): Vec2 => {
  const l = Math.hypot(v.x, v.y);
  return l > MIN_SEGMENT_PX ? { x: v.x / l, y: v.y / l } : ZERO;
};
const sub = (a: Vec2, b: Vec2): Vec2 => ({ x: a.x - b.x, y: a.y - b.y });
const isZero = (v: Vec2): boolean => v.x === 0 && v.y === 0;

/**
 * Left-side corner offset where a segment with left normal `n` meets its
 * neighbour with left normal `m` (GR-020): along the miter (the bisector of
 * the normals) at half/cos, or the segment's own normal (a bevel corner)
 * when that would exceed MITER_LIMIT half-widths or there is no join.
 */
export function cornerOffset(n: Vec2, m: Vec2, joined: boolean, half: number): Vec2 {
  if (!joined) return { x: n.x * half, y: n.y * half };
  const s = { x: n.x + m.x, y: n.y + m.y };
  const ls = Math.hypot(s.x, s.y);
  if (ls < 1e-6) return { x: n.x * half, y: n.y * half };
  const mit = { x: s.x / ls, y: s.y / ls };
  const k = mit.x * n.x + mit.y * n.y;
  if (k < 1 / MITER_LIMIT) return { x: n.x * half, y: n.y * half };
  return { x: (mit.x * half) / k, y: (mit.y * half) / k };
}

/**
 * Screen position of template vertex `v` (0..8) of the segment instance
 * (P, A, B, C) at half-width `half` px, or null when the instance is not
 * drawn (A or B is a gap). Mirrors the shader exactly.
 */
export function segmentVertex(
  p: LinePoint,
  a: LinePoint,
  b: LinePoint,
  c: LinePoint,
  v: number,
  half: number,
): Vec2 | null {
  if (!a.valid || !b.valid) return null;
  const atB = (LINE_TEMPLATE[v * 3] as number) > 0.5;
  const side = LINE_TEMPLATE[v * 3 + 1] as number;
  const role = LINE_TEMPLATE[v * 3 + 2] as number;
  const u = unit(sub(b, a));
  // Too short for a direction: drawn along +X, square ends, no joins.
  const tiny = isZero(u);
  const t1 = tiny ? { x: 1, y: 0 } : u;
  const n1 = perp(t1);
  const e = atB ? b : a;
  const tn = atB ? unit(sub(c, b)) : unit(sub(a, p));
  const joined = !tiny && (atB ? c.valid : p.valid) && !isZero(tn);
  const nn = perp(tn);
  let off: Vec2;
  if (role < 0.5) {
    const k = cornerOffset(n1, nn, joined, half);
    off = { x: k.x * side, y: k.y * side };
  } else if (!joined) {
    off = ZERO;
  } else {
    // tn is the previous segment's direction t0 here (role > 0 is at A).
    const turn = tn.x * t1.y - tn.y * t1.x;
    const outer = (turn > 0 ? -1 : 1) * Math.abs(side);
    const k = role < 1.5 ? cornerOffset(nn, n1, true, half) : cornerOffset(n1, nn, true, half);
    off = { x: k.x * outer, y: k.y * outer };
  }
  return { x: e.x + off.x, y: e.y + off.y };
}

/**
 * Marker diameter in CSS px for a density (§3.5, GR-014, GR-018): 9 px when
 * sparse, shrinking to 6 px, and never zero. A marker is a ring
 * (MARKER_RING_PX wide, in the series colour) around a hole filled with the
 * plot background, drawn over the line, at every size: each sample breaks
 * the line and stays its own circle, also on flat or held stretches and in
 * dense views, where a filled dot of the line's colour only thickens it.
 */
export function markerDiameter(samplesPerPx: number): number {
  if (!Number.isFinite(samplesPerPx)) return 6;
  return Math.min(9, Math.max(6, 10 - 3 * samplesPerPx));
}

/** Hole colour of a sample marker when the pane gives none: the plot background token. */
export const DEFAULT_MARKER_FILL: string = (tokensJson.color as Record<string, string>)["surface-canvas"] ?? "";

/** Ring width of a sample marker in CSS px (GR-018). */
export const MARKER_RING_PX = 1.5;

/**
 * GR-018: hole radius over outer radius for a marker of diameter `d` (any
 * unit, the ring scaled the same), clamped so a hole always remains.
 */
export function markerHoleRatio(d: number, ring: number): number {
  if (!(d > 0)) return 0;
  return Math.max(0.2, Math.min(0.8, (d - 2 * ring) / d));
}

/** Whether row `i` is a captured sample: finite, and set in the mask if any. */
export function isSample(y: ArrayLike<number>, mask: ArrayLike<number> | null | undefined, i: number): boolean {
  const v = y[i] as number;
  if (!Number.isFinite(v)) return false;
  return !mask || (mask[i] as number) !== 0;
}

/**
 * Writes one point per captured sample in [start, end) into `out` (GR-014),
 * in the line point layout (x, y, valid = 1). Held rows (mask 0) and gaps get
 * no point. Returns the number of floats written; `out` must hold
 * (end - start) × FLOATS_PER_POINT floats.
 */
export function packMarkers(
  x: ArrayLike<number>,
  y: ArrayLike<number>,
  mask: ArrayLike<number> | null | undefined,
  start: number,
  end: number,
  xOrigin: number,
  out: Float32Array,
): number {
  let o = 0;
  for (let i = start; i < end; i++) {
    if (!isSample(y, mask, i)) continue;
    const px = (x[i] as number) - xOrigin;
    if (!Number.isFinite(px)) continue;
    o = point(out, o, px, y[i] as number);
  }
  return o;
}
