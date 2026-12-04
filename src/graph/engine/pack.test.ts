import { describe, expect, it } from "vitest";
import {
  FLOATS_PER_SEGMENT,
  markerDiameter,
  MAX_FLOATS,
  nextCapacity,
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
  it("draws markers only below 2 samples per pixel", () => {
    expect(markerDiameter(2)).toBe(0);
    expect(markerDiameter(0.1)).toBe(8);
    expect(markerDiameter(1.5)).toBe(4);
  });
});
