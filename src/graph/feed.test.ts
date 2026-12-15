/**
 * LM-003: windowed feed and push dedup with recorded skip reasons. A pane's
 * render loop asks `PaneFeed.next` each frame; these tests drive it the same
 * way over the real series store and record into a real diagnostics log.
 */
import { describe, expect, it } from "vitest";
import { SignalSeriesStore } from "../runtime/signalSeries";
import type { SignalBatch } from "../runtime/desktop";
import { DiagnosticsLog, diagnosticsText } from "./engine/diagnostics";
import { FEED_GUARD, PaneFeed, RECOVERY_LOG_MS, widenToSamples, type FeedInput, type FeedSink } from "./feed";

const IDS = ["a", "b"];

function sink(): FeedSink & { log: DiagnosticsLog } {
  const log = new DiagnosticsLog("test");
  return {
    log,
    count: (name, by) => log.count(name, by),
    gauge: (name, value) => {
      log.counters[name] = value;
    },
    note: (level, context, message) => log.log(level, context, message),
  };
}

/** `seconds` of history at `hz` rows per second, starting at `t0`. */
function batch(t0: number, seconds: number, hz: number): SignalBatch {
  const n = Math.round(seconds * hz);
  const t = Array.from({ length: n }, (_, i) => t0 + i / hz);
  return {
    t,
    values: IDS.map(() => t.map((v) => Math.sin(v))),
    next: n,
    generation: 1,
    reset: false,
    more: false,
    unknown: [],
  };
}

function store(seconds: number, hz = 10): SignalSeriesStore {
  const s = new SignalSeriesStore(async () => batch(0, 0, hz));
  s.setSignals(IDS.map((id) => ({ id, service: 1, event: 1, signal: id, name: id, unit: "", eventName: "E", serviceName: "S" })));
  if (seconds > 0) s.apply(batch(0, seconds, hz), IDS);
  return s;
}

function input(patch: Partial<FeedInput> = {}): FeedInput {
  return {
    ids: IDS,
    series: () => IDS.map(() => ({ color: "", visible: true })),
    styleKey: "2:a|b",
    allHidden: false,
    paused: false,
    live: true,
    windowS: 300,
    shared: null,
    now: 0,
    ...patch,
  };
}

