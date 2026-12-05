/**
 * Renderer frame-rate readout (VU-029): an animation-frame clock that runs
 * only while a capture or replay session runs, plus frame-batch arrival
 * accounting. The app bar shows `fps`; the automation `ui_stats` method
 * returns the same numbers plus batches per second and batch age (AU-011).
 *
 * A frame is *long* when its interval exceeds 1.5 × the median interval of
 * the 1-second window it falls in. The first cut compared against the
 * shortest interval ever seen, and WebKitGTK's timestamp jitter made almost
 * every frame count as long; the window median is robust to that jitter.
 *
 * LM-005: `fps` counts the frames the app draws, i.e. the animation frames
 * the maximum-frame-rate gate admits; `displayHz` is the raw animation-frame
 * rate (the display's refresh rate while the WebView is visible), so a
 * 144 Hz panel capped at 60 reads fps ≈ 60, displayHz ≈ 144.
 */

import { onFrameBatch, reportUiStats } from "./desktop";
import { createFrameGate, frameLimitStore, type FrameLimit } from "./frameLimit";
import { sessionStore } from "./sessionStore";

/** Sliding window the readout covers. */
export const FRAME_WINDOW_MS = 1000;
/** An interval above this multiple of the window median is a long frame. */
export const LONG_FRAME_FACTOR = 1.5;
/** How often the readout republishes (and reports to the core). */
const PUBLISH_MS = 500;

export interface FrameWindowStats {
  /** Animation frames per second over the window. */
  fps: number;
  /** Frames whose interval exceeded LONG_FRAME_FACTOR × the window median. */
  longFrames: number;
  /** Median frame interval in ms (0 with fewer than two stamps). */
  medianMs: number;
  /** Longest frame interval in the window, ms. */
  maxMs: number;
}

export interface FrameRateSnapshot extends FrameWindowStats {
  /** True while the clock runs (a capture or replay session is running). */
  active: boolean;
  /** Raw animation frames per second (display refresh) over the window. */
  displayHz: number;
  /** The maximum frame rate in force; 0 = unlimited (LM-005). */
  maxFps: FrameLimit;
  /** Frame batches received from the core per second over the window. */
  batchesPerSec: number;
  /** Milliseconds since the last frame batch arrived; null before the first. */
  batchAgeMs: number | null;
}

function median(sorted: readonly number[]): number {
  const n = sorted.length;
  if (n === 0) return 0;
  const mid = n >> 1;
  return n % 2 === 1 ? sorted[mid]! : (sorted[mid - 1]! + sorted[mid]!) / 2;
}

/**
 * Pure window statistics over ascending animation-frame timestamps (ms).
 * Only stamps within `windowMs` of the newest count; intervals are measured
 * between consecutive stamps inside the window.
 */
export function frameWindowStats(
  stamps: readonly number[],
  windowMs: number = FRAME_WINDOW_MS,
): FrameWindowStats {
  const n = stamps.length;
  if (n < 2) return { fps: 0, longFrames: 0, medianMs: 0, maxMs: 0 };
  const newest = stamps[n - 1]!;
  let first = n - 1;
  while (first > 0 && newest - stamps[first - 1]! <= windowMs) first -= 1;
  const intervals: number[] = [];
  for (let k = first + 1; k < n; k += 1) intervals.push(stamps[k]! - stamps[k - 1]!);
  if (intervals.length === 0) return { fps: 0, longFrames: 0, medianMs: 0, maxMs: 0 };
  const sorted = [...intervals].sort((a, b) => a - b);
  const med = median(sorted);
  const threshold = med * LONG_FRAME_FACTOR;
  let longFrames = 0;
  for (const dt of intervals) if (dt > threshold) longFrames += 1;
  const span = newest - stamps[first]!;
  const fps = span > 0 ? (intervals.length * 1000) / span : 0;
  return { fps, longFrames, medianMs: med, maxMs: sorted[sorted.length - 1]! };
}

/** Rate of events (timestamps, ms) within the window ending at `now`. */
export function ratePerSecond(stamps: readonly number[], now: number, windowMs = FRAME_WINDOW_MS): number {
  let count = 0;
  for (let k = stamps.length - 1; k >= 0 && now - stamps[k]! <= windowMs; k -= 1) count += 1;
  return (count * 1000) / windowMs;
}

/** Drops stamps older than the window ending at `now` (in place). */
function prune(stamps: number[], now: number, windowMs: number): void {
  let drop = 0;
  while (drop < stamps.length && now - stamps[drop]! > windowMs) drop += 1;
  if (drop > 0) stamps.splice(0, drop);
}

const IDLE: FrameRateSnapshot = {
  active: false,
  fps: 0,
  longFrames: 0,
  medianMs: 0,
  maxMs: 0,
  batchesPerSec: 0,
  batchAgeMs: null,
  displayHz: 0,
  maxFps: 0,
};

