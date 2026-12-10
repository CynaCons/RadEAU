// @vitest-environment happy-dom
/**
 * Signals view acceptance not covered by SignalsView.lists.test.tsx:
 * cursor motion re-renders only the time chip and the value cells (MG-003);
 * the list handles' pointer drag and double-click reset (GR-010); the search
 * clear button, opened matches and the 500-row cap note (GR-011); a catalog
 * drop on a pane and on the list for a signal already plotted (GR-012); and
 * one-line event and signal rows (GR-013).
 */
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";

const counts = vi.hoisted(() => ({ view: 0, chart: 0 }));

// Every SignalsView render calls useViewActive("signals") once; count them.
vi.mock("../shell/viewLifecycle", async (importOriginal) => {
  const m = await importOriginal<typeof import("../shell/viewLifecycle")>();
  return {
    ...m,
    useViewActive: (id: Parameters<typeof m.useViewActive>[0]) => {
      if (id === "signals") counts.view++;
      return m.useViewActive(id);
    },
  };
});
vi.mock("../graph/ChartPane", async (importOriginal) => {
  const m = await importOriginal<typeof import("../graph/ChartPane")>();
  const { createElement: h } = await import("react");
  return {
    ...m,
    ChartPane: (props: Parameters<typeof m.ChartPane>[0]) => {
      counts.chart++;
      return h(m.ChartPane, props);
    },
  };
});

import { SIGNAL_DRAG_TYPE } from "../graph/ChartPane";
import { cursorStore, plotStore } from "../graph/plotState";
import { panelWidthsSetting } from "../graph/signalsSettings";
import { PANEL_LIMITS } from "../graph/signalLists";
import { catalogStore } from "../runtime/catalogStore";
import type { CatalogService } from "../runtime/desktop";
import { signalId, signalSeries, type PlotSignal } from "../runtime/signalSeries";
import { resumeView, suspendView } from "../shell/viewLifecycle";
import { SignalsView } from "./SignalsView";

const sig = (name: string) => ({ name, byteOffset: 0, byteLen: 1, base: "uint8", factor: 1, offset: 0, unit: "km/h" });

function catalog(extra = 0): CatalogService[] {
  return [
    {
      serviceId: 0x1234,
      name: "AVeryLongServiceNameThatWouldWrapTheIdAndCountCellsInANarrowList",
      instanceId: 1,
      methods: [],
      events: [
        {
          eventId: 0x8001,
          name: "AnEventNameLongEnoughToWrapInTheDefaultSignalListWidthIfItWereAllowedTo",
          signals: [
            sig("VehicleSpeedFrontLeft"),
            sig("VehicleSpeedRearLeft"),
            sig("FrontRightWheelSpeedMeasuredAtTheHubWithAVeryLongNameThatNeverFits"),
          ],
        },
        {
          eventId: 0x8002,
          name: "Bulk",
          signals: Array.from({ length: extra }, (_, i) => sig(`Bulk_${i}_Value`)),
        },
      ],
    },
    {
      serviceId: 0x2000,
      name: "Other",
      instanceId: 1,
      methods: [],
      events: [{ eventId: 0x8001, name: "OtherEvent", signals: [sig("SteeringAngle")] }],
    },
  ];
}

const plotSignal = (name: string, event = 0x8001): PlotSignal => ({
  id: signalId(0x1234, event, name),
  service: 0x1234,
  event,
  signal: name,
  name,
  unit: "km/h",
  eventName: "E",
  serviceName: "Svc",
});

function dragEvent(type: string, data: Record<string, string>, effectAllowed = "copy"): Event {
  const ev = new Event(type, { bubbles: true, cancelable: true });
  Object.defineProperty(ev, "dataTransfer", {
    value: { types: Object.keys(data), getData: (k: string) => data[k] ?? "", effectAllowed, dropEffect: "none" },
  });
  return ev;
}

async function render(extra = 0) {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  (window as unknown as Record<string, unknown>)["__TAURI_INTERNALS__"] = {};
  catalogStore.applyModelForTest({ loaded: true, source: "test.arxml", services: catalog(extra) });
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => {
    resumeView("signals");
    root.render(createElement(SignalsView));
  });
  cleanup = async () =>
    act(async () => {
      suspendView("signals");
      root.unmount();
    });
  const q = (id: string) => container.querySelector<HTMLElement>(`[data-testid="${id}"]`);
  return { container, q };
}

