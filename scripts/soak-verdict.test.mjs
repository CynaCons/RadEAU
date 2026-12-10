// PF-006 / PF-007: the soak harness verdict math (scripts/soak-verdict.mjs).
import { describe, expect, it } from "vitest";
import {
  GATES,
  evaluate,
  linearFit,
  progressStalls,
  resolveProfile,
  slopeOf,
  toCsv,
} from "./soak-verdict.mjs";

const MB = 1024 * 1024;

/** Samples every `step` s up to `durationS`: rss = base + slope(MB/h)·t. */
function run({ durationS, step = 5, baseMb = 100, mbPerHour = 0, framesPerS = 1000, heapMbPerMin = null }) {
  const out = [];
  for (let t = 0; t <= durationS; t += step) {
    out.push({
      tS: t,
      rssBytes: (baseMb + (mbPerHour * t) / 3600) * MB,
      heapBytes: heapMbPerMin === null ? null : (50 + (heapMbPerMin * t) / 60) * MB,
      frames: framesPerS * t + 1,
    });
  }
  return out;
}

const gate = (verdict, id, prefix) => verdict.gates.find((g) => g.id === id && g.gate.startsWith(prefix));

describe("PF-006 soak profiles", () => {
  it("PF-006: smoke 10 min, hour 60 min, overnight 8 h, each 30 s warm-up and 5 s sampling", () => {
    expect(resolveProfile("smoke")).toMatchObject({ name: "smoke", durationS: 600, warmupS: 30, intervalS: 5 });
    expect(resolveProfile("hour").durationS).toBe(3600);
    expect(resolveProfile("overnight").durationS).toBe(8 * 3600);
    expect(resolveProfile("night").name).toBe("overnight");
    expect(() => resolveProfile("week")).toThrow(/unknown profile/);
  });
});

describe("PF-006 linear fit", () => {
  it("PF-006: recovers an exact line, r2 = 1", () => {
    const fit = linearFit([0, 1, 2, 3], [5, 7, 9, 11]);
    expect(fit.slope).toBeCloseTo(2, 12);
    expect(fit.intercept).toBeCloseTo(5, 12);
    expect(fit.r2).toBeCloseTo(1, 12);
  });

  it("PF-006: a flat series has slope 0; fewer than two points or one x is NaN", () => {
    expect(linearFit([0, 1, 2], [4, 4, 4]).slope).toBe(0);
    expect(linearFit([0], [1]).slope).toBeNaN();
    expect(linearFit([2, 2], [1, 3]).slope).toBeNaN();
  });

  it("PF-006: slopeOf converts bytes to MB per minute and skips the warm-up and missing values", () => {
    const samples = [
      { tS: 0, rssBytes: 900 * MB }, // warm-up spike, ignored
      { tS: 30, rssBytes: 100 * MB },
      { tS: 60, rssBytes: 101 * MB },
      { tS: 90, rssBytes: null },
      { tS: 120, rssBytes: 103 * MB },
    ];
    const s = slopeOf(samples, "rssBytes", 30, 60);
    expect(s.n).toBe(3);
    expect(s.slope).toBeCloseTo(2, 9);
  });
});

describe("PF-006 progress assertion", () => {
  it("PF-006: a sample whose frame count did not rise after the warm-up is a stall", () => {
    const samples = [
      { tS: 0, frames: 0 },
      { tS: 5, frames: 0 }, // warm-up: not judged
      { tS: 30, frames: 10 },
      { tS: 35, frames: 20 },
      { tS: 40, frames: 20 },
      { tS: 45, frames: 30 },
    ];
    expect(progressStalls(samples, 30)).toEqual([{ tS: 40, frames: 20, previous: 20 }]);
  });
});

