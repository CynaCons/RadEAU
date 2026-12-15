import { describe, expect, it } from "vitest";
import {
  cornerOffset,
  FLOATS_PER_POINT,
  isSample,
  lineCapacity,
  lineKeeps,
  markerDiameter,
  markerHoleRatio,
  MARKER_RING_PX,
  MAX_FLOATS,
  nextCapacity,
  MIN_SEGMENT_PX,
  MITER_LIMIT,
  packLine,
  packMarkers,
  sampledSignature,
  segmentCount,
  segmentVertex,
  VERTS_PER_SEGMENT,
  type LinePoint,
  type Vec2,
} from "./pack";

describe("allocation policy (GR-005)", () => {
  it("starts at 64 and doubles", () => {
    expect(nextCapacity(0, 1)).toBe(64);
    expect(nextCapacity(64, 65)).toBe(128);
    expect(nextCapacity(128, 1000)).toBe(1024);
  });
  it("keeps capacity near a boundary (hysteresis) and shrinks only well below it", () => {
    expect(nextCapacity(1024, 600)).toBe(1024);
    expect(nextCapacity(1024, 100)).toBe(1024); // 1024 ≤ max(400, 4096)
    expect(nextCapacity(65536, 1000)).toBe(1024);
    expect(nextCapacity(65536, 20000)).toBe(65536);
  });
  it("refuses requests above the 50M-float cap", () => {
    expect(nextCapacity(64, MAX_FLOATS + 1)).toBeNull();
    expect(nextCapacity(64, MAX_FLOATS)).toBe(MAX_FLOATS);
  });
});

