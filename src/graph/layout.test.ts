import { describe, expect, it } from "vitest";
import { computeLayout, computeTicks, deviceRect, formatTick, labelWidth, niceStep, xLabelCenter } from "./layout";

describe("axis math (SRS_graphing §5, GR-002)", () => {
  it("picks 1/2/5/10 steps", () => {
    expect(niceStep(10, 5)).toBe(2);
    expect(niceStep(1, 8)).toBeCloseTo(0.1);
    expect(niceStep(7, 2)).toBe(2);
    expect(niceStep(7, 1)).toBe(5);
    expect(niceStep(0, 4)).toBe(1);
  });

  it("allocates at least 60 px per tick and never more than 8 targets", () => {
    const t = computeTicks({ min: 0, max: 100 }, 600);
    expect(t.length).toBeLessThanOrEqual(11);
    expect(t[0]?.value).toBe(0);
    expect(computeTicks({ min: 0, max: 100 }, 120).length).toBeLessThanOrEqual(3);
  });

  it("keeps the last tick despite float error and caps at 20", () => {
    const t = computeTicks({ min: 0, max: 0.3 }, 400);
    expect(t.at(-1)?.label).toBe("0.3");
    expect(computeTicks({ min: 0, max: 1e9 }, 1e9).length).toBeLessThanOrEqual(20);
  });

  it("gives a zero-span range one centred tick", () => {
    expect(computeTicks({ min: 5, max: 5 }, 400)).toHaveLength(1);
  });

  it("formats fixed decimals from the step and switches to exponential at the extremes", () => {
    expect(formatTick(2, 1)).toBe("2");
    expect(formatTick(0.5, 0.5)).toBe("0.5");
    expect(formatTick(12000000, 1e6)).toBe("1.20e+7");
    expect(formatTick(0.0002, 0.0001)).toBe("2.00e-4");
    expect(formatTick(-0, 1)).toBe("0");
    // ZM-004: time ticks stay fixed-point down to nanosecond steps.
    expect(formatTick(12.3456785, 1e-7, true)).toBe("12.3456785");
    expect(formatTick(0.0002, 0.0001, true)).toBe("0.0002");
    expect(formatTick(3.000000002, 1e-9, true)).toBe("3.000000002");
  });

  it("is a pure function: identical input gives the identical rect and ticks", () => {
    const a = computeLayout(800, 400, { min: 0, max: 10 }, { min: -1, max: 1 });
    const b = computeLayout(800, 400, { min: 0, max: 10 }, { min: -1, max: 1 });
    expect(a).toEqual(b);
    expect(a.rect.x).toBeGreaterThanOrEqual(60);
    expect(a.rect.y).toBe(8);
    expect(a.height - a.rect.y - a.rect.h).toBeGreaterThanOrEqual(32);
  });

  it("uses the short-pane minimums under 140 px", () => {
    const l = computeLayout(400, 120, { min: 0, max: 1 }, { min: 0, max: 1 });
    expect(l.height - l.rect.y - l.rect.h).toBe(25);
    expect(l.rect.x).toBeGreaterThanOrEqual(44);
  });

  it("rounds the device bottom padding up (GR-004)", () => {
    const rect = { x: 60, y: 8, w: 700, h: 359.3 };
    const d = deviceRect(rect, 400, 1.25);
    expect(d.y).toBe(Math.ceil((400 - 8 - 359.3) * 1.25));
  });
});

describe("microsecond window (ZM-004)", () => {
  it("labels every X tick of a 1 µs window apart, in seconds, without exponents", () => {
    const ticks = computeTicks({ min: 1234.5678901, max: 1234.5678911 }, 900, true);
    expect(ticks.length).toBeGreaterThanOrEqual(2);
    const labels = ticks.map((t) => t.label);
    expect(new Set(labels).size).toBe(labels.length);
    for (const l of labels) expect(l).toMatch(/^1234\.56789\d+$/);
  });
});

describe("tick density (VU-016)", () => {
  const ranges = [
    { min: 0, max: 100 },
    { min: 0, max: 7 },
    { min: -1, max: 1 },
    { min: 0.0001, max: 0.0009 },
    { min: 12_345.6, max: 12_349.9 },
    { min: -98_765.4321, max: 98_765.4321 },
    { min: 1_000, max: 2_000_000 },
    { min: 3.7, max: 3.70002 },
  ];

  it("a 200 px axis carries at most 3 ticks", () => {
    for (const r of ranges) {
      expect(computeTicks(r, 200).length).toBeLessThanOrEqual(3);
      expect(computeTicks(r, 200, true).length).toBeLessThanOrEqual(3);
    }
  });

  it("emits at most min(8, max(2, floor(px / 60))) ticks, at least 60 px apart above 120 px", () => {
    for (const r of ranges) {
      for (let px = 20; px <= 3_000; px += 13) {
        for (const horizontal of [false, true]) {
          const t = computeTicks(r, px, horizontal);
          const cap = Math.min(8, Math.max(2, Math.floor(px / 60)));
          expect(t.length).toBeLessThanOrEqual(cap);
          expect(t.length).toBeGreaterThanOrEqual(1);
          if (t.length >= 2 && px >= 120) {
            const spacing = (((t[1]?.value ?? 0) - (t[0]?.value ?? 0)) / (r.max - r.min)) * px;
            expect(spacing).toBeGreaterThanOrEqual(60 - 1e-6);
          }
        }
      }
    }
  });

  it("no two X labels overlap at any pane size, edge clamping included", () => {
    for (const r of ranges) {
      for (let w = 32; w <= 2_400; w += 11) {
        const l = computeLayout(w, 300, r, { min: 0, max: 1 });
        const { rect, xTicks } = l;
        const boxes = xTicks.map((t) => {
          const x = rect.x + ((t.value - r.min) / (r.max - r.min)) * rect.w;
          const c = xLabelCenter(Math.round(x) + 0.5, t.label, w);
          const half = labelWidth(t.label) / 2;
          return { lo: c - half, hi: c + half };
        });
        for (let i = 1; i < boxes.length; i++) {
          expect(boxes[i]!.lo - boxes[i - 1]!.hi, `w=${w} range=${r.min}..${r.max}`).toBeGreaterThanOrEqual(0);
        }
      }
    }
  });
});
