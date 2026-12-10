import { describe, expect, it, vi } from "vitest";
import { PlotStore, SERIES_PALETTE } from "./plotState";
import { applyLayout, startPlotSync, toSyncPanes } from "./plotSync";
import type { PlotApply, PlotSyncPane } from "../runtime/desktop";
import { signalId, type PlotSignal } from "../runtime/signalSeries";

const sig = (name: string): PlotSignal => ({
  id: signalId(1, 2, name),
  service: 1,
  event: 2,
  signal: name,
  name,
  unit: "m/s",
  eventName: "E",
  serviceName: "S",
});

const synced = (name: string, visible = true) => ({ ...sig(name), color: null, visible });

const flush = () => new Promise((r) => setTimeout(r, 0));

describe("plot sync with the core (AU-026, AU-027)", () => {
  it("applies an agent's layout: split, hidden, colours kept for plotted signals", () => {
    const p = new PlotStore();
    p.assign("pane-1", sig("a"));
    const colorA = p.getSnapshot().colors.get(sig("a").id);
    applyLayout(p, {
      revision: 1,
      panes: [
        { id: "pane-1", signals: [synced("b", false)] },
        { id: "pane-2", signals: [synced("a")] },
      ],
    });
    const snap = p.getSnapshot();
    expect(snap.panes.map((x) => x.signals.map((s) => s.name))).toEqual([["b"], ["a"]]);
    expect(snap.colors.get(sig("a").id)).toBe(colorA);
    expect(snap.colors.get(sig("b").id)).toBe(SERIES_PALETTE[1]);
    expect(snap.hidden.has(sig("b").id)).toBe(true);
    const back = toSyncPanes(snap);
    expect(back[0]?.signals[0]).toMatchObject({ signal: "b", visible: false, color: SERIES_PALETTE[1] });
    expect(back[1]?.signals[0]).toMatchObject({ signal: "a", visible: true, color: colorA });
  });

  it("clears and collapses to one pane", () => {
    const p = new PlotStore();
    p.setSplit(true);
    p.assign("pane-2", sig("a"));
    applyLayout(p, { revision: 2, panes: [{ id: "pane-1", signals: [] }] });
    const snap = p.getSnapshot();
    expect(snap.panes).toHaveLength(1);
    expect(snap.colors.size).toBe(0);
  });

  it("reads the core's layout at start, reports changes and echoes the applied revision", async () => {
    const p = new PlotStore();
    const reports: { panes: PlotSyncPane[]; applied: number }[] = [];
    let push: ((a: PlotApply) => void) | null = null;
    const stop = startPlotSync(p, {
      fetchState: () => Promise.resolve({ revision: 3, panes: [{ id: "pane-1", signals: [synced("a")] }] }),
      report: (panes, applied) => reports.push({ panes, applied }),
      onApply: (cb) => {
        push = cb;
        return () => (push = null);
      },
    });
    await flush();
    expect(p.getSnapshot().panes[0]?.signals.map((s) => s.name)).toEqual(["a"]);
    expect(reports.at(-1)?.applied).toBe(3);
    // A user change is reported once per burst.
    const before = reports.length;
    p.assign("pane-1", sig("b"));
    p.toggleVisible(sig("b").id);
    await flush();
    expect(reports.length).toBe(before + 1);
    expect(reports.at(-1)?.panes[0]?.signals.map((s) => s.signal)).toEqual(["a", "b"]);
    // An agent's change arrives as an event; an older revision is ignored.
    push!({ revision: 4, panes: [{ id: "pane-1", signals: [synced("c")] }] });
    push!({ revision: 2, panes: [{ id: "pane-1", signals: [] }] });
    await flush();
    expect(p.getSnapshot().panes[0]?.signals.map((s) => s.name)).toEqual(["c"]);
    expect(reports.at(-1)?.applied).toBe(4);
    stop();
    expect(push).toBeNull();
  });

  it("reports the empty plot at start when the core has nothing newer", async () => {
    const p = new PlotStore();
    const report = vi.fn();
    startPlotSync(p, { fetchState: () => Promise.resolve({ revision: 0, panes: [] }), report, onApply: () => () => {} });
    await flush();
    expect(report).toHaveBeenCalledWith([{ id: "pane-1", signals: [] }], 0);
  });
});
