import { describe, expect, it } from "vitest";
import {
  FLOATS_PER_SEGMENT,
  FLOATS_PER_VERTEX,
  isSample,
  markerDiameter,
  markerHoleRatio,
  MARKER_RING_PX,
  MAX_FLOATS,
  nextCapacity,
  packMarkers,
  packSegments,
  sampledSignature,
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

describe("triangle packing (GR-001, GR-007)", () => {
  it("emits one quad per segment for every in-window sample, no decimation", () => {
    const n = 1000;
    const x = Float64Array.from({ length: n }, (_, i) => 100 + i);
    const y = Float64Array.from({ length: n }, (_, i) => (i === 500 ? 1e6 : 0));
    const out = new Float32Array(n * FLOATS_PER_SEGMENT);
    const floats = packSegments(x, y, 0, n, 100, out);
    expect(floats).toBe((n - 1) * FLOATS_PER_SEGMENT);
    // X is stored relative to the origin; the spike survives at full amplitude.
    expect(out[0]).toBe(0);
    let max = 0;
    for (let i = 1; i < floats; i += 5) max = Math.max(max, out[i] as number);
    expect(max).toBe(1e6);
  });
  it("breaks the line at a non-finite sample", () => {
    const x = Float64Array.from([0, 1, 2, 3]);
    const y = Float64Array.from([1, NaN, 2, 3]);
    const out = new Float32Array(4 * FLOATS_PER_SEGMENT);
    expect(packSegments(x, y, 0, 4, 0, out)).toBe(FLOATS_PER_SEGMENT);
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
    const out = new Float32Array(x.length * FLOATS_PER_VERTEX);
    const n = packMarkers(x, y, mask, 0, x.length, 0, out);
    expect(n / FLOATS_PER_VERTEX).toBe(3);
    const pts = [0, 1, 2].map((k) => [out[k * FLOATS_PER_VERTEX], out[k * FLOATS_PER_VERTEX + 1]]);
    expect(pts).toEqual([[1, 1], [3, 2], [5, 5]]);
    // A point is its own "other" endpoint with a zero side: the line shader
    // projects it without offset.
    expect(out[2]).toBe(1);
    expect(out[3]).toBe(1);
    expect(out[4]).toBe(0);
  });

  it("marks an isolated sample between gaps, which has no line segment", () => {
    const x = [0, 1, 2];
    const y = [NaN, 4, NaN];
    const seg = new Float32Array(3 * FLOATS_PER_SEGMENT);
    expect(packSegments(x, y, 0, 3, 0, seg)).toBe(0);
    const pts = new Float32Array(3 * FLOATS_PER_VERTEX);
    expect(packMarkers(x, y, null, 0, 3, 0, pts)).toBe(FLOATS_PER_VERTEX);
  });

  it("treats every finite row as a sample when there is no mask", () => {
    expect(isSample([1, NaN], null, 0)).toBe(true);
    expect(isSample([1, NaN], null, 1)).toBe(false);
    expect(isSample([1, 2], [1, 0], 1)).toBe(false);
  });
});
