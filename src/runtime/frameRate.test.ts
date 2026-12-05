import { describe, expect, it } from "vitest";

import {
  FrameRateMonitor,
  frameRateTooltip,
  frameWindowStats,
  formatFps,
  ratePerSecond,
} from "./frameRate";

/** Deterministic pseudo-random jitter in [-amp, amp]. */
function jitter(seed: number, amp: number): () => number {
  let x = seed;
  return () => {
    x = (x * 1103515245 + 12345) % 2147483648;
    return ((x / 2147483648) * 2 - 1) * amp;
  };
}

describe("frameWindowStats", () => {
  it("VU-029 counts only real stalls under WebKitGTK-style timestamp jitter", () => {
    // 60 Hz with ±4 ms jitter on every stamp (the stamp itself wobbles, so
    // intervals range ~8.7–24.7 ms) and two genuine 60 ms stalls.
    const next = jitter(7, 4);
    const stamps: number[] = [];
    let ideal = 0;
    for (let k = 0; k < 70; k += 1) {
      ideal += k === 20 || k === 45 ? 60 : 1000 / 60;
      stamps.push(ideal + next());
    }
    const stats = frameWindowStats(stamps);
    // The rejected rule (interval > 1.5 × the shortest seen) flags most frames.
    const intervals = stamps.slice(1).map((t, k) => t - stamps[k]!);
    const shortest = Math.min(...intervals);
    const naive = intervals.filter((dt) => dt > 1.5 * shortest).length;
    expect(naive).toBeGreaterThan(20);
    expect(stats.longFrames).toBe(2);
    expect(stats.medianMs).toBeGreaterThan(14);
    expect(stats.medianMs).toBeLessThan(19);
    expect(stats.maxMs).toBeGreaterThan(50);
  });

  it("VU-029 measures fps over the last 1 s window only", () => {
    // 2 s at 30 Hz then 1 s at 60 Hz: the window sees only the 60 Hz part.
    const stamps: number[] = [];
    let t = 0;
    while (t < 2000) {
      stamps.push(t);
      t += 1000 / 30;
    }
    while (t < 3000) {
      stamps.push(t);
      t += 1000 / 60;
    }
    const stats = frameWindowStats(stamps);
    expect(stats.fps).toBeGreaterThan(57);
    expect(stats.fps).toBeLessThan(63);
    // Only the one 33 ms interval straddling the rate change is long.
    expect(stats.longFrames).toBe(1);
  });

  it("returns zeros with fewer than two stamps", () => {
    expect(frameWindowStats([])).toEqual({ fps: 0, longFrames: 0, medianMs: 0, maxMs: 0 });
    expect(frameWindowStats([5])).toEqual({ fps: 0, longFrames: 0, medianMs: 0, maxMs: 0 });
  });
});

describe("ratePerSecond", () => {
  it("counts events within the window ending now", () => {
    expect(ratePerSecond([100, 400, 1100, 1500, 1900], 2000)).toBe(3);
    expect(ratePerSecond([], 2000)).toBe(0);
  });
});

describe("FrameRateMonitor", () => {
  it("AU-011 reports fps, batches per second and batch age to the core", () => {
    let now = 0;
    const reports: unknown[] = [];
    const m = new FrameRateMonitor(
      () => now,
      (s) => reports.push(s),
      () => () => undefined,
    );
    for (let k = 0; k <= 60; k += 1) m.noteFrame(k * (1000 / 60));
    for (let k = 0; k < 20; k += 1) {
      now = 200 + k * 40;
      m.noteBatch();
    }
    now = 1000;
    m.publish();
    const s = m.getSnapshot();
    expect(s.active).toBe(true);
    expect(Math.round(s.fps)).toBe(60);
    expect(s.batchesPerSec).toBe(20);
    expect(s.batchAgeMs).toBe(40);
    expect(reports.at(-1)).toEqual(s);
  });

  it("LM-005 on a 144 Hz display capped at 60 reads ~60 fps drawn and ~144 Hz display", () => {
    let now = 0;
    let limit: 0 | 30 | 60 | 120 = 60;
    const m = new FrameRateMonitor(
      () => now,
      () => undefined,
      () => () => undefined,
      () => limit,
    );
    const next = jitter(3, 0.5);
    let t = 0;
    for (; t <= 2000; t += 1000 / 144) m.noteFrame(t + next());
    now = t;
    m.publish();
    let s = m.getSnapshot();
    expect(s.maxFps).toBe(60);
    expect(s.fps).toBeGreaterThan(58);
    expect(s.fps).toBeLessThan(62);
    expect(s.displayHz).toBeGreaterThan(140);
    // Unlimited draws on every display tick.
    limit = 0;
    for (; t <= 4000; t += 1000 / 144) m.noteFrame(t + next());
    now = t;
    m.publish();
    s = m.getSnapshot();
    expect(s.maxFps).toBe(0);
    expect(s.fps).toBeGreaterThan(140);
  });

  it("VU-029 the readout goes idle on stop", () => {
    const reports: { active: boolean }[] = [];
    const m = new FrameRateMonitor(
      () => 0,
      (s) => reports.push(s),
      () => () => undefined,
    );
    m.start();
    expect(m.getSnapshot().active).toBe(true);
    m.stop();
    expect(m.getSnapshot().active).toBe(false);
    expect(reports.at(-1)?.active).toBe(false);
  });
});

describe("formatting", () => {
  it("labels whole fps and explains the long-frame rule in the tooltip", () => {
    expect(formatFps(59.6)).toBe("60 fps");
    const tip = frameRateTooltip({
      active: true,
      fps: 59.6,
      longFrames: 2,
      medianMs: 16.7,
      maxMs: 61,
      batchesPerSec: 30,
      batchAgeMs: 12,
      displayHz: 143.8,
      maxFps: 60,
    });
    expect(tip).toContain("2 long (> 1.5× median 16.7 ms)");
    expect(tip).toContain("30 batches/s · last batch 12 ms ago");
    expect(tip).toContain("limit 60 fps · display 144 Hz");
  });
});
