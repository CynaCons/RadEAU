/**
 * The frequency-domain view's one compute module (SRS_graphing §9,
 * FF-001..FF-005): sample-rate estimate, zero-order-hold resample, window,
 * radix-2 transform, one-sided dB scaling, the asymmetric dB hold and the
 * 100 ms recompute timer gated on visibility. It produces one result object
 * that both mounts (the FFT tab and the picture-in-picture panel) render:
 * compute once, render twice.
 *
 * Scaling (FF-003): magnitudes are |X_k|/N at DC and Nyquist and 2|X_k|/N
 * between, on the windowed samples, with no window-gain correction; a
 * bin-centred sine of amplitude A therefore reads 20·log10(A·g) dB where g is
 * the window's coherent gain (0.5 for Hann, 1 for rectangular). Magnitudes
 * are floored at 1e-20 before 20·log10, so silence reads −400 dB, never −∞.
 */
import type { Range } from "./layout";
import { signalSeries } from "../runtime/signalSeries";

/** Transform lengths offered in the rail (FF-002). */
export const FFT_SIZES = [256, 512, 1024, 2048, 4096] as const;
export const MIN_FFT_SIZE = 256;
/** Programmatic hard cap (FF-002). */
export const MAX_FFT_SIZE = 65_536;
/** Timestamps the rate estimate looks at (FF-002). */
export const RATE_STAMPS = 512;
/** Floor before 20·log10 (FF-003). */
export const MAG_FLOOR = 1e-20;
/** Held dB range decay, per second (FF-004). */
export const DECAY_PER_S = 0.03;
/** Recompute period (FF-001). */
export const SPECTRUM_PERIOD_MS = 100;
/** Rows walked back at most when looking for a sparse signal's stamps. */
const MAX_WALK_ROWS = 200_000;
/** Dynamic range the fitted dB axis shows below the highest bin. */
const MAX_DYNAMIC_DB = 160;
const MIN_SPAN_DB = 20;
const PAD_DB = 3;

export type FftWindow = "hann" | "rect";

/** Any length: the largest power of two not above it, within [256, 65536]. */
export function clampFftSize(n: number): number {
  if (!Number.isFinite(n) || n <= MIN_FFT_SIZE) return MIN_FFT_SIZE;
  const capped = Math.min(Math.floor(n), MAX_FFT_SIZE);
  return 2 ** Math.floor(Math.log2(capped));
}

/**
 * fs = 1 / median positive delta over the newest ≤ 512 stamps (FF-002). With
 * a mask, only rows marked 1 count (a signal's own captured samples on the
 * shared time axis). Null when fewer than two distinct stamps exist.
 */
export function estimateSampleRate(
  t: ArrayLike<number>,
  len: number,
  mask?: ArrayLike<number> | null,
  maxStamps = RATE_STAMPS,
): number | null {
  const stamps: number[] = [];
  const stop = Math.max(0, len - MAX_WALK_ROWS);
  for (let i = len - 1; i >= stop && stamps.length < maxStamps; i--) {
    if (mask && !mask[i]) continue;
    const v = t[i] as number;
    if (Number.isFinite(v)) stamps.push(v);
  }
  const deltas: number[] = [];
  for (let i = 1; i < stamps.length; i++) {
    const d = (stamps[i - 1] as number) - (stamps[i] as number);
    if (d > 0) deltas.push(d);
  }
  if (deltas.length === 0) return null;
  deltas.sort((a, b) => a - b);
  const mid = deltas.length >> 1;
  const median =
    deltas.length % 2 === 1 ? (deltas[mid] as number) : ((deltas[mid - 1] as number) + (deltas[mid] as number)) / 2;
  return median > 0 ? 1 / median : null;
}

/**
 * Zero-order-hold resample of (t, v) onto `out.length` uniform points spaced
 * 1/fs and ending at `tEnd`, with one advancing index (FF-002). Points before
 * the first finite value take that value; a non-finite value holds the last
 * finite one.
 */
