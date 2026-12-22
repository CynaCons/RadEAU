// @vitest-environment happy-dom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";

import { SIGNAL_DRAG_TYPE } from "../graph/ChartPane";
import { plotStore } from "../graph/plotState";
import { panelWidthsSetting, paneSplitSetting } from "../graph/signalsSettings";
import { PLOTTED_DRAG_TYPE } from "../graph/signalLists";
import { canServices } from "../runtime/canServices";
import { catalogStore } from "../runtime/catalogStore";
import type { CatalogService } from "../runtime/desktop";
import { signalId, type PlotSignal } from "../runtime/signalSeries";
import { resumeView, suspendView } from "../shell/viewLifecycle";
import { SignalsView } from "./SignalsView";

const sig = (name: string) => ({ name, byteOffset: 0, byteLen: 1, base: "uint8", factor: 1, offset: 0, unit: "km/h" });

function catalog(): CatalogService[] {
  return [
    {
      serviceId: 0x1234,
      name: "AVeryLongServiceNameThatWouldWrapTheIdAndCountCellsInANarrowList",
      instanceId: 1,
      methods: [],
      events: [
        {
          eventId: 0x8001,
          name: "ChassisEvent",
          signals: [sig("VehicleSpeedFrontLeft"), sig("VehicleSpeedRearLeft"), sig("FrontRightWheelSpeed")],
        },
      ],
    },
  ];
}

const plotSignal = (name: string): PlotSignal => ({
  id: signalId(0x1234, 0x8001, name),
  service: 0x1234,
  event: 0x8001,
  signal: name,
  name,
  unit: "km/h",
  eventName: "ChassisEvent",
  serviceName: "Svc",
});

/** A drag event carrying a fake DataTransfer (happy-dom has none to fill). */
function dragEvent(type: string, data: Record<string, string>, effectAllowed = "copy"): Event {
  const ev = new Event(type, { bubbles: true, cancelable: true });
  Object.defineProperty(ev, "dataTransfer", {
    value: {
      types: Object.keys(data),
      getData: (k: string) => data[k] ?? "",
      effectAllowed,
      dropEffect: "none",
    },
  });
  return ev;
}

async function render(services: CatalogService[] = catalog()) {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  (window as unknown as Record<string, unknown>)["__TAURI_INTERNALS__"] = {};
  catalogStore.applyModelForTest({ loaded: true, source: "test.arxml", services });
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => {
    resumeView("signals");
    root.render(createElement(SignalsView));
  });
  const q = (id: string) => container.querySelector(`[data-testid="${id}"]`);
  return { container, root, q };
}

let cleanup: (() => Promise<void>) | null = null;
afterEach(async () => {
  await cleanup?.();
  cleanup = null;
  for (const p of plotStore.getSnapshot().panes) for (const s of p.signals) plotStore.remove(s.id);
  plotStore.setSplit(false);
  delete (window as unknown as Record<string, unknown>)["__TAURI_INTERNALS__"];
});

