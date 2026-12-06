/**
 * Geometry packing and buffer allocation policy for the GPU engine
 * (SRS_graphing §3.2–3.4, §3.7). Pure, so the policy is unit-tested without
 * a GL context.
 */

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
 * Marker diameter in CSS px for a density (§3.5, GR-014): 10 px when sparse,
 * shrinking to 5 px, and never zero — a marker is drawn at every captured
 * sample at every zoom level, always wider than the 2 px stroke.
 */
export function markerDiameter(samplesPerPx: number): number {
  if (!Number.isFinite(samplesPerPx)) return 5;
  return Math.min(10, Math.max(5, 12 - 4 * samplesPerPx));
}

/** Ring stroke in CSS px (GR-018). */
export const MARKER_RING_PX = 1.75;

/**
 * GR-018: inner radius of a marker as a fraction of its outer radius. A
 * marker is a ring around the sample, so it stands out from a line of the
 * same colour (a filled dot of that colour only thickens the line, which is
 * what made the samples hard to see). Below 7 px there is no room for a
 * hole and the marker is a filled dot.
 */
export function markerInnerFraction(diameter: number): number {
  if (!(diameter >= 7)) return 0;
  return Math.max(0, 1 - (2 * MARKER_RING_PX) / diameter);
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
