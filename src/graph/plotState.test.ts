import { describe, expect, it } from "vitest";
import { CursorStore, PlotStore, SERIES_PALETTE } from "./plotState";
import { signalId, type PlotSignal } from "../runtime/signalSeries";

const sig = (name: string): PlotSignal => ({
  id: signalId(1, 2, name),
  service: 1,
  event: 2,
  signal: name,
  name,
  unit: "",
  eventName: "E",
  serviceName: "S",
});

describe("plot state (MG-001, VU-005)", () => {
  it("assigns the first unused palette colour and reclaims freed ones", () => {
    const p = new PlotStore();
    p.assign("pane-1", sig("a"));
    p.assign("pane-1", sig("b"));
    p.assign("pane-1", sig("c"));
    expect(p.getSnapshot().colors.get(sig("c").id)).toBe(SERIES_PALETTE[2]);
    p.remove(sig("b").id);
    p.assign("pane-1", sig("d"));
    expect(p.getSnapshot().colors.get(sig("d").id)).toBe(SERIES_PALETTE[1]);
  });

  it("moves a signal between panes without loss and merges on collapse", () => {
    const p = new PlotStore();
    p.setSplit(true);
    p.assign("pane-1", sig("a"));
    p.assign("pane-2", sig("b"));
    p.assign("pane-2", sig("a"));
    const [one, two] = p.getSnapshot().panes;
    expect(one?.signals.map((s) => s.name)).toEqual([]);
    expect(two?.signals.map((s) => s.name)).toEqual(["b", "a"]);
    p.assign("pane-1", sig("c"));
    p.setSplit(false);
    expect(p.getSnapshot().panes).toHaveLength(1);
    expect(p.getSnapshot().panes[0]?.signals.map((s) => s.name)).toEqual(["c", "b", "a"]);
  });

  it("a zoom or pan writes one shared X range and stops live follow", () => {
    const p = new PlotStore();
    expect(p.getSnapshot().live).toBe(true);
    p.setXRange({ min: 1, max: 2 });
    expect(p.getSnapshot().live).toBe(false);
    expect(p.xRange).toEqual({ min: 1, max: 2 });
    p.setLive(true);
    expect(p.xRange).toBeNull();
  });

  it("clamps the live window to its 5 s minimum", () => {
    const p = new PlotStore();
    p.setWindow(1);
    expect(p.getSnapshot().windowS).toBe(5);
  });
});

describe("shared cursor (MG-002)", () => {
  it("publishes once per distinct value", () => {
    const c = new CursorStore();
    let n = 0;
    c.subscribe(() => n++);
    c.set(1.5, "pane-1");
    c.set(1.5, "pane-1");
    c.set(null, "pane-1");
    expect(n).toBe(2);
  });
});

describe("spectrum toggle (FF-001)", () => {
  it("a newly plotted signal starts on, a move keeps the choice, removal drops it", () => {
    const p = new PlotStore();
    p.setSplit(true);
    p.assign("pane-1", sig("a"));
    p.assign("pane-1", sig("b"));
    expect([...p.getSnapshot().spectrum]).toEqual([sig("a").id, sig("b").id]);
    p.setSpectrum(sig("a").id, false);
    p.assign("pane-2", sig("a"));
    expect(p.getSnapshot().spectrum.has(sig("a").id)).toBe(false);
    p.setSpectrum(sig("zz").id, true); // not plotted: ignored
    expect(p.getSnapshot().spectrum.has(sig("zz").id)).toBe(false);
    p.remove(sig("b").id);
    expect(p.getSnapshot().spectrum.size).toBe(0);
  });

  it("a replaced layout keeps known choices and turns new signals on", () => {
    const p = new PlotStore();
    p.assign("pane-1", sig("a"));
    p.setSpectrum(sig("a").id, false);
    p.replace([{ id: "pane-1", signals: [sig("a"), sig("c")] }], new Set());
    expect([...p.getSnapshot().spectrum]).toEqual([sig("c").id]);
  });
});
