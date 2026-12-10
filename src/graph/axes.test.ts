/**
 * VU-018: the axis overlay is suppressed below 32 CSS px in either pane
 * dimension, and never scaled, so revealing a hidden pane (which reports
 * 0 × 0 while hidden and grows on reveal) produces no frame with oversized
 * labels.
 */
import { describe, expect, it } from "vitest";
import { axesSvg } from "./axes";
import { computeLayout, MIN_OVERLAY_PX, TICK_FONT_PX } from "./layout";

const X = { min: 0, max: 10 };
const Y = { min: -1, max: 1 };

describe("axis overlay suppression (VU-018)", () => {
  it("draws nothing below 32 px in either dimension", () => {
    for (const [w, h] of [
      [0, 0],
      [31, 400],
      [800, 31],
      [12, 12],
    ] as const) {
      expect(axesSvg(computeLayout(w, h, X, Y))).toBe("");
    }
    expect(axesSvg(computeLayout(400, 200, X, Y))).not.toBe("");
  });

  it("revealing a pane from zero size: every frame is empty or unscaled at the fixed label size", () => {
    // The sizes a pane passes through as it is revealed or its split grows.
    for (let s = 0; s <= 640; s += 8) {
      const svg = axesSvg(computeLayout(s * 2, s, X, Y));
      if (s * 2 < MIN_OVERLAY_PX || s < MIN_OVERLAY_PX) {
        expect(svg).toBe("");
        continue;
      }
      if (s >= 64) expect(svg).not.toBe("");
      if (svg === "") continue; // no room for a plot rectangle yet
      expect(svg).not.toMatch(/viewBox|transform|scale\(/);
      const sizes = [...svg.matchAll(/font-size="([\d.]+)"/g)].map((m) => Number(m[1]));
      expect(sizes.length).toBeGreaterThan(0);
      for (const f of sizes) expect(f).toBe(TICK_FONT_PX);
    }
  });
});
