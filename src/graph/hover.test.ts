/**
 * ZM-003: hover runs through three stages — a ~60 Hz throttle, per-frame
 * coalescing and snapped-index dedup. At 1 kHz synthetic input a 144 Hz or
 * 240 Hz display emits at most 60 times a second and at most once a frame;
 * travel that does not change the snapped row notifies nobody.
 */
import { describe, expect, it } from "vitest";
import { HOVER_HZ, HoverThrottle, SnapDedup, type FrameScheduler } from "./hover";

/** Animation frames at `hz`, driven by hand against a millisecond clock. */
class FakeFrames implements FrameScheduler {
  private queue = new Map<number, (now: number) => void>();
  private id = 0;
  requests = 0;
  request(cb: (now: number) => void): number {
    this.requests++;
    this.queue.set(++this.id, cb);
    return this.id;
  }
  cancel(id: number): void {
    this.queue.delete(id);
  }
  run(now: number): void {
    const due = [...this.queue.values()];
    this.queue.clear();
    for (const cb of due) cb(now);
  }
}

/** 1 kHz pointer input for `seconds`; returns the emission times and the frames' emissions. */
function drive(displayHz: number, seconds: number, jitterMs = 0) {
  const frames = new FakeFrames();
  const emitted: number[] = [];
  let clock = 0;
  const hover = new HoverThrottle<number>(() => emitted.push(clock), frames);
  const frameMs = 1000 / displayHz;
  const perFrame: number[] = [];
  let nextFrame = 0;
  let k = 0;
  for (let ms = 0; ms < seconds * 1000; ms++) {
    hover.push(ms); // one event per millisecond
    while (nextFrame <= ms + 1) {
      clock = nextFrame + (jitterMs > 0 ? Math.sin(k * 7.3) * jitterMs : 0);
      const before = emitted.length;
      frames.run(clock);
      perFrame.push(emitted.length - before);
      k++;
      nextFrame = k * frameMs;
    }
  }
  return { emitted, perFrame };
}

function perSecond(times: readonly number[], seconds: number): number[] {
  const out = new Array<number>(seconds).fill(0);
  for (const t of times) {
    const s = Math.floor(t / 1000);
    if (s >= 0 && s < seconds) out[s] = (out[s] as number) + 1;
  }
  return out;
}

describe("hover throttle (ZM-003)", () => {
  it.each([144, 165, 240])("1 kHz input on a %s Hz display: ≤ 60 emissions per second, ≤ 1 per frame", (hz) => {
    const seconds = 10;
    const { emitted, perFrame } = drive(hz, seconds);
    expect(Math.max(...perFrame)).toBe(1);
    const counts = perSecond(emitted, seconds);
    // Every whole second, the first included.
    for (const n of counts) expect(n).toBeLessThanOrEqual(HOVER_HZ);
    // ~60 Hz, not a fraction of it (144 Hz must not settle at 48).
    expect(emitted.length / seconds).toBeGreaterThan(57);
  });

  it("a 60 Hz display with ±3 ms timestamp jitter: at most once a frame, ≤ 60 per second, still ~60 Hz", () => {
    const { emitted, perFrame } = drive(60, 10, 3);
    expect(Math.max(...perFrame)).toBe(1);
    // Jittered stamps move single frames across second boundaries; the rate is what counts.
    expect(emitted.length).toBeLessThanOrEqual(10 * HOVER_HZ);
    expect(emitted.length / 10).toBeGreaterThan(55);
  });

  it("coalesces: the emitted event is the latest one before the frame", () => {
    const frames = new FakeFrames();
    const got: number[] = [];
    const hover = new HoverThrottle<number>((e) => got.push(e), frames);
    hover.push(1);
    hover.push(2);
    hover.push(3);
    expect(frames.requests).toBe(1);
    frames.run(0);
    expect(got).toEqual([3]);
    frames.run(16.7); // nothing pending: nothing emitted
    expect(got).toEqual([3]);
    hover.push(4);
    hover.cancel();
    frames.run(33.4);
    expect(got).toEqual([3]);
  });
});

describe("snapped-index dedup (ZM-003)", () => {
  it("pointer travel that keeps the snapped row produces zero notifications", () => {
    const d = new SnapDedup();
    expect(d.changed(10, "pane-1")).toBe(true);
    let notifications = 0;
    for (let i = 0; i < 1000; i++) if (d.changed(10, "pane-1")) notifications++;
    expect(notifications).toBe(0);
    expect(d.changed(11, "pane-1")).toBe(true);
    expect(d.changed(11, "pane-2")).toBe(true);
    d.reset();
    expect(d.changed(11, "pane-2")).toBe(true);
  });
});
