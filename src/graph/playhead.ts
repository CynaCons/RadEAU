/**
 * GR-021: the replay playhead. While the Signals view reads a recording whole
 * (GR-017, GR-019) and that same file replays or is paused, every pane draws
 * a vertical line at the replay position. Both clocks count from the file's
 * first frame (signal_samples file mode and replay:position), so the replay
 * time in seconds is the plot's X. Never drawn for a live source, a closed
 * file, an ended replay or outside the X window; it never moves the window.
 */
import type { ReplaySnapshot } from "../runtime/replayStore";
import type { Range, Rect } from "./layout";

/** Stroke of the playhead in CSS px (colour: the accent-primary token). */
export const PLAYHEAD_WIDTH_PX = 1.5;

/** The playhead time in plot X (s), or null when there is none to draw. */
export function playheadTime(sourceFile: string | null, replay: ReplaySnapshot): number | null {
  const { info, position } = replay;
  if (sourceFile === null || info === null || position === null) return null;
  if (info.path !== sourceFile) return null;
  if (position.state === "ended") return null;
  const t = position.tNs / 1e9;
  return Number.isFinite(t) ? t : null;
}

/** X of time `t` in the pane's CSS px, or null outside the X window. */
export function playheadX(t: number | null, xRange: Range, rect: Rect): number | null {
  if (t === null || rect.w <= 0) return null;
  const span = xRange.max - xRange.min;
  if (!(span > 0) || t < xRange.min || t > xRange.max) return null;
  return rect.x + ((t - xRange.min) / span) * rect.w;
}