export class FrameRateMonitor {
  private frames: number[] = [];
  private ticks: number[] = [];
  private gate = createFrameGate(() => this.limit());
  private batches: number[] = [];
  private lastBatchAt: number | null = null;
  private raf = 0;
  private timer: ReturnType<typeof setInterval> | null = null;
  private unsubscribeBatches: (() => void) | null = null;
  private snapshot: FrameRateSnapshot = IDLE;
  private listeners = new Set<() => void>();

  constructor(
    private readonly now: () => number = () => performance.now(),
    private readonly report: (s: FrameRateSnapshot) => void = reportUiStats,
    private readonly batchSource: (cb: () => void) => () => void = (cb) => onFrameBatch(cb),
    private readonly limit: () => FrameLimit = () => frameLimitStore.getSnapshot(),
  ) {}

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): FrameRateSnapshot => this.snapshot;

  /** Counts one frame batch from the core (called on every `frames:batch`). */
  noteBatch(): void {
    const t = this.now();
    this.lastBatchAt = t;
    this.batches.push(t);
    if (this.batches.length > 4096) prune(this.batches, t, FRAME_WINDOW_MS);
  }

  /**
   * Records one animation-frame callback at `t` (exposed for tests): always
   * a display tick, and a drawn frame when the frame-rate gate admits it.
   */
  noteFrame(t: number): void {
    this.ticks.push(t);
    if (this.ticks.length > 4096) prune(this.ticks, t, FRAME_WINDOW_MS);
    if (!this.gate.admit(t)) return;
    this.frames.push(t);
    if (this.frames.length > 4096) prune(this.frames, t, FRAME_WINDOW_MS);
  }

  start(): void {
    if (this.timer !== null) return;
    this.frames = [];
    this.ticks = [];
    this.gate.reset();
    this.batches = [];
    this.lastBatchAt = null;
    const loop = (t: number): void => {
      this.noteFrame(t);
      this.raf = requestAnimationFrame(loop);
    };
    if (typeof requestAnimationFrame === "function") this.raf = requestAnimationFrame(loop);
    this.unsubscribeBatches = this.batchSource(() => this.noteBatch());
    this.timer = setInterval(() => this.publish(), PUBLISH_MS);
    this.publish();
  }

  stop(): void {
    if (this.timer === null) return;
    clearInterval(this.timer);
    this.timer = null;
    if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(this.raf);
    this.unsubscribeBatches?.();
    this.unsubscribeBatches = null;
    this.frames = [];
    this.ticks = [];
    this.batches = [];
    this.snapshot = IDLE;
    this.report(IDLE);
    for (const cb of this.listeners) cb();
  }

  /** Recomputes the snapshot from the current window (exposed for tests). */
  publish(): void {
    const now = this.now();
    prune(this.frames, now, FRAME_WINDOW_MS);
    prune(this.ticks, now, FRAME_WINDOW_MS);
    prune(this.batches, now, FRAME_WINDOW_MS);
    const stats = frameWindowStats(this.frames);
    this.snapshot = {
      active: true,
      ...stats,
      batchesPerSec: ratePerSecond(this.batches, now),
      batchAgeMs: this.lastBatchAt === null ? null : Math.max(0, now - this.lastBatchAt),
      displayHz: frameWindowStats(this.ticks).fps,
      maxFps: this.limit(),
    };
    this.report(this.snapshot);
    for (const cb of this.listeners) cb();
  }
}

export const frameRateMonitor = new FrameRateMonitor();

// The clock runs exactly while a session (capture or replay) runs: while
// stopped nothing in the app animates (SRS_visual_ui §4.3).
let wasRunning = false;
sessionStore.subscribe(() => {
  const running = sessionStore.getSnapshot().running;
  if (running === wasRunning) return;
  wasRunning = running;
  if (running) frameRateMonitor.start();
  else frameRateMonitor.stop();
});

/** App-bar label: whole frames per second. */
export function formatFps(fps: number): string {
  return `${Math.round(fps)} fps`;
}

/** Tooltip detail for the app-bar readout. */
export function frameRateTooltip(s: FrameRateSnapshot): string {
  const age = s.batchAgeMs === null ? "no batch yet" : `last batch ${Math.round(s.batchAgeMs)} ms ago`;
  return [
    `${Math.round(s.fps)} frames/s · ${s.longFrames} long (> ${LONG_FRAME_FACTOR}× median ${s.medianMs.toFixed(1)} ms)`,
    `${Math.round(s.batchesPerSec)} batches/s · ${age}`,
    `limit ${s.maxFps === 0 ? "unlimited" : `${s.maxFps} fps`} · display ${Math.round(s.displayHz)} Hz`,
  ].join("\n");
}