describe("SignalsView side lists", () => {
  it("CN-030: a CAN database is listed as a group beside the services, with its signals", async () => {
    const database = {
      id: 1,
      name: "vehicle-chassis",
      messages: [{ frame: 0x100, name: "VehicleMotion", signals: [sig("YawRate")] }],
    } as unknown as Parameters<typeof canServices>[0][number];
    const { container, root } = await render([...catalog(), ...canServices([database])]);
    cleanup = async () => act(async () => {
      suspendView("signals");
      root.unmount();
    });
    expect(container.textContent).toContain("vehicle-chassis");
    expect(container.textContent).toContain("CAN1 msg");
  });

  it("search narrows to names containing every word; Escape restores the list (GR-011)", async () => {
    const { root, q } = await render();
    cleanup = async () => act(async () => {
      suspendView("signals");
      root.unmount();
    });
    const input = q("signals-search-input") as HTMLInputElement;
    expect(input).not.toBeNull();
    const rows = () => document.querySelectorAll('[data-testid^="signals-explorer-signal-"]').length;
    expect(rows()).toBe(3);
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
      setter.call(input, "speed front");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(rows()).toBe(2);
    expect(q("signals-explorer-source")?.textContent).toBe("2 of 3");
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(input.value).toBe("");
    expect(rows()).toBe(3);
    expect(q("signals-explorer-source")?.textContent).toBe("3 signals");
  });

  it("id and count cells never wrap; names shorten with an ellipsis (GR-013)", async () => {
    const { root, q } = await render();
    cleanup = async () => act(async () => {
      suspendView("signals");
      root.unmount();
    });
    const count = q("signals-explorer-service-count-1234") as HTMLElement;
    const style = getComputedStyle(count);
    expect(style.whiteSpace).toBe("nowrap");
    expect(style.flexShrink).toBe("0");
    const svc = q("signals-explorer-service-1234") as HTMLElement;
    const name = svc.querySelector("p[title]") as HTMLElement;
    expect(getComputedStyle(name).textOverflow).toBe("ellipsis");
    expect(name.getAttribute("title")).toContain("AVeryLongServiceName");
  });

  it("a catalog drop on the plotted list plots it; the list ignores its own rows (GR-012)", async () => {
    const { root, q } = await render();
    cleanup = async () => act(async () => {
      suspendView("signals");
      root.unmount();
    });
    const panel = q("signals-legend-panel") as HTMLElement;
    const payload = { [SIGNAL_DRAG_TYPE]: JSON.stringify(plotSignal("VehicleSpeedFrontLeft")) };
    let over!: Event;
    await act(async () => {
      over = dragEvent("dragover", payload);
      panel.dispatchEvent(over);
    });
    expect(over.defaultPrevented).toBe(true);
    expect(panel.getAttribute("data-drag-over")).toBe("true");
    await act(async () => {
      panel.dispatchEvent(dragEvent("drop", payload));
    });
    expect(panel.getAttribute("data-drag-over")).toBe("false");
    expect(plotStore.getSnapshot().panes[0]!.signals.map((s) => s.name)).toEqual(["VehicleSpeedFrontLeft"]);
    expect(q("signals-legend-row--vehicle-speed-front-left")).not.toBeNull();

    // A plotted row dragged over its own list is not accepted.
    let own!: Event;
    await act(async () => {
      own = dragEvent("dragover", { ...payload, [PLOTTED_DRAG_TYPE]: "x" }, "move");
      panel.dispatchEvent(own);
    });
    expect(own.defaultPrevented).toBe(false);
  });

  it("dragging a plotted row onto the other pane moves the signal there (MG-005)", async () => {
    const { root, q } = await render();
    cleanup = async () => act(async () => {
      suspendView("signals");
      root.unmount();
    });
    const s = plotSignal("FrontRightWheelSpeed");
    await act(async () => {
      plotStore.setSplit(true);
      plotStore.assign("pane-1", s);
    });
    expect(q("signals-legend-row--front-right-wheel-speed")?.getAttribute("data-pane")).toBe("1");
    const pane2 = q("signals-time-pane-2") as HTMLElement;
    const payload = { [SIGNAL_DRAG_TYPE]: JSON.stringify(s), [PLOTTED_DRAG_TYPE]: s.id };
    let over!: Event;
    await act(async () => {
      over = dragEvent("dragover", payload, "move");
      pane2.dispatchEvent(over);
    });
    expect(over.defaultPrevented).toBe(true);
    expect((over as unknown as { dataTransfer: { dropEffect: string } }).dataTransfer.dropEffect).toBe("move");
    await act(async () => {
      pane2.dispatchEvent(dragEvent("drop", payload, "move"));
    });
    const [p1, p2] = plotStore.getSnapshot().panes;
    expect(p1!.signals).toHaveLength(0);
    expect(p2!.signals.map((x) => x.name)).toEqual(["FrontRightWheelSpeed"]);
    expect(q("signals-legend-row--front-right-wheel-speed")?.getAttribute("data-pane")).toBe("2");
  });

  it("restores saved panel widths and offers a resize handle on each list (GR-010)", async () => {
    panelWidthsSetting.load({ explorer: 512, legend: 400 });
    await act(async () => plotStore.assign("pane-1", plotSignal("VehicleSpeedRearLeft")));
    const { root, q } = await render();
    cleanup = async () => act(async () => {
      suspendView("signals");
      root.unmount();
    });
    expect(getComputedStyle(q("signals-explorer") as HTMLElement).width).toBe("512px");
    expect(getComputedStyle(q("signals-legend-panel") as HTMLElement).width).toBe("400px");
    const handle = q("signals-explorer-resize") as HTMLElement;
    expect(handle.getAttribute("aria-valuenow")).toBe("512");
    await act(async () => {
      handle.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    });
    expect(panelWidthsSetting.getSnapshot()).toEqual({ explorer: 528, legend: 400 });
    expect(q("signals-legend-resize")).not.toBeNull();
    panelWidthsSetting.load(undefined);
  });

  it("the split divider is a grip: arrow keys step 5 %, double-click is 50/50, the saved split comes back (MG-006)", async () => {
    paneSplitSetting.load(0.3);
    await act(async () => {
      plotStore.setSplit(true);
      plotStore.assign("pane-1", plotSignal("VehicleSpeedRearLeft"));
    });
    const { root, q } = await render();
    cleanup = async () => act(async () => {
      suspendView("signals");
      root.unmount();
    });
    const grip = q("signals-pane-splitter") as HTMLElement;
    expect(grip.getAttribute("aria-orientation")).toBe("horizontal");
    expect(getComputedStyle(grip).cursor).toBe("row-resize");
    expect(grip.getAttribute("tabindex")).toBe("0");
    // Restored at start: pane 1 holds 30 %, pane 2 the rest.
    expect(grip.getAttribute("aria-valuenow")).toBe("30");
    expect(getComputedStyle(q("signals-pane-box-1") as HTMLElement).flexGrow).toBe("0.3");
    expect(getComputedStyle(q("signals-pane-box-2") as HTMLElement).flexGrow).toBe("0.7");
    const key = (k: string) =>
      act(async () => {
        grip.dispatchEvent(new KeyboardEvent("keydown", { key: k, bubbles: true }));
      });
    await key("ArrowDown");
    expect(paneSplitSetting.getSnapshot()).toBeCloseTo(0.35, 9);
    await key("ArrowUp");
    await key("ArrowUp");
    expect(paneSplitSetting.getSnapshot()).toBeCloseTo(0.25, 9);
    for (let n = 0; n < 5; n++) await key("ArrowUp");
    expect(paneSplitSetting.getSnapshot()).toBeCloseTo(0.15, 9);
    await act(async () => {
      grip.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    });
    expect(paneSplitSetting.getSnapshot()).toBe(0.5);
    // Collapsing to one pane keeps the split for the next split.
    await act(async () => plotStore.setSplit(false));
    expect(q("signals-pane-splitter")).toBeNull();
    expect(paneSplitSetting.getSnapshot()).toBe(0.5);
    paneSplitSetting.load(undefined);
  });

  it("the Export button is on once a visible signal is plotted; split, it asks which pane (MG-004)", async () => {
    const { root, q } = await render();
    cleanup = async () => act(async () => {
      suspendView("signals");
      root.unmount();
    });
    const btn = () => q("plotter-export-btn") as HTMLButtonElement;
    expect(btn().disabled).toBe(true);
    await act(async () => {
      plotStore.setSplit(true);
      plotStore.assign("pane-2", plotSignal("VehicleSpeedRearLeft"));
    });
    expect(btn().disabled).toBe(false);
    await act(async () => btn().click());
    const p1 = document.querySelector("[data-testid='plotter-export-pane-1']") as HTMLElement;
    const p2 = document.querySelector("[data-testid='plotter-export-pane-2']") as HTMLElement;
    expect(p1.textContent).toBe("Pane 1 — 0 signals");
    expect(p1.getAttribute("aria-disabled")).toBe("true");
    expect(p2.textContent).toBe("Pane 2 — 1 signal");
  });
});