describe("line packing (GR-001, GR-007)", () => {
  it("packs every in-window sample, no decimation, framed by gap points at the array ends", () => {
    const n = 1000;
    const x = Float64Array.from({ length: n }, (_, i) => 100 + i);
    const y = Float64Array.from({ length: n }, (_, i) => (i === 500 ? 1e6 : 0));
    const out = new Float32Array((n + 2) * FLOATS_PER_POINT);
    const floats = packLine(x, y, 0, n, 100, out);
    expect(floats).toBe((n + 2) * FLOATS_PER_POINT);
    expect(segmentCount(floats)).toBe(n - 1);
    // Frame points: gaps (valid 0) before the first and after the last sample.
    expect(out[2]).toBe(0);
    expect(out[floats - 1]).toBe(0);
    // X is stored relative to the origin; the spike survives at full amplitude.
    expect(out[3]).toBe(0);
    expect(out[5]).toBe(1);
    let max = 0;
    for (let i = 1; i < floats; i += FLOATS_PER_POINT) max = Math.max(max, out[i] as number);
    expect(max).toBe(1e6);
  });
  it("frames a slice with its real neighbours so the slice edges join", () => {
    const x = [0, 1, 2, 3, 4, 5];
    const y = [0, 1, 0, 1, 0, 1];
    const out = new Float32Array(6 * FLOATS_PER_POINT);
    expect(packLine(x, y, 2, 4, 2, out)).toBe(6 * FLOATS_PER_POINT);
    // Points 0..5 relative to x[2], all valid: segments 1→2, 2→3, 3→4 are
    // drawn, 0 and 5 frame the joins.
    expect(Array.from(out.subarray(0, 18))).toEqual([-2, 0, 1, -1, 1, 1, 0, 0, 1, 1, 1, 1, 2, 0, 1, 3, 1, 1]);
    expect(segmentCount(6 * FLOATS_PER_POINT)).toBe(3);
  });
  it("writes a non-finite sample as a gap point that breaks the line", () => {
    const x = Float64Array.from([0, 1, 2, 3]);
    const y = Float64Array.from([1, NaN, 2, 3]);
    const out = new Float32Array(6 * FLOATS_PER_POINT);
    const floats = packLine(x, y, 0, 4, 0, out);
    const pts = points(out, floats);
    // Segments 0→1 and 1→2 touch the gap: not drawn. Segment 2→3 is.
    expect(drawn(pts, 0)).toBe(false);
    expect(drawn(pts, 1)).toBe(false);
    expect(drawn(pts, 2)).toBe(true);
  });
  it("GR-022: with a mask the line skips held rows, so no bend falls between markers", () => {
    // Rows 1, 3, 5, 7, 9 belong to another signal: this one only holds there.
    const x = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9];
    const y = [0, 0, 10, 10, 0, 0, 10, 10, 0, 0];
    const mask = [1, 0, 1, 0, 1, 0, 1, 0, 1, 0];
    const out = new Float32Array(lineCapacity(10, false));
    const pts = points(out, packLine(x, y, 0, 10, 0, out, mask));
    // Frame gap, the captured rows only (the line ends at the last sample,
    // not at the other signal's newer row), frame gap.
    expect(pts.map((p) => (p.valid ? p.x : null))).toEqual([null, 0, 2, 4, 6, 8, null]);
    // Without the mask every row is a vertex (the old drawing).
    expect(points(out, packLine(x, y, 0, 10, 0, out)).filter((p) => p.valid)).toHaveLength(10);
  });
  it("GR-022: a slice framed by held rows reaches out to the nearest captured samples", () => {
    const x = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9];
    const y = [0, 0, 0, 10, 10, 10, 10, 20, 20, 20];
    const mask = [1, 0, 0, 1, 0, 0, 0, 1, 0, 0];
    const out = new Float32Array(lineCapacity(10, false));
    // Slice [4, 6) holds only held rows: the segment 3→7 joining the
    // samples on each side is still drawn, framed by row 0 and the end gap.
    const floats = packLine(x, y, 4, 6, 0, out, mask);
    expect(points(out, floats).map((p) => (p.valid ? p.x : null))).toEqual([0, 3, 7, null]);
    expect(segmentCount(floats)).toBe(1);
    // Zoomed to a single held row, the segment is drawn all the same.
    const one = packLine(x, y, 5, 6, 0, out, mask);
    expect(points(out, one).map((p) => (p.valid ? p.x : null))).toEqual([0, 3, 7, null]);
  });
  it("GR-022: captured samples, gaps and the frame indices are vertices; held rows never", () => {
    const y = [5, 5, NaN, NaN, 1, 1];
    const mask = [1, 0, 0, 0, 1, 0];
    expect([-1, 0, 1, 2, 3, 4, 5, 6].map((i) => lineKeeps(y, mask, i, 6))).toEqual([
      true,
      true,
      false,
      true,
      true,
      true,
      false,
      true,
    ]);
    expect(lineKeeps(y, null, 1, 6)).toBe(true);
  });
  it("GR-023: sample and hold keeps the value to the next sample, then steps vertically", () => {
    const x = [0, 1, 2, 3, 4];
    const y = [0, 0, 10, 10, 4];
    const mask = [1, 0, 1, 0, 1];
    const out = new Float32Array(lineCapacity(5, true));
    const pts = points(out, packLine(x, y, 0, 5, 0, out, mask, true)).filter((p) => p.valid);
    expect(pts.map((p) => [p.x, p.y])).toEqual([
      [0, 0],
      [2, 0],
      [2, 10],
      [4, 10],
      [4, 4],
    ]);
    // Linear joins the same samples directly.
    const lin = points(out, packLine(x, y, 0, 5, 0, out, mask)).filter((p) => p.valid);
    expect(lin.map((p) => [p.x, p.y])).toEqual([
      [0, 0],
      [2, 10],
      [4, 4],
    ]);
  });
  it("GR-023: a step never crosses a gap, and an unchanged value adds no corner", () => {
    const x = [0, 1, 2, 3, 4];
    const y = [1, 1, NaN, 3, 3];
    const out = new Float32Array(lineCapacity(5, true));
    const pts = points(out, packLine(x, y, 0, 5, 0, out, null, true));
    expect(pts.map((p) => (p.valid ? [p.x, p.y] : null))).toEqual([null, [0, 1], [1, 1], null, [3, 3], [4, 3], null]);
  });
  it("GR-023: two samples at one instant step once, with no repeated point", () => {
    // Two frames of one event can carry the same capture time. A corner
    // there would repeat the previous point as a zero-length segment.
    const x = [0, 1, 1, 2];
    const y = [50, 50, 80, 80];
    const out = new Float32Array(lineCapacity(4, true));
    const pts = points(out, packLine(x, y, 0, 4, 0, out, [1, 1, 1, 1], true)).filter((p) => p.valid);
    expect(pts.map((p) => [p.x, p.y])).toEqual([
      [0, 50],
      [1, 50],
      [1, 80],
      [2, 80],
    ]);
  });
  it("draws nothing for fewer than two samples", () => {
    const out = new Float32Array(3 * FLOATS_PER_POINT);
    expect(packLine([0], [1], 0, 1, 0, out)).toBe(0);
  });
});

