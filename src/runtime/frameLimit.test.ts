import { describe, expect, it } from "vitest";

import { createFrameGate, DEFAULT_FRAME_LIMIT, frameLimitLabel, parseFrameLimit, type FrameLimit } from "./frameLimit";

/** Deterministic pseudo-random jitter in [-amp, amp]. */
function jitter(seed: number, amp: number): () => number {
  let x = seed;
  return () => {
    x = (x * 1103515245 + 12345) % 2147483648;
    return ((x / 2147483648) * 2 - 1) * amp;
  };
}

/** Drawn frames per second over `seconds` of a display at `hz`. */
function drawnRate(hz: number, limit: FrameLimit, seconds = 5, jitterMs = 0.3): number {
  const gate = createFrameGate(() => limit);
  const wobble = jitter(11, jitterMs);
  let drawn = 0;
  const ticks = Math.round(hz * seconds);
  for (let k = 0; k < ticks; k += 1) if (gate.admit((k * 1000) / hz + wobble())) drawn += 1;
  return drawn / seconds;
}

describe("frame-rate limit (LM-005)", () => {
  it("defaults to 60 and parses only the offered values", () => {
    expect(DEFAULT_FRAME_LIMIT).toBe(60);
    expect(parseFrameLimit(null)).toBe(60);
    expect(parseFrameLimit("")).toBe(60);
    expect(parseFrameLimit("garbage")).toBe(60);
    expect(parseFrameLimit("45")).toBe(60);
    expect(parseFrameLimit("30")).toBe(30);
    expect(parseFrameLimit("120")).toBe(120);
    expect(parseFrameLimit("0")).toBe(0);
    expect(frameLimitLabel(0)).toBe("Unlimited");
    expect(frameLimitLabel(120)).toBe("120 fps");
  });

  it.each([
    [144, 60, 60],
    [165, 60, 60],
    [240, 60, 60],
    [120, 60, 60],
    [144, 30, 30],
    [144, 120, 120],
    [240, 120, 120],
    [60, 60, 60],
    [60, 120, 60],
    [144, 0, 144],
  ] as const)("a %i Hz display capped at %i draws about %i fps", (hz, limit, expected) => {
    const rate = drawnRate(hz, limit);
    expect(Math.abs(rate - expected)).toBeLessThanOrEqual(expected * 0.02);
  });

  it("does not drop frames on a 60 Hz display with WebKitGTK-size stamp jitter", () => {
    expect(drawnRate(60, 60, 5, 3)).toBeGreaterThanOrEqual(57);
  });

  it("stands aside when the display is at or just above the cap", () => {
    // Found on a 60 Hz display under the default cap: jitter of several
    // milliseconds made the gate drop about one frame in ten.
    expect(drawnRate(60, 60, 5, 6)).toBeGreaterThanOrEqual(59.5);
    expect(drawnRate(62, 60, 5, 6)).toBeGreaterThanOrEqual(61.5);
    // A 75 Hz display is clearly faster than 60: the cap binds.
    expect(Math.abs(drawnRate(75, 60) - 60)).toBeLessThanOrEqual(1.2);
  });

  it("does not drop the frame after a hitch", () => {
    const gate = createFrameGate(() => 60);
    // A 144 Hz display, so the cap binds; one callback arrives 40 ms late.
    let t = 0;
    for (let k = 0; k < 40; k += 1) {
      gate.admit(t);
      t += 1000 / 144;
    }
    t += 40;
    const admitted: number[] = [];
    for (let k = 0; k < 6; k += 1) {
      if (gate.admit(t)) admitted.push(k);
      t += 1000 / 144;
    }
    // The late frame draws, and the next draw is 2 or 3 display ticks on,
    // not a whole extra interval later.
    expect(admitted[0]).toBe(0);
    expect(admitted[1]).toBeLessThanOrEqual(3);
  });

  it("restarts the cadence after a stall instead of bursting", () => {
    const gate = createFrameGate(() => 60);
    expect(gate.admit(0)).toBe(true);
    expect(gate.admit(5)).toBe(false);
    expect(gate.admit(16.7)).toBe(true);
    // 500 ms stall, then a 144 Hz run: no catch-up burst.
    expect(gate.admit(516)).toBe(true);
    expect(gate.admit(523)).toBe(false);
    expect(gate.admit(530)).toBe(true);
  });
});
