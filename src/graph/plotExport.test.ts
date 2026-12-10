import { describe, expect, it, vi } from "vitest";
import { SignalSeriesStore, signalId, type PlotSignal } from "../runtime/signalSeries";
import type { SignalBatch } from "../runtime/desktop";
import { PlotStore } from "./plotState";
import {
  answerExport,
  buildPaneCsv,
  columnHeader,
  currentPaneCsv,
  defaultCsvName,
  formatCsvSummary,
  formatValue,
  TIME_HEADER,
} from "./plotExport";

const sig = (event: number, name: string, unit: string): PlotSignal => ({
  id: signalId(0x1104, event, name),
  service: 0x1104,
  event,
  signal: name,
  name,
  unit,
  eventName: "E",
  serviceName: "S",
});

const batch = (t: number[], values: (number | null)[][]): SignalBatch => ({
  t,
  values,
  next: t.length,
  generation: 0,
  reset: false,
  more: false,
  unknown: [],
});

const speed = sig(1, "VehicleSpeed", "km/h");
const rpm = sig(2, "EngineRpm", "rpm");
const raw = sig(3, "Counter", "");

/** Six rows on one axis: speed at 0, 2, 4; rpm at 1, 4; counter at 5. */
function store(): SignalSeriesStore {
  const s = new SignalSeriesStore(() => Promise.reject(new Error("unused")));
  s.setSignals([speed, rpm, raw]);
  s.apply(
    batch(
      [0, 0.5, 1, 1.5, 2, 2.5],
      [
        [10, null, 12.5, null, 14, null],
        [null, 800, null, null, 900, null],
        [null, null, null, null, null, 7],
      ],
    ),
    [speed.id, rpm.id, raw.id],
  );
  return s;
}

describe("pane CSV of the visible window (MG-004)", () => {
  it("time first, then one `name [unit]` column per visible signal of the pane", () => {
    const out = buildPaneCsv([speed, rpm, raw], new Set(), store(), { min: 0, max: 10 });
    expect(out.columns).toEqual([TIME_HEADER, "VehicleSpeed [km/h]", "EngineRpm [rpm]", "Counter"]);
    expect(out.csv.split("\n")[0]).toBe("time [s],VehicleSpeed [km/h],EngineRpm [rpm],Counter");
    expect(columnHeader({ name: "a,b", unit: "" })).toBe("a,b");
    const quoted = buildPaneCsv([sig(4, 'say "hi", x', "m")], new Set(), store(), { min: 0, max: 1 });
    expect(quoted.csv.split("\n")[0]).toBe('time [s],"say ""hi"", x [m]"');
  });

  it("row count = captured samples in the window; held cells are empty, never repeated", () => {
    const out = buildPaneCsv([speed, rpm], new Set(), store(), { min: 0, max: 10 });
    // Rows carrying speed or rpm: 0, 0.5, 1, 2 (1.5 and 2.5 carry neither).
    expect(out.rows).toBe(4);
    expect(out.csv).toBe(
      [
        "time [s],VehicleSpeed [km/h],EngineRpm [rpm]",
        "0.000000,10,",
        "0.500000,,800",
        "1.000000,12.5,",
        "2.000000,14,900",
        "",
      ].join("\n"),
    );
  });

  it("cuts the shown X window (bounds inclusive) and leaves hidden signals out", () => {
    const s = store();
    const out = buildPaneCsv([speed, rpm], new Set([rpm.id]), s, { min: 0.5, max: 2 });
    expect(out.columns).toEqual([TIME_HEADER, "VehicleSpeed [km/h]"]);
    expect(out.csv.split("\n").slice(1, -1)).toEqual(["1.000000,12.5", "2.000000,14"]);
    expect(out.rows).toBe(2);
    // No window (no data) or no visible signal: the header alone.
    expect(buildPaneCsv([speed], new Set(), s, null)).toEqual({
      csv: "time [s],VehicleSpeed [km/h]\n",
      rows: 0,
      columns: [TIME_HEADER, "VehicleSpeed [km/h]"],
    });
    expect(buildPaneCsv([speed], new Set([speed.id]), s, { min: 0, max: 9 }).rows).toBe(0);
  });

  it("takes the window the panes show: the live window, or the shared range", () => {
    const s = store();
    const plot = new PlotStore();
    plot.setSplit(true);
    plot.assign("pane-1", speed);
    plot.assign("pane-2", rpm);
    plot.setWindow(5); // live: last 5 s = everything here
    expect(currentPaneCsv(2, plot, s)?.rows).toBe(2);
    expect(currentPaneCsv(1, plot, s)?.rows).toBe(3);
    expect(currentPaneCsv(3, plot, s)).toBeNull();
    // Zoomed (live off): the shared range both panes show.
    plot.setXRange({ min: 0.75, max: 2.25 });
    expect(currentPaneCsv(1, plot, s)?.csv.split("\n").slice(1, -1)).toEqual(["1.000000,12.5", "2.000000,14"]);
    expect(currentPaneCsv(2, plot, s)?.rows).toBe(1);
  });

  it("MG-004: while paused it exports what the frozen chart shows, not the rows received since", () => {
    const s = store();
    const plot = new PlotStore();
    plot.assign("pane-1", speed);
    plot.setWindow(5);
    // Paused when the newest row was at 1 s; rows up to 2.5 s arrived since.
    plot.setPaused(true, 1);
    expect(currentPaneCsv(1, plot, s)?.csv.split("\n").slice(1, -1)).toEqual(["0.000000,10", "1.000000,12.5"]);
    // A zoom while paused cannot reach past the frozen rows either.
    plot.setXRange({ min: 0, max: 2.5 });
    expect(currentPaneCsv(1, plot, s)?.rows).toBe(2);
    plot.setPaused(false);
    plot.setLive(true);
    expect(currentPaneCsv(1, plot, s)?.rows).toBe(3);
  });

  it("writes values without scaling noise, at full double precision otherwise", () => {
    expect(formatValue(204 * 0.1)).toBe("20.4");
    expect(formatValue(0.007)).toBe("0.007");
    expect(formatValue(-1234567.891)).toBe("-1234567.891");
    expect(formatValue(1e-9)).toBe("1e-9");
  });

  it("names the file by pane and time and sums it up", () => {
    expect(defaultCsvName(2, new Date(2026, 11, 10, 9, 5, 7))).toBe("radeau-signals-pane2-20261210-090507.csv");
    expect(formatCsvSummary({ rows: 12345, bytes: 4096 })).toBe("Exported 12,345 rows · 4 KB");
  });

  it("answers an agent's plot:export with the button's CSV and its request id", async () => {
    const write = vi.fn(() => Promise.resolve({ pane: 1, path: "/tmp/a.csv", rows: 4, columns: [], bytes: 1 }));
    const built = buildPaneCsv([speed, rpm], new Set(), store(), { min: 0, max: 10 });
    await answerExport({ id: 7, pane: 1, path: "/tmp/a.csv" }, write, () => built);
    expect(write).toHaveBeenCalledWith({ request: 7, pane: 1, path: "/tmp/a.csv", ...built });
    // A pane the view no longer has still answers (header only), so the agent is not left waiting.
    await answerExport({ id: 8, pane: 2, path: "/tmp/b.csv" }, write, () => null);
    expect(write).toHaveBeenLastCalledWith({
      request: 8,
      pane: 2,
      path: "/tmp/b.csv",
      csv: "time [s]\n",
      rows: 0,
      columns: [TIME_HEADER],
    });
  });
});
