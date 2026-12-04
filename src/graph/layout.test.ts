import { describe, expect, it } from "vitest";
import { computeLayout, computeTicks, deviceRect, formatTick, niceStep } from "./layout";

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
