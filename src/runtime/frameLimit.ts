/**
 * Maximum frame rate (LM-005): one user setting — 30, 60, 120 frames per
 * second or unlimited, default 60, kept between starts — that every render
 * loop in the WebView obeys. `requestAnimationFrame` fires at the display's
 * refresh rate (144 Hz, 165 Hz, 240 Hz on gaming panels); each loop asks a
 * `FrameGate` whether this callback is a frame it may draw.
 *
 * The gate carries the remainder of each interval forward, so on a display
 * that is not a multiple of the limit the long-run rate still averages the
 * limit (144 Hz capped at 60 alternates 2- and 3-vsync gaps, not 3 every time,
 * which would give 48).
 */

import { uiSetting } from "./uiSettings";

export type FrameLimit = 30 | 60 | 120 | 0;

/** 0 means unlimited: draw on every animation frame. */
export const FRAME_LIMITS: readonly FrameLimit[] = [30, 60, 120, 0];
export const DEFAULT_FRAME_LIMIT: FrameLimit = 60;
export const FRAME_LIMIT_KEY = "performance.maxFps";

export function frameLimitLabel(limit: FrameLimit): string {
  return limit === 0 ? "Unlimited" : `${limit} fps`;
}

export function parseFrameLimit(raw: unknown): FrameLimit {
  if (raw === null || raw === undefined || (typeof raw === "string" && raw.trim() === "")) return DEFAULT_FRAME_LIMIT;
  const n = Number(raw);
  return (FRAME_LIMITS as readonly number[]).includes(n) ? (n as FrameLimit) : DEFAULT_FRAME_LIMIT;
}

export const frameLimitStore = uiSetting<FrameLimit>(FRAME_LIMIT_KEY, DEFAULT_FRAME_LIMIT, parseFrameLimit, { sample: 120 });

export function setFrameLimit(limit: FrameLimit): void {
  frameLimitStore.set(limit);
}

/**
 * A callback may run this share of an interval before its slot and still
 * draw: rAF stamps jitter (WebKitGTK by several milliseconds), and a 60 Hz
 * display under a 60 cap must not drop a frame because its stamp came early.
 */
const EARLY_TOLERANCE = 0.25;

export interface FrameGate {
  /** True when the animation frame at `now` (ms) may draw. */
  admit(now: number): boolean;
  /** Forget the cadence (after a pause): the next frame is admitted. */
  reset(): void;
}

/**
 * The cap only binds on a display that is clearly faster than it. At or near
 * the cap (a 60 Hz panel under the default 60) every animation frame draws:
 * gating there can only lose frames to timestamp jitter, never save work.
 */
const BINDING_RATIO = 0.9;
/** Animation-frame gaps longer than this are stalls, not the display's rate. */
const MAX_TICK_GAP_MS = 100;
const TICKS_BEFORE_ESTIMATE = 8;

/**
 * A gate for one render loop; `limit` is read on every frame so a change
 * applies at once. The gate estimates the display's own interval from the
 * callbacks it sees and stands aside while that is within 10 % of the cap's.
 * Otherwise slots are kept on an ideal grid of 1000/limit ms: each admitted
 * frame moves the next slot one interval on, so however the display ticks fall
 * the long-run rate equals the limit. A frame more than one interval late
 * skips the missed slots and keeps the grid's phase, so the frame after a
 * hitch is not dropped as well and there is no burst to catch up.
 */
export function createFrameGate(limit: () => FrameLimit = () => frameLimitStore.getSnapshot()): FrameGate {
  let next = Number.NEGATIVE_INFINITY;
  let lastTick = Number.NEGATIVE_INFINITY;
  let tickMs = 0;
  let ticks = 0;
  return {
    admit(now: number): boolean {
      const gap = now - lastTick;
      lastTick = now;
      if (gap > 0 && gap < MAX_TICK_GAP_MS) {
        tickMs = ticks === 0 ? gap : tickMs * 0.9 + gap * 0.1;
        ticks += 1;
      }
      const cap = limit();
      if (cap === 0) {
        next = Number.NEGATIVE_INFINITY;
        return true;
      }
      const interval = 1000 / cap;
      if (ticks >= TICKS_BEFORE_ESTIMATE && tickMs >= interval * BINDING_RATIO) {
        next = Number.NEGATIVE_INFINITY;
        return true;
      }
      if (now < next - interval * EARLY_TOLERANCE) return false;
      if (!Number.isFinite(next)) next = now + interval;
      else if (now - next > interval) next += (Math.round((now - next) / interval) + 1) * interval;
      else next += interval;
      return true;
    },
    reset(): void {
      next = Number.NEGATIVE_INFINITY;
      lastTick = Number.NEGATIVE_INFINITY;
      tickMs = 0;
      ticks = 0;
    },
  };
}
