import { describe, expect, it } from "vitest";
import { computeLayout } from "./layout";
import {
  clampRange,
  exceedsDeadband,
  MIN_X_SPAN,
  MIN_Y_SPAN,
  nearestIndex,
  padY,
  panRange,
  rangesEqual,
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
    const r = clampRange({ min: 5, max: 5 + 1e-7 }, { min: 0, max: 100 }, MIN_X_SPAN);
    expect(r.max - r.min).toBeCloseTo(MIN_X_SPAN, 12);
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

describe("acceptance: wheel zoom (ZM-001)", () => {
  it("ZM-001: one notch changes the span within 0.1 %; after 10 notches the value under the pointer stays within 1 px", () => {
    const plotW = 937;
    const px = 611; // pointer, plot-rect coordinates
    let r = { min: 12.5, max: 72.5 };
    const under = (q: { min: number; max: number }) => q.min + (px / plotW) * (q.max - q.min);
    const anchor = under(r);
    const one = zoomRange(r, px / plotW, ZOOM_IN);
    expect(Math.abs((one.max - one.min) / (r.max - r.min) - 0.85)).toBeLessThan(0.85 * 1e-3);
    const out = zoomRange(r, px / plotW, ZOOM_OUT);
    expect(Math.abs((out.max - out.min) / (r.max - r.min) - 1.15)).toBeLessThan(1.15 * 1e-3);
    for (let i = 0; i < 10; i++) r = zoomRange(r, px / plotW, i % 3 === 2 ? ZOOM_OUT : ZOOM_IN);
    // The anchored value's pixel after the notches.
    const after = ((anchor - r.min) / (r.max - r.min)) * plotW;
    expect(Math.abs(after - px)).toBeLessThanOrEqual(1);
    expect(Math.abs(under(r) - anchor)).toBeLessThan(1e-9 * 100);
  });
});

describe("acceptance: clamping (ZM-002)", () => {
  const bounds = { min: 0, max: 100 };
  it("ZM-002: zoom-in halts at the 1 µs minimum span (ZM-004)", () => {
    let r = { min: 40, max: 60 };
    const spans: number[] = [];
    for (let i = 0; i < 200; i++) {
      r = clampRange(zoomRange(r, 0.3, ZOOM_IN), bounds, MIN_X_SPAN);
      spans.push(r.max - r.min);
    }
    expect(Math.min(...spans)).toBeCloseTo(MIN_X_SPAN, 12);
    expect(spans.slice(-10).every((s) => Math.abs(s - MIN_X_SPAN) < 1e-12)).toBe(true);
    // Y: 1e-6 floor.
    let y = { min: -1, max: 1 };
    for (let i = 0; i < 200; i++) y = clampRange(zoomRange(y, 0.5, ZOOM_IN), null, MIN_Y_SPAN);
    expect(y.max - y.min).toBeCloseTo(MIN_Y_SPAN, 15);
  });

  it("ZM-002: panning past the first sample shifts the window, its width unchanged within 1e-9", () => {
    const start = { min: 3.25, max: 13.25 };
    for (const f of [0.4, 0.5, 1, 3, 50]) {
      const r = clampRange(panRange(start, f), bounds, MIN_X_SPAN);
      expect(r.min).toBe(0);
      expect(Math.abs(r.max - r.min - 10)).toBeLessThanOrEqual(1e-9);
    }
    const r = clampRange(panRange(start, -50), bounds, MIN_X_SPAN);
    expect(r.max).toBe(100);
    expect(Math.abs(r.max - r.min - 10)).toBeLessThanOrEqual(1e-9);
  });
});

describe("acceptance: autoscale (AS-002, AS-003, AS-004)", () => {
  /** Counts element reads of an array (the scan's cost). */
  function counted(a: Float64Array): { arr: ArrayLike<number>; reads: () => number } {
    let n = 0;
    const arr = new Proxy(a, {
      get(t, p) {
        if (typeof p === "string" && /^\d+$/.test(p)) n++;
        return Reflect.get(t, p) as unknown;
      },
    }) as unknown as ArrayLike<number>;
    return { arr, reads: () => n };
  }

  it("AS-002: scan cost scales with the visible samples, not the history; hidden series cost nothing", () => {
    for (const history of [10_000, 1_000_000]) {
      const x = counted(Float64Array.from({ length: history }, (_, i) => i * 0.01));
      const y = counted(Float64Array.from({ length: history }, (_, i) => Math.sin(i)));
      const hidden = counted(Float64Array.from({ length: history }, () => 1e9));
      const t = history * 0.01;
      const r = scanY(x.arr, [y.arr, hidden.arr], history, { min: t - 10, max: t - 5 }, [true, false]);
      expect(r).not.toBeNull();
      // 5 s at 100 Hz: ~500 Y reads whatever the history; X by binary search.
      // Plus the curve at the two window edges (AS-005): two Y and two X
      // reads per edge.
      expect(y.reads()).toBeLessThanOrEqual(506);
      expect(y.reads()).toBeGreaterThanOrEqual(499);
      expect(x.reads()).toBeLessThanOrEqual(2 * Math.ceil(Math.log2(history)) + 6);
      expect(hidden.reads()).toBe(0);
    }
  });

  it("AS-003: a non-negative series never shows a bound below zero; a constant series is centred", () => {
    for (const raw of [
      { min: 0, max: 5 },
      { min: 0.01, max: 900 },
      { min: 0, max: 0 },
      { min: 3, max: 3 },
      { min: 1e-9, max: 2e-9 },
    ]) {
      expect(padY(raw).min).toBeGreaterThanOrEqual(0);
    }
    for (const v of [7, -7, 0.5, 1234, -0.001]) {
      const p = padY({ min: v, max: v });
      // Centred unless zero-snapping holds the axis at zero.
      if (p.min !== 0 && p.max !== 0) expect((p.min + p.max) / 2).toBeCloseTo(v, 9);
      expect(p.max - p.min).toBeCloseTo(Math.max(Math.abs(v) * 0.1, 1), 9);
      expect(p.min).toBeLessThanOrEqual(v);
      expect(p.max).toBeGreaterThanOrEqual(v);
    }
  });

  it("AS-004: sub-1 % drift over 60 s at 60 Hz leaves the range and its labels unchanged", () => {
    const s = new WindowAutoscaler();
    const n = 600;
    const x = Float64Array.from({ length: n }, (_, i) => i * 0.1);
    const y = new Float64Array(n);
    const fill = (k: number) => {
      // A 100..200 signal whose extremes drift by up to 0.8 % of the span.
      const drift = 0.8 * Math.sin(k / 180);
      for (let i = 0; i < n; i++) y[i] = 150 + 50 * Math.sin(i / 20) + drift;
    };
    fill(0);
    const first = s.fit(x, [y], n, { min: 0, max: 60 }, [true], true) as { min: number; max: number };
    const labels = (r: { min: number; max: number }) => computeLayout(800, 300, { min: 0, max: 60 }, r).yTicks.map((t) => t.label);
    const firstLabels = labels(first);
    for (let k = 1; k <= 60 * 60; k++) {
      fill(k);
      const r = s.fit(x, [y], n, { min: 0, max: 60 }, [true]);
      expect(r).toBe(first);
    }
    expect(labels(s.current() as { min: number; max: number })).toEqual(firstLabels);
    // A real change (> 1 % of the span) still moves the range.
    for (let i = 0; i < n; i++) y[i] = (y[i] as number) + 5;
    expect(s.fit(x, [y], n, { min: 0, max: 60 }, [true])).not.toBe(first);
  });
});

describe("autoscale follows the drawn curve (AS-005)", () => {
  // A slow signal sampled at t = 0 (0) and t = 10 (100) on a shared axis
  // whose rows 1..9 belong to a faster signal: there it only holds 0.
  const x = Float64Array.from({ length: 11 }, (_, i) => i);
  const slow = Float64Array.from({ length: 11 }, (_, i) => (i === 10 ? 100 : 0));
  const mask = Uint8Array.from({ length: 11 }, (_, i) => (i === 0 || i === 10 ? 1 : 0));

  it("zoomed between two samples, the range is the segment crossing the window (linear)", () => {
    const r = scanY(x, [slow], 11, { min: 4.5, max: 5.5 }, [true], [mask]) as { min: number; max: number };
    expect(r.min).toBeCloseTo(45);
    expect(r.max).toBeCloseTo(55);
    // Before: the held rows 5 (value 0) set the range and the line at
    // 45..55 was drawn far above it.
    expect(scanY(x, [slow], 11, { min: 4.5, max: 5.5 }, [true])).toEqual({ min: 0, max: 0 });
  });

  it("a window holding no row at all still gets the segment's range", () => {
    const x2 = Float64Array.from([0, 10]);
    const y2 = Float64Array.from([0, 100]);
    const r = scanY(x2, [y2], 2, { min: 4, max: 6 }, [true], [Uint8Array.from([1, 1])]) as { min: number; max: number };
    expect(r.min).toBeCloseTo(40);
    expect(r.max).toBeCloseTo(60);
  });

  it("sample and hold: the held value of the sample before the window", () => {
    expect(scanY(x, [slow], 11, { min: 4.5, max: 5.5 }, [true], [mask], "step")).toEqual({ min: 0, max: 0 });
    expect(scanY(x, [slow], 11, { min: 4.5, max: 10 }, [true], [mask], "step")).toEqual({ min: 0, max: 100 });
  });

  it("samples inside count, a gap adds nothing, nothing after the last sample", () => {
    const y = Float64Array.from([0, 50, NaN, 20, 20]);
    const m = Uint8Array.from([1, 1, 1, 1, 0]);
    const x5 = Float64Array.from([0, 1, 2, 3, 4]);
    // [0.5, 2.5]: sample 1 (50) and the crossing at 0.5 (25); the gap at 2
    // ends both neighbouring segments.
    expect(scanY(x5, [y], 5, { min: 0.5, max: 2.5 }, [true], [m])).toEqual({ min: 25, max: 50 });
    // After the last sample (row 3) the line has ended: row 4 only holds.
    expect(scanY(x5, [y], 5, { min: 3.5, max: 4 }, [true], [m])).toBeNull();
  });

  it("matches the range of the visible rows when every row is a sample", () => {
    const x3 = Float64Array.from([0, 1, 2, 3]);
    const y3 = Float64Array.from([0, 10, 20, 30]);
    expect(scanY(x3, [y3], 4, { min: 1, max: 2 }, [true], [Uint8Array.from([1, 1, 1, 1])])).toEqual({ min: 10, max: 20 });
  });

  it("the autoscaler refits when the interpolation changes", () => {
    const s = new WindowAutoscaler();
    const lin = s.fit(x, [slow], 11, { min: 4.5, max: 5.5 }, [true], false, [mask], "linear");
    const held = s.fit(x, [slow], 11, { min: 4.5, max: 5.5 }, [true], false, [mask], "step");
    expect(lin?.min).toBeGreaterThan(40);
    expect(held?.min).toBe(0);
  });
});

describe("microsecond windows (ZM-004)", () => {
  it("a one-pixel pan of a 1 µs window is a change, float noise is not", () => {
    const r = { min: 3605.0005, max: 3605.0005 + 1e-6 };
    const px = panRange(r, 1 / 1000);
    expect(rangesEqual(px, r)).toBe(false);
    expect(rangesEqual({ min: r.min + 5e-13, max: r.max }, r)).toBe(true);
    // Above a millisecond the tolerance stays 1e-9.
    expect(rangesEqual({ min: 0, max: 10 }, { min: 5e-10, max: 10 })).toBe(true);
  });
});