export function resampleZoh(
  t: ArrayLike<number>,
  v: ArrayLike<number>,
  len: number,
  tEnd: number,
  fs: number,
  out: Float64Array,
): void {
  const n = out.length;
  const tStart = tEnd - (n - 1) / fs;
  // Last row at or before tStart (binary search; t is monotonic).
  let lo = 0;
  let hi = len - 1;
  let idx = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if ((t[mid] as number) <= tStart) {
      idx = mid;
      lo = mid + 1;
    } else hi = mid - 1;
  }
  let cur = NaN;
  for (let i = Math.max(0, idx); i < len && !Number.isFinite(cur); i++) cur = v[i] as number;
  if (!Number.isFinite(cur)) cur = 0;
  if (idx >= 0 && Number.isFinite(v[idx])) cur = v[idx] as number;
  let i = idx + 1;
  for (let k = 0; k < n; k++) {
    const tk = tStart + k / fs;
    while (i < len && (t[i] as number) <= tk) {
      const x = v[i] as number;
      if (Number.isFinite(x)) cur = x;
      i++;
    }
    out[k] = cur;
  }
}

const windows = new Map<string, Float64Array>();

/** Symmetric Hann or rectangular window of length n, cached. */
export function windowFn(kind: FftWindow, n: number): Float64Array {
  const key = `${kind}:${n}`;
  let w = windows.get(key);
  if (!w) {
    w = new Float64Array(n);
    for (let i = 0; i < n; i++) w[i] = kind === "hann" ? 0.5 - 0.5 * Math.cos((2 * Math.PI * i) / (n - 1)) : 1;
    windows.set(key, w);
  }
  return w;
}

/** In-place iterative radix-2 Cooley-Tukey over separate f64 re/im arrays (FF-002). */
export function fftInPlace(re: Float64Array, im: Float64Array): void {
  const n = re.length;
  if (n !== im.length || (n & (n - 1)) !== 0) throw new Error(`fft length ${n} is not a power of two`);
  for (let i = 1, j = 0; i < n; i++) {
    let bit = n >> 1;
    for (; j & bit; bit >>= 1) j ^= bit;
    j ^= bit;
    if (i < j) {
      const tr = re[i] as number;
      re[i] = re[j] as number;
      re[j] = tr;
      const ti = im[i] as number;
      im[i] = im[j] as number;
      im[j] = ti;
    }
  }
  for (let size = 2; size <= n; size <<= 1) {
    const half = size >> 1;
    const ang = (-2 * Math.PI) / size;
    const wr = Math.cos(ang);
    const wi = Math.sin(ang);
    for (let start = 0; start < n; start += size) {
      let cr = 1;
      let ci = 0;
      for (let k = 0; k < half; k++) {
        const a = start + k;
        const b = a + half;
        const br = re[b] as number;
        const bi = im[b] as number;
        const xr = br * cr - bi * ci;
        const xi = br * ci + bi * cr;
        re[b] = (re[a] as number) - xr;
        im[b] = (im[a] as number) - xi;
        re[a] = (re[a] as number) + xr;
        im[a] = (im[a] as number) + xi;
        const ncr = cr * wr - ci * wi;
        ci = cr * wi + ci * wr;
        cr = ncr;
      }
    }
  }
}

/** One-sided dB magnitudes, n/2 + 1 bins: 1/N at DC and Nyquist, 2/N between (FF-003). */
export function oneSidedDb(re: Float64Array, im: Float64Array): Float64Array {
  const n = re.length;
  const bins = n / 2 + 1;
  const out = new Float64Array(bins);
  for (let k = 0; k < bins; k++) {
    const scale = k === 0 || k === n / 2 ? 1 / n : 2 / n;
    const mag = Math.hypot(re[k] as number, im[k] as number) * scale;
    out[k] = 20 * Math.log10(Math.max(mag, MAG_FLOOR));
  }
  return out;
}

/**
 * The asymmetric dB hold (FF-004): a wider fit is taken at once; a narrower
 * one is approached by `held = fit + (held − fit) · exp(−0.03 · dt)`, which
 * is monotone (never overshoots) and closes 95 % of the gap in ~100 s.
 */
export class DbHold {
  private held: Range | null = null;

  reset(): void {
    this.held = null;
  }

  update(fit: Range, dtS: number): Range {
    const h = this.held;
    if (h === null) {
      this.held = fit;
      return fit;
    }
    const k = Math.exp(-DECAY_PER_S * Math.max(0, dtS));
    const max = fit.max >= h.max ? fit.max : fit.max + (h.max - fit.max) * k;
    const min = fit.min <= h.min ? fit.min : fit.min + (h.min - fit.min) * k;
    this.held = { min, max };
    return this.held;
  }
}

