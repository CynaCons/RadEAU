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

import { PersistedValue } from "./persistedValue";

export type FrameLimit = 30 | 60 | 120 | 0;

/** 0 means unlimited: draw on every animation frame. */
export const FRAME_LIMITS: readonly FrameLimit[] = [30, 60, 120, 0];
export const DEFAULT_FRAME_LIMIT: FrameLimit = 60;
export const FRAME_LIMIT_KEY = "radeau.ui.maxFps";

export function frameLimitLabel(limit: FrameLimit): string {
  return limit === 0 ? "Unlimited" : `${limit} fps`;
}

export function parseFrameLimit(raw: string | null | undefined): FrameLimit {
  if (raw === null || raw === undefined || raw.trim() === "") return DEFAULT_FRAME_LIMIT;
  const n = Number(raw);
  return (FRAME_LIMITS as readonly number[]).includes(n) ? (n as FrameLimit) : DEFAULT_FRAME_LIMIT;
}

export const frameLimitStore = new PersistedValue<FrameLimit>(FRAME_LIMIT_KEY, parseFrameLimit, String);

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
 * A gate for one render loop; `limit` is read on every frame so a change
 * applies at once. Slots are kept on an ideal grid of 1000/limit ms: each
 * admitted frame moves the next slot one interval on, so however the display
 * ticks fall the long-run rate equals the limit (or the display rate when
 * that is lower). A frame more than one interval late restarts the grid
 * instead of bursting to catch up.
 */
export function createFrameGate(limit: () => FrameLimit = () => frameLimitStore.getSnapshot()): FrameGate {
  let next = Number.NEGATIVE_INFINITY;
  return {
    admit(now: number): boolean {
      const cap = limit();
      if (cap === 0) {
        next = Number.NEGATIVE_INFINITY;
        return true;
      }
      const interval = 1000 / cap;
      if (now < next - interval * EARLY_TOLERANCE) return false;
      next = now - next > interval ? now + interval : next + interval;
      return true;
    },
    reset(): void {
      next = Number.NEGATIVE_INFINITY;
    },
  };
}
