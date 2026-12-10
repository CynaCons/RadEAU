import { afterEach, describe, expect, it, vi } from "vitest";
import {
  clampFftSize,
  computeSpectra,
  DbHold,
  estimateSampleRate,
  fftInPlace,
  oneSidedDb,
  resampleZoh,
  SPECTRUM_PERIOD_MS,
  SpectrumStore,
  type SpectrumConfig,
  type SpectrumSource,
} from "./fft";

/** A one-column source shaped like the shared series store. */
function source(t: number[], cols: Record<string, number[]>): SpectrumSource & { version: number } {
  const x = Float64Array.from(t);
  const c = new Map(Object.entries(cols).map(([k, v]) => [k, Float64Array.from(v)]));
  return {
    x,
    length: x.length,
    version: 1,
    column: (id) => c.get(id) ?? null,
    sampled: (id) => (c.has(id) ? new Uint8Array(x.length).fill(1) : null),
  };
}

function sine(fs: number, f: number, amp: number, count: number, dc = 0): { t: number[]; v: number[] } {
  const t: number[] = [];
  const v: number[] = [];
  for (let i = 0; i < count; i++) {
    t.push(i / fs);
    v.push(dc + amp * Math.sin(2 * Math.PI * f * (i / fs)));
  }
  return { t, v };
}

const cfg = (patch: Partial<SpectrumConfig> = {}): SpectrumConfig => ({
  n: 1024,
  autoRate: true,
  rate: 100,
  window: "hann",
  ...patch,
});

describe("FFT pipeline (FF-002)", () => {
  it("a 50 Hz sine sampled at 1 kHz with N = 1024 peaks within one bin of 50 Hz", () => {
    const s = sine(1000, 50, 1, 3000);
    const out = computeSpectra(source(s.t, { a: s.v }), ["a"], cfg());
    expect(out).not.toBeNull();
    expect(out!.fs).toBeCloseTo(1000, 6);
    expect(out!.n).toBe(1024);
    expect(out!.resolution).toBeCloseTo(1000 / 1024, 9);
    expect(out!.span).toBeCloseTo(1.024, 9);
    expect(Math.abs(out!.series[0]!.peakHz - 50)).toBeLessThanOrEqual(out!.resolution);
  });

  it("a 100 Hz stream with a 5 s gap estimates fs within 1 %", () => {
    const t: number[] = [];
    for (let i = 0; i < 300; i++) t.push(i * 0.01);
    for (let i = 0; i < 300; i++) t.push(2.99 + 5 + i * 0.01);
    const fs = estimateSampleRate(Float64Array.from(t), t.length);
    expect(fs).not.toBeNull();
    expect(Math.abs(fs! - 100) / 100).toBeLessThan(0.01);
  });

  it("reads at most 512 stamps and only a signal's own captured rows", () => {
    // 1 kHz rows, of which the signal holds every 10th: its own rate is 100 Hz.
    const t = Float64Array.from({ length: 5000 }, (_, i) => i / 1000);
    const mask = Uint8Array.from({ length: 5000 }, (_, i) => (i % 10 === 0 ? 1 : 0));
    expect(estimateSampleRate(t, t.length)).toBeCloseTo(1000, 6);
    expect(estimateSampleRate(t, t.length, mask)).toBeCloseTo(100, 6);
    // The old half runs at 10 Hz; the newest 512 stamps are all 1 kHz.
    const mixed = Float64Array.from({ length: 2000 }, (_, i) => (i < 1000 ? i / 10 : 100 + (i - 1000) / 1000));
    expect(estimateSampleRate(mixed, mixed.length)).toBeCloseTo(1000, 6);
    expect(estimateSampleRate(Float64Array.of(1), 1)).toBeNull();
  });

  it("clamps a non-power-of-two length down, within 256 and the 65,536 cap", () => {
    expect(clampFftSize(1000)).toBe(512);
    expect(clampFftSize(4096)).toBe(4096);
    expect(clampFftSize(5000)).toBe(4096);
    expect(clampFftSize(100_000)).toBe(65_536);
    expect(clampFftSize(100)).toBe(256);
    expect(clampFftSize(Number.NaN)).toBe(256);
    const s = sine(1000, 50, 1, 3000);
    expect(computeSpectra(source(s.t, { a: s.v }), ["a"], cfg({ n: 3000 }))!.n).toBe(2048);
  });

  it("zero-order-holds onto N uniform points ending at the newest stamp", () => {
    const t = Float64Array.of(0, 1, 2, 3);
    const v = Float64Array.of(Number.NaN, 10, 20, 30);
    const out = new Float64Array(7);
    resampleZoh(t, v, 4, 3, 2, out); // 0.0, 0.5, … 3.0
    expect([...out]).toEqual([10, 10, 10, 10, 20, 20, 30]);
  });

  it("radix-2 matches a direct DFT", () => {
    const n = 16;
    const re = Float64Array.from({ length: n }, (_, i) => Math.sin(i) + 0.3 * Math.cos(3 * i));
    const im = new Float64Array(n);
    const ref = [...re];
    fftInPlace(re, im);
    for (let k = 0; k < n; k++) {
      let sr = 0;
      let si = 0;
      for (let i = 0; i < n; i++) {
        sr += ref[i]! * Math.cos((-2 * Math.PI * k * i) / n);
        si += ref[i]! * Math.sin((-2 * Math.PI * k * i) / n);
      }
      expect(re[k]).toBeCloseTo(sr, 9);
      expect(im[k]).toBeCloseTo(si, 9);
    }
    expect(() => fftInPlace(new Float64Array(12), new Float64Array(12))).toThrow();
  });
});