let cleanup: (() => Promise<void>) | null = null;
afterEach(async () => {
  await cleanup?.();
  cleanup = null;
  for (const p of plotStore.getSnapshot().panes) for (const s of p.signals) plotStore.remove(s.id);
  plotStore.setSplit(false);
  cursorStore.set(null, null);
  signalSeries.setSignals([]);
  panelWidthsSetting.load(undefined);
  delete (window as unknown as Record<string, unknown>)["__TAURI_INTERNALS__"];
});

describe("cursor readout isolation (MG-003)", () => {
  it("100 cursor moves re-render neither the view (toolbar, lists) nor the chart; only the chip and value cells change", async () => {
    const a = plotSignal("VehicleSpeedFrontLeft");
    const b = plotSignal("VehicleSpeedRearLeft");
    await act(async () => {
      plotStore.setSplit(true);
      plotStore.assign("pane-1", a);
      plotStore.assign("pane-2", b);
    });
    signalSeries.setSignals([a, b]);
    const t = Array.from({ length: 1000 }, (_, i) => i * 0.01);
    signalSeries.apply(
      { t, values: [t.map((x) => x * 2), t.map((x) => x * 3)], next: 1000, generation: 1, reset: false, more: false, unknown: [] },
      [a.id, b.id],
    );
    const { container, q } = await render();
    await act(async () => {});
    const view = counts.view;
    const chart = counts.chart;
    const seen: MutationRecord[] = [];
    const observer = new MutationObserver((rs) => seen.push(...rs));
    observer.observe(container, { subtree: true, childList: true, characterData: true, attributes: true });
    for (let k = 0; k < 100; k++) {
      await act(async () => cursorStore.set(t[k * 7] as number, "pane-1"));
    }
    const records = [...seen, ...observer.takeRecords()];
    observer.disconnect();
    expect(counts.view - view).toBe(0);
    expect(counts.chart - chart).toBe(0);
    expect(q("signals-cursor-readout")?.textContent).toBe(`@${(t[99 * 7] as number).toFixed(3)}s`);
    expect(records.length).toBeGreaterThan(0);
    const chip = q("signals-cursor-readout");
    for (const r of records) {
      const el = r.target instanceof Element ? r.target : r.target.parentElement;
      const inChip = chip?.contains(el) ?? false;
      const inRow = el?.closest('[data-testid^="signals-legend-row-"]') !== null;
      expect(inChip || inRow, `mutation in ${el?.outerHTML.slice(0, 80)}`).toBe(true);
    }
  });
});