describe("windowed feed and push dedup (LM-003)", () => {
  it("static data: zero engine data calls over 600 frames, each skip recorded as unchanged", () => {
    const s = store(60);
    const out = sink();
    const feed = new PaneFeed();
    expect(feed.next(s, input(), out).data).not.toBeNull(); // the first frame feeds
    let fed = 0;
    for (let f = 1; f <= 600; f++) if (feed.next(s, input({ now: f * 16 }), out).data !== null) fed++;
    expect(fed).toBe(0);
    expect(out.log.counters["feed.skip.unchanged"]).toBe(600);
    expect(out.log.counters["feed.data"]).toBe(1);
    // One ring entry for the reason, not one per frame; readable in the text dump.
    expect(out.log.entries().filter((e) => e.message === "skip: unchanged")).toHaveLength(1);
    expect(diagnosticsText(out.log.snapshot())).toContain("counter feed.skip.unchanged: 600");
  });

  it("records the other reasons: no data, all hidden, live off (paused)", () => {
    const out = sink();
    const empty = store(0);
    const f1 = new PaneFeed();
    f1.next(empty, input(), out);
    expect(f1.next(empty, input(), out).skip).toBe("no data");

    const s = store(10);
    const f2 = new PaneFeed();
    const hidden = input({ allHidden: true, styleKey: "2:ah|bh" });
    f2.next(s, hidden, out); // a style change always feeds
    s.apply(batch(10, 1, 10), IDS);
    expect(f2.next(s, hidden, out)).toMatchObject({ data: null, skip: "all hidden" });

    const f3 = new PaneFeed();
    f3.next(s, input({ paused: true }), out);
    s.apply(batch(11, 1, 10), IDS);
    const step = f3.next(s, input({ paused: true }), out);
    expect(step).toMatchObject({ data: null, skip: "live off" });
    // The paused view stays where the pause froze it.
    expect(step.view?.max).toBeCloseTo(10.9, 6);
    expect(f3.next(s, input(), out).data?.x[(f3.next(s, input(), out).current?.length ?? 1) - 1]).toBeCloseTo(11.9, 6);
    for (const r of ["no data", "all hidden", "live off"]) {
      expect(out.log.counters[`feed.skip.${r}`]).toBeGreaterThan(0);
      expect(out.log.entries().map((e) => e.message)).toContain(`skip: ${r}`);
    }
  });

  it("feeds one row beyond each end of the guarded window, also when a row sits exactly on its edge", () => {
    const s = store(100); // rows every 0.1 s, 0 … 99.9
    const out = sink();
    // View 10…30: guarded to 7…33, both edges exactly on rows.
    const step = new PaneFeed().next(s, input({ live: false, shared: { min: 10, max: 30 } }), out);
    const x = step.data?.x as Float64Array;
    expect(x[0]).toBeCloseTo(6.9, 9);
    expect(x[x.length - 1]).toBeCloseTo(33.1, 9);
  });

  it("a paused feed stays frozen at the pause time across a front trim of the store", () => {
    // A store-shaped source that can drop its oldest rows like a full store does.
    let t = Array.from({ length: 100 }, (_, i) => i * 0.1);
    const src = {
      get x() {
        return Float64Array.from(t);
      },
      get length() {
        return t.length;
      },
      structure: 0,
      column: () => Float64Array.from(t, Math.sin),
      sampled: () => null,
    };
    const out = sink();
    const feed = new PaneFeed();
    const paused = input({ paused: true, pausedAt: 9.9, windowS: 5 });
    expect(feed.next(src, paused, out).view?.max).toBeCloseTo(9.9, 9);
    t = [...t, ...Array.from({ length: 50 }, (_, i) => 10 + i * 0.1)]; // new rows behind the pause
    expect(feed.next(src, paused, out)).toMatchObject({ skip: "live off", rows: 100 });
    t = t.slice(20); // the store trims its oldest rows: indices shift, structure bumps
    src.structure += 1;
    const step = feed.next(src, paused, out);
    expect(step.view?.max).toBeCloseTo(9.9, 9);
    expect(step.rows).toBe(80);
  });

  it("new rows feed again; the dedup sees the 4-sample tail, not only the length", () => {
    const s = store(10);
    const out = sink();
    const feed = new PaneFeed();
    feed.next(s, input(), out);
    s.apply(batch(10, 0.1, 10), IDS);
    expect(feed.next(s, input(), out).data).not.toBeNull();
    // Same length and times, changed tail value: the signature still differs.
    const col = s.column("a") as Float64Array;
    col[col.length - 2] = 42;
    expect(feed.next(s, input(), out).data).not.toBeNull();
    expect(feed.next(s, input(), out).data).toBeNull();
  });

  it("feeds the window plus the guard, regardless of how much history the store holds", () => {
    const hz = 10;
    const windowS = 300;
    for (const history of [1_000, 10_000]) {
      const s = store(history, hz);
      // Live: the live window plus the guard on its older side.
      const live = new PaneFeed().next(s, input({ windowS }), sink());
      const liveRows = live.data?.length ?? 0;
      expect(liveRows).toBeGreaterThanOrEqual(windowS * (1 + FEED_GUARD) * hz);
      expect(liveRows).toBeLessThanOrEqual(windowS * (1 + FEED_GUARD) * hz + 3);
      // Explicit range: the range plus 15 % on both sides (≈ window + 30 %).
      const mid = history / 2;
      const ranged = new PaneFeed().next(
        s,
        input({ live: false, shared: { min: mid, max: mid + windowS } }),
        sink(),
      );
      const n = ranged.data?.length ?? 0;
      expect(n).toBeGreaterThanOrEqual(windowS * (1 + 2 * FEED_GUARD) * hz);
      expect(n).toBeLessThanOrEqual(windowS * (1 + 2 * FEED_GUARD) * hz + 3);
      expect(ranged.data?.x[0]).toBeLessThan(mid - windowS * FEED_GUARD);
    }
  });

  it("live streaming: every batch feeds, and the fed rows stay within window + 30 % as history grows", () => {
    const s = store(0);
    const out = sink();
    const feed = new PaneFeed();
    let most = 0;
    let fed = 0;
    for (let sec = 0; sec < 2_000; sec++) {
      s.apply(batch(sec, 1, 10), IDS);
      const step = feed.next(s, input({ now: sec * 1_000 }), out);
      if (step.data !== null) fed++;
      most = Math.max(most, step.current?.length ?? 0);
    }
    expect(fed).toBe(2_000);
    expect(s.length).toBe(20_000);
    expect(most).toBeLessThanOrEqual(300 * (1 + 2 * FEED_GUARD) * 10 + 3);
    expect(out.log.counters["feed.historyRows"]).toBe(20_000);
  });

  it("a pan inside the guarded window feeds nothing; leaving it feeds the new window", () => {
    const s = store(1_000);
    const out = sink();
    const feed = new PaneFeed();
    feed.next(s, input({ live: false, shared: { min: 400, max: 500 } }), out);
    expect(feed.next(s, input({ live: false, shared: { min: 410, max: 510 } }), out).data).toBeNull();
    const step = feed.next(s, input({ live: false, shared: { min: 480, max: 580 } }), out);
    expect(step.data).not.toBeNull();
    expect(step.data?.x[0]).toBeLessThanOrEqual(480 - 100 * FEED_GUARD);
    expect(step.data?.dirty).toBe(true);
  });

  it("one recovery path: an empty live window feeds the whole history, logged at most every 5 s", () => {
    const out = sink();
    const s2 = store(10);
    const f2 = new PaneFeed();
    // A live view always ends at the newest row unless the source's clock
    // runs backwards: the newest row is stamped before all the others.
    const x2 = s2.x;
    for (let i = 0; i < x2.length - 1; i++) x2[i] = 100 + i / 10;
    x2[x2.length - 1] = 0;
    const step = f2.next(s2, input({ now: 0 }), out);
    expect(step.data?.length).toBe(s2.length);
    f2.next(s2, input({ now: 1_000, styleKey: "x" }), out);
    f2.next(s2, input({ now: RECOVERY_LOG_MS, styleKey: "y" }), out);
    // Not live: an empty window is just an empty window.
    const still = new PaneFeed().next(s2, input({ live: false, shared: { min: 45, max: 55 } }), out);
    expect(still.data?.length ?? 0).toBeLessThan(s2.length);
    const logged = out.log.entries().filter((e) => e.message === "empty live window: fed the whole history");
    expect(logged).toHaveLength(2);
    expect(out.log.counters["feed.recoveries"]).toBe(3);
  });
});

