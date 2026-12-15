// @vitest-environment happy-dom
/**
 * GR-024: the measurement readout sizes to its content (values never cut by
 * a long name) and shows compu scale texts; the legend's value cells and name
 * tooltip show them too.
 */
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { catalogStore } from "../runtime/catalogStore";
import type { CatalogService } from "../runtime/desktop";
import { signalId, signalSeries, type PlotSignal } from "../runtime/signalSeries";
import { resumeView, suspendView } from "../shell/viewLifecycle";
import { LegendNameTooltip, SignalsView } from "../views/SignalsView";
import { MeasureReadout } from "./MeasureReadout";
import { measureStore } from "./measure";
import { cursorStore, plotStore } from "./plotState";

const LONG = "GearSelectedByTheDriverAtTheShiftLeverWithAVeryLongNameIndeed";
const services: CatalogService[] = [
  {
    serviceId: 0x1234,
    name: "Chassis",
    instanceId: 1,
    methods: [],
    events: [
      {
        eventId: 0x8001,
        name: "Status",
        signals: [
          {
            name: LONG,
            byteOffset: 0,
            byteLen: 1,
            base: "uint8",
            factor: 1,
            offset: 0,
            unit: "",
            valueTable: { "0": "Park", "1": "Reverse", "2": "Neutral", "3": "Drive" },
          },
          { name: "Speed", byteOffset: 1, byteLen: 2, base: "uint16", factor: 0.01, offset: 0, unit: "m/s" },
        ],
      },
    ],
  },
];
const plot = (name: string, unit = ""): PlotSignal => ({
  id: signalId(0x1234, 0x8001, name),
  service: 0x1234,
  event: 0x8001,
  signal: name,
  name,
  unit,
  eventName: "Status",
  serviceName: "Chassis",
});
const gear = plot(LONG);
const kebab = (s: string) => s.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`);
const speed = plot("Speed", "m/s");

function feed() {
  signalSeries.setSignals([gear, speed]);
  const t = [0, 1, 2, 3];
  signalSeries.apply(
    { t, values: [[0, 1, 3, 9], [0, 1.5, 12.25, 20]], next: 4, generation: 1, reset: false, more: false, unknown: [] },
    [gear.id, speed.id],
  );
}

let cleanup: (() => Promise<void>) | null = null;
afterEach(async () => {
  await cleanup?.();
  cleanup = null;
  measureStore.clear();
  cursorStore.set(null, null);
  for (const p of plotStore.getSnapshot().panes) for (const s of p.signals) plotStore.remove(s.id);
  signalSeries.setSignals([]);
  delete (window as unknown as Record<string, unknown>)["__TAURI_INTERNALS__"];
});

async function mount(el: ReturnType<typeof createElement>) {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  catalogStore.applyModelForTest({ loaded: true, source: "test.arxml", services });
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => root.render(el));
  cleanup = async () => act(async () => root.unmount());
  const q = (id: string) => container.querySelector<HTMLElement>(`[data-testid="${id}"]`);
  const all = (id: string) => [...container.querySelectorAll<HTMLElement>(`[data-testid="${id}"]`)];
  return { container, q, all };
}

describe("measurement readout with compu scales (GR-024)", () => {
  it("shows the text of a table value beside the number, and plain numbers otherwise", async () => {
    feed();
    const { q, all } = await mount(createElement(MeasureReadout, { signals: [gear, speed], left: 40, top: 8, testId: "m" }));
    await act(async () => measureStore.set(2, 3));
    const v1 = all("m-v1").map((e) => e.textContent);
    const v2 = all("m-v2").map((e) => e.textContent);
    expect(v1).toEqual(["Drive (3)", "12.25 m/s"]);
    // 9 is not in the table: the number alone.
    expect(v2).toEqual(["9", "20 m/s"]);
    expect(all("m-dv").map((e) => e.textContent)).toEqual(["Δ +6", "Δ +7.75 m/s"]);
    expect(q("m-t1")?.textContent).toContain("1 ·");
  });

  it("lets a compu scale text break after an underscore", async () => {
    const svc = structuredClone(services);
    const g = svc[0]?.events[0]?.signals[0];
    if (g) g.valueTable = { "3": "THREE_TRACKS_CONFIRMED" };
    feed();
    const { all } = await mount(createElement(MeasureReadout, { signals: [gear, speed], left: 40, top: 8, testId: "m" }));
    await act(async () => catalogStore.applyModelForTest({ loaded: true, source: "test.arxml", services: svc }));
    await act(async () => measureStore.set(2, null));
    const cell = all("m-v1")[0];
    expect(cell?.textContent).toBe("THREE_TRACKS_CONFIRMED (3)");
    expect(cell?.querySelectorAll("wbr").length).toBe(2);
  });

  it("sizes to its content: value columns keep their width, the name gives way with an ellipsis", async () => {
    feed();
    const { q, container } = await mount(
      createElement(MeasureReadout, { signals: [gear, speed], left: 40, top: 8, testId: "m" }),
    );
    await act(async () => measureStore.set(2, null));
    const box = q("m") as HTMLElement;
    const grid = q("m-grid") as HTMLElement;
    const boxStyle = getComputedStyle(box);
    expect(boxStyle.width).toBe("max-content");
    expect(boxStyle.maxWidth).toBe("calc(100% - 56px)");
    // One cursor: a name column and one value column.
    expect(getComputedStyle(grid).gridTemplateColumns).toBe("minmax(8ch, max-content) repeat(1, minmax(min-content, max-content))");
    const name = container.querySelector<HTMLElement>(`[title="${LONG}"]`) as HTMLElement;
    expect(getComputedStyle(name).textOverflow).toBe("ellipsis");
    // No fixed cap on the name any more (it was 200 px and cut the values beside it).
    expect(getComputedStyle(name).maxWidth).not.toBe("200px");
    await act(async () => measureStore.set(2, 3));
    expect(getComputedStyle(grid).gridTemplateColumns).toContain("repeat(3,");
  });

  it("the legend name's tooltip lists the compu scale, and is the plain line without one", async () => {
    const { container, q } = await mount(
      createElement("div", null, [
        createElement(LegendNameTooltip, { key: "g", signal: gear, pane: 1 }),
        createElement("hr", { key: "hr" }),
        createElement(LegendNameTooltip, { key: "s", signal: speed, pane: 2 }),
      ]),
    );
    const table = q(`signals-legend-table-${kebab(LONG)}`);
    expect([...(table?.querySelectorAll("li") ?? [])].map((li) => li.textContent)).toEqual([
      "0 = Park",
      "1 = Reverse",
      "2 = Neutral",
      "3 = Drive",
    ]);
    expect(container.textContent).toContain("Speed · Chassis · Status · pane 2");
    expect(q(`signals-legend-table-${kebab("Speed")}`)).toBeNull();
  });
});

describe("legend with compu scales (GR-024)", () => {
  it("the cursor value shows the table text, on one line shortened with an ellipsis", async () => {
    (window as unknown as Record<string, unknown>)["__TAURI_INTERNALS__"] = {};
    await act(async () => {
      plotStore.assign("pane-1", gear);
      plotStore.assign("pane-1", speed);
    });
    feed();
    resumeView("signals");
    const { q } = await mount(createElement(SignalsView));
    const done = cleanup;
    cleanup = async () => {
      await done?.();
      suspendView("signals");
    };
    await act(async () => cursorStore.set(2, "pane-1"));
    const cell = q(`signals-legend-cursor-${kebab(LONG)}`);
    expect(cell?.textContent).toBe("Drive (3)");
    expect(cell?.getAttribute("title")).toBe("Drive (3)");
    expect(getComputedStyle(cell as HTMLElement).textOverflow).toBe("ellipsis");
    expect(q(`signals-legend-cursor-${kebab("Speed")}`)?.textContent).toBe("12.25");
    // Only a cell with a text gives way: a plain number is never cut ("22" must not read "2").
    expect(getComputedStyle(cell as HTMLElement).flexShrink).toBe("1");
    expect(getComputedStyle(q(`signals-legend-cursor-${kebab("Speed")}`) as HTMLElement).flexShrink).toBe("0");
    expect(getComputedStyle(q(`signals-legend-live-${kebab("Speed")}`) as HTMLElement).flexShrink).toBe("0");
  });

  it("the legend name's tooltip lists the compu scale, and is the plain line without one", async () => {
    const { container, q } = await mount(
      createElement("div", null, [
        createElement(LegendNameTooltip, { key: "g", signal: gear, pane: 1 }),
        createElement("hr", { key: "hr" }),
        createElement(LegendNameTooltip, { key: "s", signal: speed, pane: 2 }),
      ]),
    );
    const table = q(`signals-legend-table-${kebab(LONG)}`);
    expect([...(table?.querySelectorAll("li") ?? [])].map((li) => li.textContent)).toEqual([
      "0 = Park",
      "1 = Reverse",
      "2 = Neutral",
      "3 = Drive",
    ]);
    expect(container.textContent).toContain("Speed · Chassis · Status · pane 2");
    expect(q(`signals-legend-table-${kebab("Speed")}`)).toBeNull();
  });
});