describe("side lists (GR-010, GR-011, GR-012, GR-013)", () => {
  it("GR-010: dragging the handle widens the list within its limits; double-click restores the default; the width is saved", async () => {
    const { q } = await render();
    const handle = q("signals-explorer-resize") as HTMLElement;
    const list = q("signals-explorer") as HTMLElement;
    expect(getComputedStyle(list).width).toBe(`${PANEL_LIMITS.explorer.def}px`);
    await act(async () => {
      handle.dispatchEvent(new PointerEvent("pointerdown", { button: 0, clientX: 340, bubbles: true }));
    });
    for (const x of [400, 500, 600]) {
      await act(async () => {
        window.dispatchEvent(new PointerEvent("pointermove", { clientX: x }));
      });
    }
    expect(getComputedStyle(list).width).toBe(`${PANEL_LIMITS.explorer.def + 260}px`);
    await act(async () => {
      window.dispatchEvent(new PointerEvent("pointermove", { clientX: 5000 }));
      window.dispatchEvent(new PointerEvent("pointerup", { clientX: 5000 }));
    });
    expect(getComputedStyle(list).width).toBe(`${PANEL_LIMITS.explorer.max}px`);
    expect(panelWidthsSetting.getSnapshot().explorer).toBe(PANEL_LIMITS.explorer.max);
    await act(async () => {
      handle.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    });
    expect(getComputedStyle(list).width).toBe(`${PANEL_LIMITS.explorer.def}px`);
    expect(panelWidthsSetting.getSnapshot().explorer).toBe(PANEL_LIMITS.explorer.def);
  });

  it("GR-011: matches open their events; the clear button empties the search; above 500 matches 500 rows render with a note", async () => {
    const { q, container } = await render(600);
    const input = q("signals-search-input") as HTMLInputElement;
    const type = (text: string) =>
      act(async () => {
        const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
        setter.call(input, text);
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
    const rows = () => container.querySelectorAll('[data-testid^="signals-explorer-signal-"]').length;
    // Matching events open, also in a service that starts closed.
    await type("steering");
    expect(rows()).toBe(1);
    expect(q("signals-explorer-signal-2000-8001--steering-angle")).not.toBeNull();
    expect(q("signals-explorer-event-2000-8001")?.getAttribute("aria-expanded")).toBe("true");
    await act(async () => (q("signals-search-clear") as HTMLElement).click());
    expect(input.value).toBe("");
    expect(q("signals-search-clear")).toBeNull();
    await type("value");
    expect(rows()).toBe(500);
    expect(q("signals-search-capped")?.textContent).toBe("Showing the first 500 of 600 matches — type more words to narrow");
    expect(q("signals-explorer-source")?.textContent).toBe("600 of 604");
  });

  it("GR-012: a catalog drop on a pane assigns it there; a drop on the list of a signal already plotted leaves it in its pane", async () => {
    const { q } = await render();
    const s = plotSignal("VehicleSpeedRearLeft");
    await act(async () => plotStore.setSplit(true));
    const pane2 = q("signals-time-pane-2") as HTMLElement;
    await act(async () => {
      pane2.dispatchEvent(dragEvent("drop", { [SIGNAL_DRAG_TYPE]: JSON.stringify(s) }));
    });
    expect(plotStore.getSnapshot().panes[1]?.signals.map((x) => x.name)).toEqual(["VehicleSpeedRearLeft"]);
    const list = q("signals-legend-panel") as HTMLElement;
    await act(async () => {
      list.dispatchEvent(dragEvent("drop", { [SIGNAL_DRAG_TYPE]: JSON.stringify(s) }));
    });
    const [p1, p2] = plotStore.getSnapshot().panes;
    expect(p1?.signals).toHaveLength(0);
    expect(p2?.signals.map((x) => x.name)).toEqual(["VehicleSpeedRearLeft"]);
  });

  it("GR-013: service, event and signal rows are one line: fixed cells never wrap or shrink, names end in an ellipsis with the full name on hover", async () => {
    const { q } = await render();
    const svc = q("signals-explorer-service-1234") as HTMLElement;
    const ev = q("signals-explorer-event-1234-8001") as HTMLElement;
    const long = "FrontRightWheelSpeedMeasuredAtTheHubWithAVeryLongNameThatNeverFits";
    const row = q(`signals-explorer-signal-1234-8001--front-right-wheel-speed-measured-at-the-hub-with-a-very-long-name-that-never-fits`) as HTMLElement;
    expect(row).not.toBeNull();
    for (const [el, name] of [
      [svc, "AVeryLongServiceNameThatWouldWrapTheIdAndCountCellsInANarrowList"],
      [ev, "AnEventNameLongEnoughToWrapInTheDefaultSignalListWidthIfItWereAllowedTo"],
      [row, long],
    ] as const) {
      // Fixed row height: one line.
      expect(["26px", "28px"]).toContain(getComputedStyle(el).height);
      const nameCell = [...el.querySelectorAll<HTMLElement>("p[title]")].find((p) => p.getAttribute("title") === name);
      expect(nameCell, name).toBeDefined();
      const ns = getComputedStyle(nameCell as HTMLElement);
      expect(ns.textOverflow).toBe("ellipsis");
      expect(ns.whiteSpace).toBe("nowrap");
      expect(ns.overflow).toBe("hidden");
      for (const cell of el.querySelectorAll<HTMLElement>("p:not([title])")) {
        const cs = getComputedStyle(cell);
        expect(cs.whiteSpace).toBe("nowrap");
        expect(cs.flexShrink).toBe("0");
      }
    }
  });
});
