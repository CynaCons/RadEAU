// @vitest-environment happy-dom
/**
 * VU-015: the Signals plot shows its paused state inside each pane — a 2 px
 * `warning` rule along the pane's top edge and a `Paused` tag at the plot's
 * top-left — so a user looking only at the plot can tell, not only at the
 * toolbar button. Resuming removes both.
 */
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { signalId, signalSeries, type PlotSignal } from "../runtime/signalSeries";
import { ChartPane } from "./ChartPane";
import { plotStore } from "./plotState";

const sig: PlotSignal = {
  id: signalId(1, 2, "speed"),
  service: 1,
  event: 2,
  signal: "speed",
  name: "speed",
  unit: "",
  eventName: "E",
  serviceName: "S",
};

async function renderPanes() {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  window.__RADEAU_RENDERER__ = "canvas2d";
  signalSeries.setSignals([sig]);
  signalSeries.apply(
    { t: [0, 0.1, 0.2], values: [[1, 2, 3]], next: 3, generation: 1, reset: false, more: false, unknown: [] },
    [sig.id],
  );
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  const pane = (id: string, signals: readonly PlotSignal[]) =>
    createElement(ChartPane, {
      key: id,
      paneId: id,
      signals,
      rendererPref: "canvas",
      resetToken: 0,
      active: false,
      onRenderer: () => {},
      emptyTestId: `${id}-empty`,
      testId: id,
    });
  await act(async () => {
    root.render(createElement("div", null, pane("pane-1", [sig]), pane("pane-2", [])));
  });
  return { container, root };
}

afterEach(() => {
  plotStore.setPaused(false);
  signalSeries.setSignals([]);
});

describe("paused state inside the plot (VU-015)", () => {
  it("each pane carries the warning rule and the plotted pane a Paused tag while paused", async () => {
    const { container, root } = await renderPanes();
    const q = (id: string) => container.querySelector<HTMLElement>(`[data-testid="${id}"]`);
    expect(q("pane-1-paused-rule")).toBeNull();
    expect(q("pane-1-paused-tag")).toBeNull();

    await act(async () => plotStore.setPaused(true));
    for (const pane of ["pane-1", "pane-2"]) {
      const rule = q(`${pane}-paused-rule`);
      expect(rule).not.toBeNull();
      // Inside the pane itself, not on the toolbar.
      expect(q(pane)?.contains(rule)).toBe(true);
    }
    expect(q("pane-1-paused-tag")?.textContent).toBe("Paused");
    // A pane with nothing plotted keeps its "drag here" hint clear: the rule alone marks it.
    expect(q("pane-2-paused-tag")).toBeNull();

    await act(async () => plotStore.setPaused(false));
    expect(q("pane-1-paused-rule")).toBeNull();
    expect(q("pane-1-paused-tag")).toBeNull();
    await act(async () => root.unmount());
  });
});
