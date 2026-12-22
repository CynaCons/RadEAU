// @vitest-environment happy-dom
// CN-032, CN-033: the CAN page's strips and identifier table, and the Network
// view's bus bar with its senders.
import { act, createElement, type ComponentType } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { canStateStore } from "../runtime/canStateStore";
import type { CanSnapshot } from "../runtime/desktop";
import { CanBusPanel } from "./CanBusPanel";
import { CAN_EMPTY, CanStatePanel } from "./CanStatePanel";

const SNAPSHOT: CanSnapshot = {
  source: "live",
  path: null,
  live: true,
  channels: [
    {
      channel: 0,
      name: "can0",
      state: "passive",
      bitrate: 500_000,
      dataBitrate: 2_000_000,
      ratesAssumed: true,
      loadPercent: 12.3,
      averageLoadPercent: 11.9,
      peakLoadPercent: 14,
      frames: 4200,
      errors: 2,
      droppedIds: 0,
      ids: [
        {
          id: 0x100,
          idHex: "100",
          extended: false,
          fd: false,
          length: 8,
          name: "VehicleMotion",
          sender: "Chassis",
          count: 500,
          expectedCycleMs: 10,
          cycleMs: 10.01,
          jitterMs: 0.04,
          gaps: 1,
          ageMs: 3,
        },
      ],
      nodes: [
        { name: "Chassis", seen: true, messages: 1 },
        { name: "Body", seen: false, messages: 0 },
      ],
    },
  ],
};

let cleanup: (() => void) | null = null;

async function render(panel: ComponentType<{ active: boolean; running: boolean }>) {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => {
    root.render(createElement(panel, { active: true, running: true }));
  });
  cleanup = () => {
    act(() => root.unmount());
    container.remove();
  };
  return (testId: string) => container.querySelector(`[data-testid="${testId}"]`);
}

afterEach(() => {
  cleanup?.();
  cleanup = null;
  canStateStore.applyForTest(null);
});

describe("CAN page and bus bar", () => {
  it("CN-032: says so when there is nothing to show", async () => {
    const q = await render(CanStatePanel);
    expect(q("can-state-empty")?.textContent).toContain(CAN_EMPTY.browser);
  });

  it("CN-032: shows each channel's strip and identifiers", async () => {
    canStateStore.applyForTest(SNAPSHOT);
    const q = await render(CanStatePanel);
    expect(q("can-channel-can0-state")?.textContent).toContain("passive");
    expect(q("can-channel-can0-rates")?.textContent).toBe("500 kbit/s (assumed)");
    expect(q("can-channel-can0-load")?.textContent).toBe("12.3 %");
    expect(q("can-channel-can0-errors")?.textContent).toBe("2");
    const row = q("can-id-can0-100")?.textContent;
    for (const text of ["VehicleMotion", "Chassis", "500", "10.0", "0.04"]) expect(row).toContain(text);
  });

  it("CN-033: draws a bar per bus with its senders, lit only while seen", async () => {
    canStateStore.applyForTest(SNAPSHOT);
    const q = await render(CanBusPanel);
    expect(q("network-can-bus-can0")?.textContent).toContain("load 12.3 %");
    expect(q("network-can-node-can0-Chassis")?.getAttribute("data-seen")).toBe("true");
    expect(q("network-can-node-can0-Body")?.textContent).toContain("not seen");
  });

  it("CN-033: the Network view has no CAN card without CAN traffic", async () => {
    const q = await render(CanBusPanel);
    expect(q("network-can-panel")).toBeNull();
  });
});