// The packed buffer read as the shader reads it, with data units taken as
// screen pixels (the tests below pick coordinates in px).
function points(buf: Float32Array, floats: number): LinePoint[] {
  const pts: LinePoint[] = [];
  for (let o = 0; o < floats; o += FLOATS_PER_POINT) {
    pts.push({ x: buf[o] as number, y: buf[o + 1] as number, valid: buf[o + 2] === 1 });
  }
  return pts;
}

function instance(pts: LinePoint[], i: number, half: number): (Vec2 | null)[] {
  const [p, a, b, c] = [pts[i], pts[i + 1], pts[i + 2], pts[i + 3]] as LinePoint[];
  return Array.from({ length: VERTS_PER_SEGMENT }, (_, v) => segmentVertex(p!, a!, b!, c!, v, half));
}

function drawn(pts: LinePoint[], i: number): boolean {
  return instance(pts, i, 1)[0] !== null;
}

function polyline(xy: [number, number][]): LinePoint[] {
  const out = new Float32Array((xy.length + 2) * FLOATS_PER_POINT);
  const floats = packLine(
    xy.map((p) => p[0]),
    xy.map((p) => p[1]),
    0,
    xy.length,
    0,
    out,
  );
  return points(out, floats);
}

const dist = (a: Vec2, b: Vec2) => Math.hypot(a.x - b.x, a.y - b.y);
const area = (a: Vec2, b: Vec2, c: Vec2) => Math.abs((b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y)) / 2;

