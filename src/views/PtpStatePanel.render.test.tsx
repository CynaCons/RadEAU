// @vitest-environment happy-dom
// NV-003: the PTP page shows the core's sync tree with offset, rate and
// path delay per clock, and the offset / rate history on the chart stack.
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { ptpStateStore } from "../runtime/ptpStateStore";
import { PTP_SNAPSHOT } from "../runtime/ptpFixture";
import { ptpWindowSetting } from "../runtime/viewSettings";
import { PTP_EMPTY, PtpStatePanel } from "./PtpStatePanel";

let cleanup: (() => void) | null = null;

async function render(running: boolean) {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  window.__RADEAU_RENDERER__ = "canvas2d";
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => {
    root.render(createElement(PtpStatePanel, { active: true, running }));
  });
  cleanup = () => {
    act(() => root.unmount());
    container.remove();
  };
  return container;
}

afterEach(() => {
  cleanup?.();
  cleanup = null;
  ptpStateStore.applyForTest(null);
  ptpWindowSetting.load(undefined);
});

describe("PtpStatePanel (NV-003)", () => {
  it("shows an honest empty state with no data", async () => {
    const c = await render(false);
    expect(c.querySelector('[data-testid="ptp-state-empty"]')?.textContent).toContain(PTP_EMPTY.browser);
  });

  it("renders the sync tree, the numbers and both charts", async () => {
    ptpStateStore.applyForTest(PTP_SNAPSHOT);
    const c = await render(true);
    const rows = [...c.querySelectorAll('[data-testid="ptp-tree"] tbody tr')];
    expect(rows.map((r) => r.getAttribute("data-testid"))).toEqual([
      "ptp-clock-fusion",
      "ptp-clock-RadEAU-Switch",
      "ptp-clock-camera",
      "ptp-clock-lidar",
      "ptp-clock-02:52:41:44:00:99",
    ]);
    const lidar = c.querySelector('[data-testid="ptp-clock-lidar"]');
    expect(lidar?.getAttribute("data-state")).toBe("converging");
    expect(c.querySelector('[data-testid="ptp-clock-lidar-offset"]')?.textContent).toBe("+412.0 µs");
    expect(lidar?.textContent).toContain("−88.500 ppm");
    expect(lidar?.textContent).toContain("port 3");
    expect(c.querySelector('[data-testid="ptp-state-caption"]')?.textContent).toContain("grandmaster fusion");
    for (const chart of ["ptp-offset-chart", "ptp-rate-chart"]) {
      const host = c.querySelector(`[data-testid="${chart}"] [data-renderer]`);
      expect(host?.getAttribute("data-renderer")).toBe("canvas2d");
      expect(host?.getAttribute("data-points")).toBe("5");
      expect(c.querySelector(`[data-testid="${chart}-legend-lidar"]`)).not.toBeNull();
      expect(c.querySelector(`[data-testid="${chart}-empty"]`)).toBeNull();
    }
  });

  it("the history window is a saved setting", async () => {
    ptpStateStore.applyForTest(PTP_SNAPSHOT);
    const c = await render(true);
    expect(ptpWindowSetting.getSnapshot()).toBe(120);
    await act(async () => {
      (c.querySelector('[data-testid="ptp-window-30"]') as HTMLElement).click();
    });
    expect(ptpWindowSetting.getSnapshot()).toBe(30);
  });
});
