/**
 * Geometry packing and buffer allocation policy for the GPU engine
 * (SRS_graphing §3.2–3.4, §3.7). Pure, so the policy is unit-tested without
 * a GL context.
 */
import tokensJson from "../../theme/tokens.json";

/** Floats per vertex: position (2), other endpoint (2), side sign (1). */
export const FLOATS_PER_VERTEX = 5;
/** Two triangles per segment (GR-007: thick lines are triangles). */
export const VERTS_PER_SEGMENT = 6;
export const FLOATS_PER_SEGMENT = FLOATS_PER_VERTEX * VERTS_PER_SEGMENT;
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
 * Writes the triangle geometry for samples [start, end) of one series into
 * `out`, X relative to `xOrigin` (keeps float32 precision over long
 * sessions). Segments with a non-finite endpoint are skipped: a gap breaks
 * the line. Returns the number of floats written. `out` must hold
 * (end - start) × FLOATS_PER_SEGMENT floats.
 */
export function packSegments(
  x: ArrayLike<number>,
  y: ArrayLike<number>,
  start: number,
  end: number,
  xOrigin: number,
  out: Float32Array,
): number {
  let o = 0;
  for (let i = start; i + 1 < end; i++) {
    const ax = (x[i] as number) - xOrigin;
    const ay = y[i] as number;
    const bx = (x[i + 1] as number) - xOrigin;
    const by = y[i + 1] as number;
    if (!Number.isFinite(ay) || !Number.isFinite(by) || !Number.isFinite(ax) || !Number.isFinite(bx)) {
      continue;
    }
    // Triangles [A+, A-, B+] and [B+, A-, B-]. The side sign of a B vertex is
    // stored negated because its "other" endpoint points the opposite way.
    o = vert(out, o, ax, ay, bx, by, 1);
    o = vert(out, o, ax, ay, bx, by, -1);
    o = vert(out, o, bx, by, ax, ay, -1);
    o = vert(out, o, bx, by, ax, ay, -1);
    o = vert(out, o, ax, ay, bx, by, -1);
    o = vert(out, o, bx, by, ax, ay, 1);
  }
  return o;
}

function vert(
  out: Float32Array,
  o: number,
  px: number,
  py: number,
  qx: number,
  qy: number,
  side: number,
): number {
  out[o] = px;
  out[o + 1] = py;
  out[o + 2] = qx;
  out[o + 3] = qy;
  out[o + 4] = side;
  return o + FLOATS_PER_VERTEX;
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
 * Writes one point vertex per captured sample in [start, end) into `out`
 * (GR-014), in the line vertex layout with the point as its own "other"
 * endpoint and a zero side, so the line shader projects it unchanged. Held
 * rows (mask 0) and gaps get no point. Returns the number of floats written;
 * `out` must hold (end - start) × FLOATS_PER_VERTEX floats.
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
    o = vert(out, o, px, y[i] as number, px, y[i] as number, 0);
  }
  return o;
}