describe("mitred joins (GR-020)", () => {
  const H = 3; // half-width of a 6 px stroke

  it("a 90° turn puts the shared vertex on the miter at √2 × half-width", () => {
    const pts = polyline([
      [0, 0],
      [100, 0],
      [100, 100],
    ]);
    const corner = { x: 100, y: 0 };
    const first = instance(pts, 0, H); // 0→1, its B end at the corner
    const second = instance(pts, 1, H); // 1→2, its A end at the corner
    // Quad template: 0 A+, 1 A-, 2 B+, 5 B-.
    for (const v of [first[2]!, first[5]!, second[0]!, second[1]!]) {
      expect(dist(v, corner)).toBeCloseTo(Math.SQRT2 * H, 9);
    }
    // The two segments share each side's vertex: no notch, no overlap.
    expect(dist(first[2]!, second[0]!)).toBeCloseTo(0, 9);
    expect(dist(first[5]!, second[1]!)).toBeCloseTo(0, 9);
    // Left turn: the outer (right) corner is out at (100 + h, -h).
    expect(first[5]!.x).toBeCloseTo(100 + H, 9);
    expect(first[5]!.y).toBeCloseTo(-H, 9);
    // Under a miter the join triangle collapses (zero area).
    expect(area(second[6]!, second[7]!, second[8]!)).toBeCloseTo(0, 9);
  });

  it("a 170° turn is bevelled at the cap", () => {
    const turn = (170 * Math.PI) / 180;
    const pts = polyline([
      [0, 0],
      [100, 0],
      [100 + 100 * Math.cos(turn), 100 * Math.sin(turn)],
    ]);
    const corner = { x: 100, y: 0 };
    const first = instance(pts, 0, H);
    const second = instance(pts, 1, H);
    // Each segment ends square at the corner (its own normal, half-width away)…
    for (const v of [first[2]!, first[5]!, second[0]!, second[1]!]) {
      expect(dist(v, corner)).toBeCloseTo(H, 9);
    }
    // …and the join triangle fills the outer wedge between the two ends.
    const [centre, prevCorner, ownCorner] = [second[6]!, second[7]!, second[8]!];
    expect(dist(centre, corner)).toBeCloseTo(0, 9);
    expect(dist(prevCorner, first[5]!)).toBeCloseTo(0, 9); // left turn: outer = right side
    expect(dist(ownCorner, second[1]!)).toBeCloseTo(0, 9);
    expect(area(centre, prevCorner, ownCorner)).toBeGreaterThan(0.1);
    // No vertex of the corner goes past the cap.
    const atCorner = [first[2], first[3], first[5], second[0], second[1], second[4], ...second.slice(6)];
    for (const v of atCorner) expect(dist(v!, corner)).toBeLessThanOrEqual(MITER_LIMIT * H + 1e-9);
  });

  it("mitres up to 4 × half-width and bevels beyond", () => {
    const left = { x: 0, y: 1 };
    const at = (deg: number) => {
      // Normal of a segment turned by `deg` from east.
      const r = (deg * Math.PI) / 180;
      return { x: -Math.sin(r), y: Math.cos(r) };
    };
    // 140° turn: half/cos(70°) = 2.92 h, mitred.
    const m140 = cornerOffset(left, at(140), true, 1);
    expect(Math.hypot(m140.x, m140.y)).toBeCloseTo(1 / Math.cos((70 * Math.PI) / 180), 9);
    // 160° turn: half/cos(80°) = 5.76 h > 4 h, bevelled (own normal).
    expect(cornerOffset(left, at(160), true, 1)).toEqual(left);
    // A reversal has no miter at all.
    expect(cornerOffset(left, at(180), true, 1)).toEqual(left);
    // A straight run keeps the plain half-width.
    const straight = cornerOffset(left, left, true, 2);
    expect(straight.x).toBeCloseTo(0, 12);
    expect(straight.y).toBeCloseTo(2, 12);
  });

  it("drops repeated rows so a corner on a shared time axis still mitres", () => {
    // Rows of other signals at the same instant repeat a point: a
    // zero-length segment, whose direction on the GPU is rounding noise that
    // twisted the neighbours' joins into notches.
    const pts = polyline([
      [0, 0],
      [100, 0],
      [100, 0],
      [100, 0],
      [100, 100],
    ]);
    expect(pts).toHaveLength(5); // frame point, 3 distinct points, frame point
    const second = instance(pts, 1, H);
    expect(dist(second[0]!, { x: 100, y: 0 })).toBeCloseTo(Math.SQRT2 * H, 9);
  });

  it("draws a segment shorter than MIN_SEGMENT_PX square along +X, and makes no join with it", () => {
    const pts = polyline([
      [0, 0],
      [100, 0],
      [100 + MIN_SEGMENT_PX / 2, 0],
      [100 + MIN_SEGMENT_PX / 2, 100],
    ]);
    const tiny = instance(pts, 1, H);
    expect(tiny[0]).toEqual({ x: 100, y: H }); // A+, plain half-width
    expect(tiny[1]).toEqual({ x: 100, y: -H }); // A-
    for (const v of [6, 7, 8]) expect(dist(tiny[v]!, { x: 100, y: 0 })).toBe(0); // no join triangle
    const first = instance(pts, 0, H);
    expect(dist(first[2]!, { x: 100, y: 0 })).toBeCloseTo(H, 9); // square end
  });

  it("a dense flat run of sub-MIN_SEGMENT_PX segments stays one continuous stroke", () => {
    // 1000 rows over 4 px: every segment is 0.004 px long.
    const xy = Array.from({ length: 1000 }, (_, i): [number, number] => [i * 0.004, 50]);
    const pts = polyline(xy);
    let covered = 0;
    for (let i = 0; i < pts.length - 3; i++) {
      const q = instance(pts, i, H);
      expect(q[0]).not.toBeNull();
      expect(q[0]!.y - q[1]!.y).toBeCloseTo(2 * H, 3); // full stroke width
      covered += q[2]!.x - q[0]!.x;
    }
    expect(covered).toBeCloseTo(999 * 0.004, 3);
  });

  it("a gap ends the strip with no join", () => {
    const pts = polyline([
      [0, 0],
      [100, 0],
      [NaN, NaN],
      [200, 0],
      [200, 100],
      [300, 100],
    ]);
    expect(drawn(pts, 1)).toBe(false); // 100→gap
    expect(drawn(pts, 2)).toBe(false); // gap→200
    const after = instance(pts, 3, H); // 200,0 → 200,100, previous point is the gap
    const a = { x: 200, y: 0 };
    // Square start: plain half-width along its own normal, no join triangle.
    expect(dist(after[0]!, a)).toBeCloseTo(H, 9);
    expect(dist(after[1]!, a)).toBeCloseTo(H, 9);
    for (const v of [6, 7, 8]) expect(dist(after[v]!, a)).toBe(0);
    // The segment before the gap ends square too.
    const before = instance(pts, 0, H);
    expect(dist(before[2]!, { x: 100, y: 0 })).toBeCloseTo(H, 9);
  });
});

