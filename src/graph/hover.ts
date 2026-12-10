/**
 * Hover pipeline (ZM-003, SRS_graphing §5): the three stages between the
 * DOM's pointer events and the shared cursor.
 *
 * 1. A ~60 Hz throttle: an emission takes a slot on a 1000/60 ms grid, so a
 *    144 Hz or 240 Hz display publishes the cursor at most 60 times a second.
 *    A frame before its slot keeps the event and asks for the next frame.
 *    Each emission moves the slot one interval on (a 144 Hz display then
 *    alternates 2- and 3-frame gaps, ~60/s rather than 48/s); a frame more
 *    than an interval late restarts the grid, so there is no burst. Unlike
 *    the LM-005 frame gate there is no early tolerance: an early slot would
 *    let a second hold 61 emissions.
 * 2. Per-frame coalescing: events between two animation frames collapse into
 *    the latest one; at most one emission per frame.
 * 3. Snapped-index dedup: `SnapDedup` lets the caller skip the whole fan-out
 *    when the snapped row and the origin are unchanged.
 */

/** Hover emissions per second at most (§7 throttles: "hover ~60 Hz"). */
export const HOVER_HZ = 60;
const HOVER_INTERVAL_MS = 1000 / HOVER_HZ;
/** Float rounding only (k × 1000/60 against k × 1000/144); no early tolerance. */
const SLOT_SLACK_MS = 1e-6;

export interface FrameScheduler {
  request(cb: (now: number) => void): number;
  cancel(id: number): void;
}

const animationFrames: FrameScheduler = {
  request: (cb) => requestAnimationFrame(cb),
  cancel: (id) => cancelAnimationFrame(id),
};

export class HoverThrottle<E> {
  private pending: E | null = null;
  private frame = 0;
  /** The next slot (ms, the frames' clock). */
  private slot = Number.NEGATIVE_INFINITY;

  constructor(
    private readonly emit: (event: E) => void,
    private readonly frames: FrameScheduler = animationFrames,
  ) {}

  /** A DOM event: kept as the latest; emitted at the next admitted frame. */
  push(event: E): void {
    this.pending = event;
    if (this.frame === 0) this.frame = this.frames.request(this.tick);
  }

  /** Drops a pending event (pointer left, unmount). */
  cancel(): void {
    this.pending = null;
    if (this.frame !== 0) this.frames.cancel(this.frame);
    this.frame = 0;
  }

  private tick = (now: number): void => {
    this.frame = 0;
    if (this.pending === null) return;
    if (now < this.slot - SLOT_SLACK_MS) {
      this.frame = this.frames.request(this.tick);
      return;
    }
    this.slot = now - this.slot > HOVER_INTERVAL_MS ? now + HOVER_INTERVAL_MS : this.slot + HOVER_INTERVAL_MS;
    const event = this.pending;
    this.pending = null;
    this.emit(event);
  };
}

/** Stage 3: true only when the snapped row or the origin changed. */
export class SnapDedup {
  private index = -2;
  private origin: string | null = null;

  changed(index: number, origin: string | null): boolean {
    if (index === this.index && origin === this.origin) return false;
    this.index = index;
    this.origin = origin;
    return true;
  }

  reset(): void {
    this.index = -2;
    this.origin = null;
  }
}