describe("FFT scaling (FF-003)", () => {
  it("a bin-centred sine reads within 0.5 dB of the documented one-sided scaling", () => {
    // 1 kHz, N = 1024: bin 64 is 62.5 Hz exactly.
    const s = sine(1000, 62.5, 2, 4000, 3);
    const rect = computeSpectra(source(s.t, { a: s.v }), ["a"], cfg({ window: "rect" }))!.series[0]!;
    expect(Math.abs(rect.peakDb - 20 * Math.log10(2))).toBeLessThan(0.5); // 2/N between
    expect(Math.abs(rect.db[0]! - 20 * Math.log10(3))).toBeLessThan(0.5); // 1/N at DC
    const hann = computeSpectra(source(s.t, { a: s.v }), ["a"], cfg())!.series[0]!;
    expect(Math.abs(hann.peakDb - 20 * Math.log10(2 * 0.5))).toBeLessThan(0.5); // Hann coherent gain 0.5
    expect(hann.peakHz).toBeCloseTo(62.5, 6);
  });

  it("scales Nyquist by 1/N", () => {
    const n = 256;
    const re = Float64Array.from({ length: n }, (_, i) => (i % 2 === 0 ? 1 : -1));
    const im = new Float64Array(n);
    fftInPlace(re, im);
    expect(oneSidedDb(re, im)[n / 2]).toBeCloseTo(0, 9);
  });

  it("an all-zero input stays finite near −400 dB", () => {
    const t = Array.from({ length: 2048 }, (_, i) => i / 100);
    const out = computeSpectra(source(t, { a: new Array(2048).fill(0) }), ["a"], cfg())!;
    for (const v of out.series[0]!.db) {
      expect(Number.isFinite(v)).toBe(true);
      expect(v).toBeCloseTo(-400, 6);
    }
  });
});

describe("FFT dB hold (FF-004)", () => {
  it("takes a wider range within one update", () => {
    const h = new DbHold();
    h.update({ min: -80, max: -20 }, 0);
    expect(h.update({ min: -90, max: 0 }, 0.1)).toEqual({ min: -90, max: 0 });
  });

  it("closes 95 % of the gap in about 100 s after the source goes, without oscillating", () => {
    const h = new DbHold();
    h.update({ min: -120, max: 0 }, 0);
    const fit = { min: -60, max: -40 };
    let prev = h.update(fit, 0.1);
    let t95: number | null = null;
    for (let i = 2; i <= 2000; i++) {
      const r = h.update(fit, 0.1);
      expect(r.max).toBeLessThanOrEqual(prev.max); // monotone: never overshoots
      expect(r.max).toBeGreaterThanOrEqual(fit.max);
      expect(r.min).toBeGreaterThanOrEqual(prev.min);
      expect(r.min).toBeLessThanOrEqual(fit.min);
      if (t95 === null && (r.max - fit.max) / 40 <= 0.05) t95 = i * 0.1;
      prev = r;
    }
    expect(t95).not.toBeNull();
    expect(t95!).toBeGreaterThan(95);
    expect(t95!).toBeLessThan(105);
  });

  it("the store resets the hold on N, rate mode, signal set and Reset Y", () => {
    const s = sine(1000, 50, 1, 3000);
    const src = source(s.t, { a: s.v, b: s.v.map((v) => v * 1e-3) });
    const a = src.column("a")!;
    const setAmp = (k: number) => s.v.forEach((v, i) => (a[i] = v * k));
    let now = 0;
    const store = new SpectrumStore(src, () => now);
    store.setSignals(["a"]);
    const changes: [string, () => void][] = [
      ["N", () => store.setConfig({ ...store.getConfig(), n: store.getConfig().n === 1024 ? 2048 : 1024 })],
      ["rate mode", () => store.setConfig({ ...store.getConfig(), autoRate: !store.getConfig().autoRate, rate: 1000 })],
      ["signal set", () => store.setSignals(["b"])],
      ["Reset Y", () => store.resetY()],
    ];
    for (const [, change] of changes) {
      store.setSignals(["a"]);
      setAmp(1);
      store.resetY();
      store.tick();
      const loud = store.getSnapshot()!.yRange.max;
      setAmp(1e-3); // 60 dB quieter
      now += 100;
      store.tick();
      expect(store.getSnapshot()!.yRange.max).toBeGreaterThan(loud - 1); // held
      store.setSignals(["a", "b"]);
      store.setSignals(["a"]); // a set change in between resets as well
      store.tick();
      expect(store.getSnapshot()!.yRange.max).toBeLessThan(loud - 50);
      setAmp(1);
      store.tick();
      setAmp(1e-3);
      store.tick();
      expect(store.getSnapshot()!.yRange.max).toBeGreaterThan(loud - 1);
      change();
      store.tick();
      expect(store.getSnapshot()!.yRange.max).toBeLessThan(loud - 50);
    }
    // The window function alone does not reset the hold.
    setAmp(1);
    store.tick();
    setAmp(1e-3);
    store.setConfig({ ...store.getConfig(), window: "rect" });
    store.tick();
    expect(store.getSnapshot()!.yRange.max).toBeGreaterThan(-10);
  });
});

