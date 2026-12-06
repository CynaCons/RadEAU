import { describe, expect, it } from "vitest";
import { MAX_ROWS, SignalSeriesStore, signalId, type PlotSignal } from "./signalSeries";
import type { SignalBatch } from "./desktop";

const sig = (event: number, signal: string): PlotSignal => ({
  id: signalId(0x1104, event, signal),
  service: 0x1104,
  event,
  signal,
  name: signal,
  unit: "",
  eventName: "E",
  serviceName: "S",
});

const batch = (t: number[], values: (number | null)[][], extra: Partial<SignalBatch> = {}): SignalBatch => ({
  t,
  values,
  next: t.length,
  generation: 0,
  reset: false,
  more: false,
  unknown: [],
  ...extra,
});

describe("signal series store (GR-009)", () => {
  it("fills missing values by zero-order hold, NaN before the first sample", () => {
    const s = new SignalSeriesStore(() => Promise.reject(new Error("unused")));
    const a = sig(1, "a");
    const b = sig(2, "b");
    s.setSignals([a, b]);
    s.apply(batch([0, 1, 2], [[1, null, 3], [null, 10, null]]), [a.id, b.id]);
    expect(Array.from(s.x)).toEqual([0, 1, 2]);
    expect(Array.from(s.column(a.id) ?? [])).toEqual([1, 1, 3]);
    const col = Array.from(s.column(b.id) ?? []);
    expect(Number.isNaN(col[0])).toBe(true);
    expect(col.slice(1)).toEqual([10, 10]);
    expect(s.lastValue(b.id)).toBe(10);
  });

  it("marks the rows a signal was captured in, not the held ones (GR-014)", () => {
    const s = new SignalSeriesStore(() => Promise.reject(new Error("unused")));
    const a = sig(1, "a");
    const b = sig(2, "b");
    s.setSignals([a, b]);
    s.apply(batch([0, 1, 2], [[1, null, 3], [null, 10, null]]), [a.id, b.id]);
    s.apply(batch([3], [[null], [11]]), [a.id, b.id]);
    expect(Array.from(s.sampled(a.id) ?? [])).toEqual([1, 0, 1, 0]);
    expect(Array.from(s.sampled(b.id) ?? [])).toEqual([0, 1, 0, 1]);
    s.clear();
    expect(s.sampled(a.id)?.length).toBe(0);
  });

  it("reports the recording it reads and whether pages are pending (GR-017)", () => {
    const s = new SignalSeriesStore(() => Promise.reject(new Error("unused")));
    const a = sig(1, "a");
    s.setSignals([a]);
    expect(s.sourceFile).toBeNull();
    s.apply(batch([0], [[1]], { file: "/r/radeau-1.pcapng", more: true }), [a.id]);
    expect([s.sourceFile, s.reading]).toEqual(["/r/radeau-1.pcapng", true]);
    s.apply(batch([1], [[2]], { file: "/r/radeau-1.pcapng" }), [a.id]);
    expect(s.reading).toBe(false);
    s.apply(batch([], [[]], { reset: true }), [a.id]);
    expect(s.sourceFile).toBeNull();
  });

  it("drops history on a session reset and reports unknown signals", () => {
    const s = new SignalSeriesStore(() => Promise.reject(new Error("unused")));
    const a = sig(1, "a");
    s.setSignals([a]);
    s.apply(batch([0, 1], [[1, 2]]), [a.id]);
    s.apply(batch([0.5], [[7]], { reset: true, unknown: [0] }), [a.id]);
    expect(Array.from(s.x)).toEqual([0.5]);
    expect(s.isUnknown(a.id)).toBe(true);
  });

  it("grows by doubling and stays bounded by the retention policy", () => {
    const s = new SignalSeriesStore(() => Promise.reject(new Error("unused")));
    const a = sig(1, "a");
    s.setSignals([a]);
    const n = 10_000;
    s.apply(batch(Array.from({ length: n }, (_, i) => i), [Array.from({ length: n }, (_, i) => i)]), [a.id]);
    expect(s.length).toBe(n);
    expect(s.column(a.id)?.[n - 1]).toBe(n - 1);
    expect(MAX_ROWS).toBeGreaterThan(n);
  });

  it("polls the core with the cursor from the previous reply", async () => {
    const queries: unknown[] = [];
    const s = new SignalSeriesStore((q) => {
      queries.push(q);
      return Promise.resolve(batch([1], [[5]], { next: 41, generation: 3 }));
    });
    const a = sig(1, "a");
    const g = globalThis as { window?: unknown };
    const prevWindow = g.window;
    g.window = { __TAURI_INTERNALS__: {} };
    try {
      s.setActive(true);
      s.setSignals([a]);
      await new Promise((r) => setTimeout(r, 150));
    } finally {
      s.setActive(false);
      g.window = prevWindow;
    }
    expect(queries[0]).toEqual({ keys: [{ service: 0x1104, event: 1, signal: "a" }], after: null, generation: null });
    expect(queries[1]).toMatchObject({ after: 41, generation: 3 });
  });
});
