import { describe, expect, it } from "vitest";
import {
  clampRange,
  exceedsDeadband,
  MIN_X_SPAN,
  nearestIndex,
  padY,
  panRange,
  scanY,
  windowSlice,
  WindowAutoscaler,
  zoomRange,
  ZOOM_IN,
  ZOOM_OUT,
} from "./viewport";

describe("zoom and pan (ZM-001, ZM-002)", () => {
  it("scales the span by 0.85 / 1.15 and keeps the anchor fixed", () => {
    const r = { min: 0, max: 100 };
    const z = zoomRange(r, 0.25, ZOOM_IN);
    expect(z.max - z.min).toBeCloseTo(85, 9);
    expect(z.min + 0.25 * (z.max - z.min)).toBeCloseTo(25, 9);
    let a = r;
    for (let i = 0; i < 10; i++) a = zoomRange(a, 0.25, ZOOM_IN);
    expect(a.min + 0.25 * (a.max - a.min)).toBeCloseTo(25, 6);
    const o = zoomRange(r, 0.5, ZOOM_OUT);
    expect(o.max - o.min).toBeCloseTo(115, 9);
  });

  it("pans from the drag-start range by the total delta", () => {
    expect(panRange({ min: 10, max: 20 }, 0.5)).toEqual({ min: 5, max: 15 });
  });

  it("translates rather than compresses at a data bound", () => {
    const bounds = { min: 0, max: 100 };
    const r = clampRange({ min: -7, max: 13 }, bounds, MIN_X_SPAN);
    expect(r.min).toBe(0);
    expect(r.max - r.min).toBeCloseTo(20, 9);
  });

  it("clamps sub-minimum spans and substitutes bounds for non-finite input", () => {
    const r = clampRange({ min: 5, max: 5.01 }, { min: 0, max: 100 }, MIN_X_SPAN);
    expect(r.max - r.min).toBeCloseTo(MIN_X_SPAN, 9);
    expect(clampRange({ min: NaN, max: 1 }, { min: 0, max: 9 }, MIN_X_SPAN)).toEqual({ min: 0, max: 9 });
  });
});

describe("binary search over the monotonic X array", () => {
  const x = Float64Array.from([0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
  it("snaps to the nearest sample", () => {
    expect(nearestIndex(x, 10, 3.4)).toBe(3);
    expect(nearestIndex(x, 10, 3.6)).toBe(4);
    expect(nearestIndex(x, 10, -5)).toBe(0);
    expect(nearestIndex(x, 10, 50)).toBe(9);
    expect(nearestIndex(x, 0, 1)).toBe(-1);
  });
  it("slices the window ±guard plus one sample per end", () => {
    expect(windowSlice(x, 10, { min: 4, max: 6 }, 0)).toEqual({ start: 3, end: 8 });
    expect(windowSlice(x, 10, { min: 4, max: 6 }, 0.5)).toEqual({ start: 2, end: 9 });
  });
});

describe("autoscale (AS-001..004)", () => {
  it("scans only in-window samples and skips hidden series (AS-002)", () => {
    const x = Float64Array.from([0, 1, 2, 3, 4]);
    const a = Float64Array.from([1000, 2, 3, 4, -1000]);
    const b = Float64Array.from([50, 50, 50, 50, 50]);
    expect(scanY(x, [a, b], 5, { min: 1, max: 3 }, [true, false])).toEqual({ min: 2, max: 4 });
  });

  it("pads 10% and never shows a negative bound for non-negative data (AS-003)", () => {
    expect(padY({ min: 0, max: 10 })).toEqual({ min: 0, max: 11 });
    const p = padY({ min: -10, max: 10 });
    expect(p.min).toBeCloseTo(-12);
    expect(padY({ min: 2, max: 2 })).toEqual({ min: 1.5, max: 2.5 });
    expect(padY({ min: 300, max: 300 })).toEqual({ min: 285, max: 315 });
    expect(padY({ min: 0, max: 0 }).min).toBe(0);
  });

  it("holds the range for sub-deadband drift (AS-004)", () => {
    const prev = { min: 0, max: 100 };
    expect(exceedsDeadband(prev, { min: 0, max: 100.5 })).toBe(false);
    expect(exceedsDeadband(prev, { min: 0, max: 102 })).toBe(true);
    // A narrow window at a large offset is judged on the right scale.
    expect(exceedsDeadband({ min: 299.9, max: 300.1 }, { min: 299.9, max: 300.15 })).toBe(false);
  });

  it("memoizes and applies the deadband unless forced", () => {
    const s = new WindowAutoscaler();
    const x = Float64Array.from([0, 1, 2]);
    const y = Float64Array.from([10, 20, 30]);
    const first = s.fit(x, [y], 3, { min: 0, max: 2 }, [true]);
    expect(first).toEqual({ min: 8, max: 32 });
    y[2] = 30.1;
    expect(s.fit(x, [y], 3, { min: 0, max: 2 }, [true])).toBe(first);
    expect(s.fit(x, [y], 3, { min: 0, max: 2 }, [true], true)?.max).toBeCloseTo(32.11);
  });
});