describe("FFT compute gate and shared result (FF-001, FF-005)", () => {
  afterEach(() => vi.useRealTimers());

  it("a hidden tab runs zero transforms over 60 s; shown, one every 100 ms", () => {
    vi.useFakeTimers();
    const s = sine(1000, 50, 1, 3000);
    const store = new SpectrumStore(source(s.t, { a: s.v }));
    store.setSignals(["a"]);
    vi.advanceTimersByTime(60_000);
    expect(store.transforms).toBe(0);
    store.setActive(true);
    vi.advanceTimersByTime(1_000);
    expect(store.transforms).toBe(1 + 1_000 / SPECTRUM_PERIOD_MS);
    store.setActive(false);
    const after = store.transforms;
    vi.advanceTimersByTime(60_000);
    expect(store.transforms).toBe(after);
  });

  it("both mounts read one result object", () => {
    const s = sine(1000, 50, 1, 3000);
    const store = new SpectrumStore(source(s.t, { a: s.v }));
    store.setSignals(["a"]);
    store.tick();
    const tab = store.getSnapshot();
    const pip = store.getSnapshot();
    expect(tab).not.toBeNull();
    expect(pip).toBe(tab);
    expect(store.transforms).toBe(1);
  });

  it("pause freezes the spectrum", () => {
    const s = sine(1000, 50, 1, 3000);
    const store = new SpectrumStore(source(s.t, { a: s.v }));
    store.setSignals(["a"]);
    store.setPaused(true);
    store.tick();
    expect(store.transforms).toBe(0);
    expect(store.getSnapshot()).toBeNull();
  });
});

describe("detached panel geometry (FF-005)", () => {
  it("defaults to 440 × 300 at (48, 96) and clamps off-screen positions on load", async () => {
    const { clampPip, DEFAULT_PIP, parsePip, PIP_KEEP_PX } = await import("./signalsSettings");
    expect(parsePip(undefined)).toEqual({ x: 48, y: 96, w: 440, h: 300 });
    expect(clampPip(DEFAULT_PIP, 1600, 1000)).toEqual(DEFAULT_PIP);
    // Saved on a larger screen, far to the right and below.
    const far = clampPip(parsePip({ x: 3000, y: 2000, w: 440, h: 300 }), 1600, 1000);
    expect(far.x).toBe(1600 - PIP_KEEP_PX);
    expect(far.y).toBe(1000 - PIP_KEEP_PX);
    // Dragged off the left and top edges.
    const left = clampPip({ x: -5000, y: -40, w: 440, h: 300 }, 1600, 1000);
    expect(left.x + left.w).toBe(PIP_KEEP_PX);
    expect(left.y).toBe(0);
    // Below the minimum size, or a malformed value.
    expect(clampPip({ x: 0, y: 0, w: 100, h: 50 }, 1600, 1000)).toMatchObject({ w: 280, h: 180 });
    expect(parsePip({ x: "a", w: 10 })).toMatchObject({ x: 48, w: 280 });
  });

  it("the FFT settings parse back clamped", async () => {
    const { parseSpectrumConfig } = await import("./signalsSettings");
    expect(parseSpectrumConfig({ n: 3000, autoRate: false, rate: 250, window: "rect" })).toEqual({
      n: 2048,
      autoRate: false,
      rate: 250,
      window: "rect",
    });
    expect(parseSpectrumConfig({ n: 1e9, window: "kaiser" })).toMatchObject({ n: 65_536, window: "hann" });
  });
});
