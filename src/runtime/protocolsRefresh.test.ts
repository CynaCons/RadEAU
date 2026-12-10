// VU-042 / VU-043: the Protocols auto refresh loop.
import { describe, expect, it } from "vitest";
import {
  DEFAULT_REFRESH_PERIOD_MS,
  nextPeriodMs,
  parseAutoRefresh,
  parseRefreshPeriod,
  ProtocolsRefreshLoop,
  refreshCaption,
  type RefreshConditions,
  type RefreshTimers,
} from "./protocolsRefresh";

/** A fake clock: timers fire only when `advance` passes them. */
class FakeTimers implements RefreshTimers {
  t = 0;
  private seq = 0;
  private pending = new Map<number, { at: number; cb: () => void }>();
  now = () => this.t;
  setTimeout = (cb: () => void, ms: number) => {
    const id = ++this.seq;
    this.pending.set(id, { at: this.t + ms, cb });
    return id;
  };
  clearTimeout = (h: unknown) => {
    this.pending.delete(h as number);
  };
  get count(): number {
    return this.pending.size;
  }
  async advance(ms: number): Promise<void> {
    const end = this.t + ms;
    for (;;) {
      let next: [number, { at: number; cb: () => void }] | null = null;
      for (const e of this.pending) if (e[1].at <= end && (!next || e[1].at < next[1].at)) next = e;
      if (!next) break;
      this.pending.delete(next[0]);
      this.t = next[1].at;
      next[1].cb();
      await flush();
    }
    this.t = end;
    await flush();
  }
}

async function flush() {
  for (let i = 0; i < 5; i++) await Promise.resolve();
}

/** A run that takes `durationMs` of fake time, counting starts and overlap. */
function makeRun(timers: FakeTimers, durationMs: () => number) {
  const stats = { starts: [] as number[], active: 0, maxActive: 0 };
  const run = () =>
    new Promise<void>((resolve) => {
      stats.starts.push(timers.t);
      stats.active += 1;
      stats.maxActive = Math.max(stats.maxActive, stats.active);
      timers.setTimeout(() => {
        stats.active -= 1;
        resolve();
      }, durationMs());
    });
  return { run, stats };
}

const live: RefreshConditions = { enabled: true, running: true, visible: true, periodMs: 2000 };

describe("Protocols auto refresh (VU-042)", () => {
  it("parses saved values and falls back to off and 2 s", () => {
    expect(parseAutoRefresh(null)).toBe(false);
    expect(parseAutoRefresh("true")).toBe(true);
    expect(parseRefreshPeriod("5000")).toBe(5000);
    expect(parseRefreshPeriod("1234")).toBe(DEFAULT_REFRESH_PERIOD_MS);
    expect(parseRefreshPeriod(null)).toBe(2000);
  });

  it("runs at once, then every period, never two at a time", async () => {
    const timers = new FakeTimers();
    const { run, stats } = makeRun(timers, () => 100);
    const loop = new ProtocolsRefreshLoop(run, timers);
    loop.update(live);
    await timers.advance(10_050);
    expect(stats.starts).toEqual([0, 2000, 4000, 6000, 8000, 10000]);
    expect(stats.maxActive).toBe(1);
    expect(loop.getSnapshot().lastRefreshAt).toBe(8100);
  });

  it("does nothing while off, stopped or hidden", async () => {
    const timers = new FakeTimers();
    const { run, stats } = makeRun(timers, () => 10);
    const loop = new ProtocolsRefreshLoop(run, timers);
    loop.update({ ...live, enabled: false });
    loop.update({ ...live, enabled: false, running: false });
    await timers.advance(10_000);
    loop.update({ ...live, running: false });
    await timers.advance(10_000);
    loop.update({ ...live, visible: false });
    await timers.advance(10_000);
    expect(stats.starts).toEqual([]);
  });

  it("hiding the view stops the cycle, showing it again runs at once", async () => {
    const timers = new FakeTimers();
    const { run, stats } = makeRun(timers, () => 10);
    const loop = new ProtocolsRefreshLoop(run, timers);
    loop.update(live);
    await timers.advance(2500);
    loop.update({ ...live, visible: false });
    await timers.advance(10_000);
    expect(stats.starts).toEqual([0, 2000]);
    loop.update(live);
    await timers.advance(1);
    expect(stats.starts).toEqual([0, 2000, 12500]);
  });

  it("runs once more when the session stops, then stays idle", async () => {
    const timers = new FakeTimers();
    const { run, stats } = makeRun(timers, () => 50);
    const loop = new ProtocolsRefreshLoop(run, timers);
    loop.update(live);
    await timers.advance(3000);
    loop.update({ ...live, running: false });
    await timers.advance(20_000);
    expect(stats.starts).toEqual([0, 2000, 3000]);
    expect(timers.count).toBe(0);
  });

  it("a stop during a run is followed by one more run after it", async () => {
    const timers = new FakeTimers();
    const { run, stats } = makeRun(timers, () => 500);
    const loop = new ProtocolsRefreshLoop(run, timers);
    loop.update(live);
    await timers.advance(2100); // second run in flight (2000..2500)
    loop.update({ ...live, running: false });
    await timers.advance(10_000);
    expect(stats.starts).toEqual([0, 2000, 2500]);
    expect(stats.maxActive).toBe(1);
  });

  it("a new period applies at once", async () => {
    const timers = new FakeTimers();
    const { run, stats } = makeRun(timers, () => 10);
    const loop = new ProtocolsRefreshLoop(run, timers);
    loop.update(live);
    await timers.advance(500);
    loop.update({ ...live, periodMs: 5000 });
    await timers.advance(10_600);
    expect(stats.starts).toEqual([0, 500, 5500, 10500]);
  });
});

describe("Protocols auto refresh cost guard (VU-043)", () => {
  it("doubles the period while a run takes over half of it, up to 30 s", () => {
    expect(nextPeriodMs(2000, 100)).toBe(2000);
    expect(nextPeriodMs(2000, 1000)).toBe(2000);
    expect(nextPeriodMs(2000, 1001)).toBe(4000);
    expect(nextPeriodMs(1000, 2600)).toBe(8000);
    expect(nextPeriodMs(1000, 60_000)).toBe(30_000);
  });

  it("slows down for slow runs, comes back when runs are fast again, and says so", async () => {
    const timers = new FakeTimers();
    let duration = 1500;
    const { run, stats } = makeRun(timers, () => duration);
    const loop = new ProtocolsRefreshLoop(run, timers);
    loop.update({ ...live, periodMs: 1000 });
    await timers.advance(1600);
    expect(loop.getSnapshot().effectivePeriodMs).toBe(4000);
    const caption = refreshCaption(true, 1000, loop.getSnapshot());
    expect(caption).toContain("every 4 s (slowed from 1 s: a refresh took 1500 ms)");
    duration = 100;
    await timers.advance(4000);
    expect(stats.starts).toEqual([0, 4000, 5000]);
    expect(loop.getSnapshot().effectivePeriodMs).toBe(1000);
    expect(refreshCaption(true, 1000, loop.getSnapshot())).toMatch(/^refreshed \d\d:\d\d:\d\d · every 1 s$/);
  });

  it("has no caption while off", () => {
    expect(
      refreshCaption(false, 2000, { lastRefreshAt: 0, effectivePeriodMs: 2000, lastRunMs: 1 }),
    ).toBeNull();
    expect(
      refreshCaption(true, 2000, { lastRefreshAt: null, effectivePeriodMs: 2000, lastRunMs: null }),
    ).toBe("every 2 s");
  });
});