describe("feed reaches each signal's nearest captured samples (GR-022)", () => {
  /** 100 s at 10 rows/s: signal a captured every row, b once every 20 s. */
  function slow(): SignalSeriesStore {
    const s = new SignalSeriesStore(async () => batch(0, 0, 10));
    s.setSignals(IDS.map((id) => ({ id, service: 1, event: 1, signal: id, name: id, unit: "", eventName: "E", serviceName: "S" })));
    const t = Array.from({ length: 1000 }, (_, i) => i / 10);
    s.apply(
      {
        t,
        values: [t.map((v) => v), t.map((v, i) => (i % 200 === 0 ? v : null))],
        next: t.length,
        generation: 1,
        reset: false,
        more: false,
        unknown: [],
      },
      IDS,
    );
    return s;
  }

  it("a zoomed window between two samples of a slow signal feeds both samples", () => {
    const s = slow();
    const feed = new PaneFeed();
    // 2 s around t = 50, between b's samples at rows 400 (t 40) and 600 (t 60).
    const step = feed.next(s, input({ live: false, shared: { min: 49, max: 51 } }), sink());
    const d = step.data!;
    const first = d.x[0] as number;
    const last = d.x[d.length - 1] as number;
    expect(first).toBeLessThanOrEqual(40);
    expect(last).toBeGreaterThanOrEqual(60);
    expect(d.marks?.[1]?.[0]).toBe(1);
    expect(d.marks?.[1]?.[d.length - 1]).toBe(1);
  });

  it("does not widen when every signal has a sample at each end, nor past a gap", () => {
    const s = store(60);
    const feed = new PaneFeed();
    const d = feed.next(s, input({ live: false, shared: { min: 20, max: 30 } }), sink()).data!;
    // Guard 1.5 s plus one row on each side, as without GR-022.
    expect(d.x[0]).toBeCloseTo(18.4, 6);
    expect(d.x[d.length - 1]).toBeCloseTo(31.6, 6);
    expect(widenToSamples(s, ["missing"], 10, 20, s.length)).toEqual({ i0: 10, i1: 20 });
  });
});