describe("PF-006 / PF-007 verdict", () => {
  it("PF-006: a flat, progressing hour passes; PF-007 is reported as advisory", () => {
    const v = evaluate(run({ durationS: 3600 }), { target: "headless", profile: resolveProfile("hour") });
    expect(v.pass).toBe(true);
    const release = gate(v, "PF-007", "resident memory slope over the last 7/8");
    expect(release.enforced).toBe(false);
    expect(release.limit).toBe(GATES.releaseMbPerHour.headless);
    expect(release.pass).toBe(true);
  });

  it("PF-006: 80 MB/min resident slope passes under the limit and fails above it", () => {
    const profile = resolveProfile("smoke");
    const at = evaluate(run({ durationS: 600, mbPerHour: 79.9 * 60 }), { target: "headless", profile });
    expect(gate(at, "PF-006", "resident").value).toBeCloseTo(79.9, 6);
    expect(gate(at, "PF-006", "resident").pass).toBe(true);
    const above = evaluate(run({ durationS: 600, mbPerHour: 81 * 60 }), { target: "headless", profile });
    expect(gate(above, "PF-006", "resident").pass).toBe(false);
    expect(above.pass).toBe(false);
  });

  it("PF-006: a JS heap slope above 40 MB/min fails the app run", () => {
    const profile = resolveProfile("smoke");
    const ok = evaluate(run({ durationS: 600, heapMbPerMin: 39.9 }), { target: "app", profile });
    expect(gate(ok, "PF-006", "JS heap").pass).toBe(true);
    const bad = evaluate(run({ durationS: 600, heapMbPerMin: 41 }), { target: "app", profile });
    expect(gate(bad, "PF-006", "JS heap").pass).toBe(false);
    expect(bad.pass).toBe(false);
  });

  it("PF-006: an app run without heap samples records the heap gate as not measured, not failed", () => {
    const v = evaluate(run({ durationS: 600 }), { target: "app", profile: resolveProfile("smoke") });
    const heap = gate(v, "PF-006", "JS heap");
    expect(heap.enforced).toBe(false);
    expect(heap.value).toBeNull();
    expect(v.pass).toBe(true);
  });

  it("PF-006: a stall, an early exit or a short run fails", () => {
    const profile = resolveProfile("smoke");
    const stalled = run({ durationS: 600 });
    stalled[50].frames = stalled[49].frames;
    expect(evaluate(stalled, { target: "headless", profile }).pass).toBe(false);
    expect(evaluate(run({ durationS: 600 }), { target: "headless", profile, exited: "radeau-headless code 1" }).pass).toBe(false);
    const short = evaluate(run({ durationS: 300 }), { target: "headless", profile });
    expect(gate(short, "PF-006", "run completed").pass).toBe(false);
  });

  it("PF-007: overnight enforces 5 MB/h headless over the last 7 h, ignoring the first hour", () => {
    const profile = resolveProfile("overnight");
    // 60 MB of growth in hour 1 (allocator warm-up, ring fill), flat after.
    const samples = run({ durationS: 8 * 3600, step: 60 }).map((s) => ({
      ...s,
      rssBytes: s.rssBytes + Math.min(s.tS, 3600) * (60 / 3600) * MB,
    }));
    const flat = evaluate(samples, { target: "headless", profile });
    const release = gate(flat, "PF-007", "resident memory slope over the last 7/8");
    expect(release.enforced).toBe(true);
    expect(release.value).toBeCloseTo(0, 6);
    expect(flat.pass).toBe(true);

    const leak = evaluate(run({ durationS: 8 * 3600, step: 60, mbPerHour: 6 }), { target: "headless", profile });
    expect(gate(leak, "PF-007", "resident").pass).toBe(false);
    expect(leak.pass).toBe(false);
  });

  it("PF-007: the app limit is 20 MB/h", () => {
    const profile = resolveProfile("overnight");
    const ok = evaluate(run({ durationS: 8 * 3600, step: 60, mbPerHour: 19 }), { target: "app", profile });
    expect(gate(ok, "PF-007", "resident").pass).toBe(true);
    expect(ok.pass).toBe(true);
    const bad = evaluate(run({ durationS: 8 * 3600, step: 60, mbPerHour: 21 }), { target: "app", profile });
    expect(bad.pass).toBe(false);
  });

  it("PF-007: enforceRelease applies the release gate to a shorter profile", () => {
    const v = evaluate(run({ durationS: 3600, mbPerHour: 10 }), {
      target: "headless",
      profile: resolveProfile("hour"),
      enforceRelease: true,
    });
    expect(gate(v, "PF-007", "resident").enforced).toBe(true);
    expect(v.pass).toBe(false);
  });
});

describe("PF-006 evidence CSV", () => {
  it("PF-006: one header from all keys, empty cells for missing values, quoted text", () => {
    const csv = toCsv([
      { tS: 0, rssBytes: 1 },
      { tS: 5, rssBytes: 2, note: "a,b" },
    ]);
    expect(csv).toBe('tS,rssBytes,note\n0,1,\n5,2,"a,b"\n');
  });
});