/** The dB range a set of spectra asks for: padded, at most 160 dB deep. */
export function fitDb(spectra: readonly Float64Array[]): Range | null {
  let lo = Infinity;
  let hi = -Infinity;
  for (const s of spectra) {
    for (let i = 0; i < s.length; i++) {
      const v = s[i] as number;
      if (v < lo) lo = v;
      if (v > hi) hi = v;
    }
  }
  if (!Number.isFinite(lo) || !Number.isFinite(hi)) return null;
  lo = Math.max(lo, hi - MAX_DYNAMIC_DB);
  let min = lo - PAD_DB;
  let max = hi + PAD_DB;
  if (max - min < MIN_SPAN_DB) {
    const mid = (max + min) / 2;
    min = mid - MIN_SPAN_DB / 2;
    max = mid + MIN_SPAN_DB / 2;
  }
  return { min, max };
}

// ── The store: config, gate, timer, the one result object ──────────────────

export interface SpectrumConfig {
  /** Transform length; clamped down to a power of two (FF-002). */
  readonly n: number;
  /** Estimate fs from the data (FF-002) or use `rate`. */
  readonly autoRate: boolean;
  /** Manual sample rate, Hz. */
  readonly rate: number;
  readonly window: FftWindow;
}

export const DEFAULT_SPECTRUM_CONFIG: SpectrumConfig = { n: 1024, autoRate: true, rate: 100, window: "hann" };

export interface SpectrumSeries {
  readonly id: string;
  readonly db: Float64Array;
  /** Strongest bin above DC's main lobe. */
  readonly peakHz: number;
  readonly peakDb: number;
}

export interface SpectrumResult {
  /** Bumped per transform pass; mounts redraw on change. */
  readonly seq: number;
  readonly n: number;
  /** Rate the transform used, Hz. */
  readonly fs: number;
  /** The auto estimate (highest of the signals'), or null with none. */
  readonly estimatedFs: number | null;
  /** fs / N, Hz per bin. */
  readonly resolution: number;
  /** N / fs, seconds the transform spans. */
  readonly span: number;
  readonly freqs: Float64Array;
  readonly series: readonly SpectrumSeries[];
  /** The held dB range both mounts draw (FF-004). */
  readonly yRange: Range;
}

/** What the store reads: the shared series store satisfies it. */
export interface SpectrumSource {
  readonly x: Float64Array;
  readonly length: number;
  readonly version: number;
  column(id: string): Float64Array | null;
  sampled(id: string): Uint8Array | null;
}

/**
 * One transform pass over the given signals. Auto rate takes the highest of
 * the signals' own estimates, so no signal aliases on the shared frequency
 * axis; every signal is resampled onto N points ending at the newest stamp.
 */
export function computeSpectra(
  source: SpectrumSource,
  ids: readonly string[],
  config: SpectrumConfig,
): Omit<SpectrumResult, "seq" | "yRange"> | null {
  const len = source.length;
  if (len < 2 || ids.length === 0) return null;
  const n = clampFftSize(config.n);
  const x = source.x;
  let estimatedFs: number | null = null;
  const usable: string[] = [];
  for (const id of ids) {
    if (!source.column(id)) continue;
    const fs = estimateSampleRate(x, len, source.sampled(id));
    if (fs === null) continue;
    usable.push(id);
    if (estimatedFs === null || fs > estimatedFs) estimatedFs = fs;
  }
  const fs = config.autoRate ? estimatedFs : config.rate > 0 && Number.isFinite(config.rate) ? config.rate : null;
  if (fs === null || usable.length === 0) return null;
  const tEnd = x[len - 1] as number;
  const w = windowFn(config.window, n);
  const re = new Float64Array(n);
  const im = new Float64Array(n);
  const series: SpectrumSeries[] = [];
  for (const id of usable) {
    const col = source.column(id) as Float64Array;
    resampleZoh(x, col, len, tEnd, fs, re);
    for (let i = 0; i < n; i++) re[i] = (re[i] as number) * (w[i] as number);
    im.fill(0);
    fftInPlace(re, im);
    const db = oneSidedDb(re, im);
    // The peak is sought above DC's main lobe (2 bins wide under Hann).
    const first = config.window === "hann" ? 2 : 1;
    let peak = first;
    for (let k = first + 1; k < db.length; k++) if ((db[k] as number) > (db[peak] as number)) peak = k;
    series.push({ id, db, peakHz: (peak * fs) / n, peakDb: db[peak] as number });
  }
  const bins = n / 2 + 1;
  const freqs = new Float64Array(bins);
  for (let k = 0; k < bins; k++) freqs[k] = (k * fs) / n;
  return { n, fs, estimatedFs, resolution: fs / n, span: n / fs, freqs, series };
}