describe("sampled signature and markers", () => {
  it("sees a tail change once the ring stops growing", () => {
    const x = Float64Array.from([0, 1, 2, 3, 4, 5]);
    const y = Float64Array.from([0, 0, 0, 0, 0, 0]);
    const a = sampledSignature(x, [y], [true], 6);
    y[5] = 1;
    expect(sampledSignature(x, [y], [true], 6)).not.toBe(a);
  });
});

describe("sample markers (GR-014)", () => {
  it("keeps a visible marker at every density: 9 px sparse down to 6 px dense, never 0", () => {
    expect(markerDiameter(0.1)).toBeCloseTo(9);
    expect(markerDiameter(1.5)).toBeCloseTo(6);
    expect(markerDiameter(2)).toBe(6);
    expect(markerDiameter(10_000)).toBe(6);
    expect(markerDiameter(Infinity)).toBe(6);
    // Three times the 2 px stroke, so the ring stands out of the line.
    expect(markerDiameter(10_000)).toBeGreaterThanOrEqual(3 * 2);
  });

  it("leaves a hole of plot background inside the ring at every size (GR-018)", () => {
    // The hole is what breaks the line at each sample: a filled dot of the
    // line's colour merged into a thicker line, and below 7 px the ring used
    // to turn back into such a dot in every dense view.
    for (const d of [6, 7.5, 9, 18]) {
      const hole = markerHoleRatio(d, MARKER_RING_PX);
      expect(hole).toBeGreaterThan(0.2 - 1e-9);
      expect(hole).toBeLessThan(1);
      // The hole is wider than the 2 px line, so the line cannot fill it.
      expect(hole * d).toBeGreaterThan(2);
    }
    expect(markerHoleRatio(markerDiameter(10_000), MARKER_RING_PX)).toBeGreaterThan(0);
    expect(markerHoleRatio(0, MARKER_RING_PX)).toBe(0);
  });

  it("packs one point per captured sample, skipping held rows and gaps", () => {
    const x = [0, 1, 2, 3, 4, 5];
    const y = [NaN, 1, 1, 2, 2, 5];
    const mask = [0, 1, 0, 1, 0, 1]; // rows 2 and 4 hold the previous value
    const out = new Float32Array(x.length * FLOATS_PER_POINT);
    const n = packMarkers(x, y, mask, 0, x.length, 0, out);
    expect(n / FLOATS_PER_POINT).toBe(3);
    const pts = [0, 1, 2].map((k) => [out[k * FLOATS_PER_POINT], out[k * FLOATS_PER_POINT + 1]]);
    expect(pts).toEqual([[1, 1], [3, 2], [5, 5]]);
    // Same point layout as the line, flagged valid.
    expect(out[2]).toBe(1);
  });

  it("marks an isolated sample between gaps, which has no line segment", () => {
    const x = [0, 1, 2];
    const y = [NaN, 4, NaN];
    const seg = new Float32Array(5 * FLOATS_PER_POINT);
    const lp = points(seg, packLine(x, y, 0, 3, 0, seg));
    expect(drawn(lp, 0)).toBe(false);
    expect(drawn(lp, 1)).toBe(false);
    const pts = new Float32Array(3 * FLOATS_PER_POINT);
    expect(packMarkers(x, y, null, 0, 3, 0, pts)).toBe(FLOATS_PER_POINT);
  });

  it("treats every finite row as a sample when there is no mask", () => {
    expect(isSample([1, NaN], null, 0)).toBe(true);
    expect(isSample([1, NaN], null, 1)).toBe(false);
    expect(isSample([1, 2], [1, 0], 1)).toBe(false);
  });
});