/**
 * The spectrum's state outside React. A 100 ms timer runs only while some
 * mount is visible (the FFT tab of the shown Signals view, or the open PiP
 * panel): hidden, it runs zero transforms (FF-001). Both mounts render the
 * same result object (FF-005).
 */
export class SpectrumStore {
  private listeners = new Set<() => void>();
  private timer: ReturnType<typeof setInterval> | null = null;
  private active = false;
  private paused = false;
  private ids: readonly string[] = [];
  private config: SpectrumConfig = DEFAULT_SPECTRUM_CONFIG;
  private hold = new DbHold();
  private lastAt: number | null = null;
  private result: SpectrumResult | null = null;
  private seq = 0;
  /** Transform passes run so far (FF-001 acceptance reads it). */
  transforms = 0;

  constructor(
    private readonly source: SpectrumSource = signalSeries,
    private readonly now: () => number = () => Date.now(),
  ) {}

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): SpectrumResult | null => this.result;

  getConfig(): SpectrumConfig {
    return this.config;
  }

  /** Visibility gate: the timer exists only while some mount is shown. */
  setActive(active: boolean): void {
    if (active === this.active) return;
    this.active = active;
    if (active) {
      this.tick();
      this.timer = setInterval(() => this.tick(), SPECTRUM_PERIOD_MS);
    } else if (this.timer !== null) {
      clearInterval(this.timer);
      this.timer = null;
    }
  }

  /** The plot's pause freezes the spectrum too. */
  setPaused(paused: boolean): void {
    this.paused = paused;
  }

  /** Signals with their spectrum toggle on; a new set resets the hold. */
  setSignals(ids: readonly string[]): void {
    if (ids.join("|") === this.ids.join("|")) return;
    this.ids = ids.slice();
    this.resetY();
  }

  /** N, rate mode and the manual rate reset the hold; the window does not. */
  setConfig(config: SpectrumConfig): void {
    const prev = this.config;
    if (
      prev.n === config.n &&
      prev.autoRate === config.autoRate &&
      prev.rate === config.rate &&
      prev.window === config.window
    ) {
      return;
    }
    this.config = config;
    if (
      clampFftSize(prev.n) !== clampFftSize(config.n) ||
      prev.autoRate !== config.autoRate ||
      (!config.autoRate && prev.rate !== config.rate)
    ) {
      this.resetY();
    } else if (this.active) this.tick();
  }

  /** Manual reset of the held dB range (Reset Y). */
  resetY(): void {
    this.hold.reset();
    this.lastAt = null;
    if (this.active) this.tick();
  }

  /** One recompute; public for tests and the gate's first paint. */
  tick(): void {
    if (this.paused) return;
    const now = this.now();
    const out = computeSpectra(this.source, this.ids, this.config);
    if (out === null) {
      if (this.result !== null) {
        this.result = null;
        this.emit();
      }
      return;
    }
    this.transforms += 1;
    const dt = this.lastAt === null ? 0 : (now - this.lastAt) / 1000;
    this.lastAt = now;
    const fit = fitDb(out.series.map((s) => s.db)) ?? { min: -100, max: 0 };
    this.seq += 1;
    this.result = { ...out, seq: this.seq, yRange: this.hold.update(fit, dt) };
    this.emit();
  }

  private emit(): void {
    for (const cb of this.listeners) cb();
  }
}

/** The bin under the pointer in either mount, shared by chip and rows. */
export class SpectrumCursor {
  private bin: number | null = null;
  private listeners = new Set<() => void>();
  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };
  getSnapshot = (): number | null => this.bin;
  set(bin: number | null): void {
    if (bin === this.bin) return;
    this.bin = bin;
    for (const cb of this.listeners) cb();
  }
}

export const spectrumStore = new SpectrumStore();
export const spectrumCursor = new SpectrumCursor();
