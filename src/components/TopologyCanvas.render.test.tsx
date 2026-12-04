// @vitest-environment happy-dom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it } from "vitest";
import { FIXTURE } from "../runtime/topologyFixture";
import { clipToBox, TopologyCanvas } from "./TopologyCanvas";

async function render(props: Parameters<typeof TopologyCanvas>[0]) {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => {
    root.render(createElement(TopologyCanvas, props));
  });
  return { container, root };
}

describe("TopologyCanvas (NV-007)", () => {
  it("draws one node per MAC and one line per peer pair", async () => {
    const { container, root } = await render({ snapshot: FIXTURE, live: true, emptyText: "empty" });
    const nodes = [...container.querySelectorAll('[data-testid="topology-node"]')];
    expect(nodes.map((n) => n.getAttribute("data-node")).sort()).toEqual([
      "01:00:5e:74:e0:f5",
      "02:00:00:00:00:11",
      "02:00:00:00:00:21",
    ]);
    expect(container.querySelectorAll('[data-testid="topology-link"]')).toHaveLength(2);
    expect(container.querySelector('[data-testid="topology-gm-badge"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="topology-live"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="topology-empty"]')).toBeNull();
    expect(container.textContent).toContain("camera");
    await act(async () => root.unmount());
  });

  it("selecting a node shows its details", async () => {
    const { container, root } = await render({ snapshot: FIXTURE, live: false, emptyText: "empty" });
    const cam = container.querySelector('[data-node="02:00:00:00:00:11"]')!;
    const svg = container.querySelector('[data-testid="topology-svg"]')!;
    await act(async () => {
      cam.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0, clientX: 10, clientY: 10 }));
      svg.dispatchEvent(new PointerEvent("pointerup", { bubbles: true, button: 0, clientX: 10, clientY: 10 }));
    });
    expect(container.querySelector('[data-testid="topology-details-title"]')?.textContent).toBe("camera");
    expect(container.querySelector('[data-testid="topology-detail-ipv4"]')?.textContent).toBe("10.42.0.11");
    expect(container.querySelector('[data-testid="topology-detail-offers"]')?.textContent).toBe("CameraObjects (0x1101.1)");
    await act(async () => root.unmount());
  });

  it("hides group addresses with the toggle", async () => {
    const { container, root } = await render({ snapshot: FIXTURE, live: false, emptyText: "empty" });
    const toggle = container.querySelector('[data-testid="topology-groups-toggle"] input') as HTMLInputElement;
    await act(async () => toggle.click());
    expect(container.querySelectorAll('[data-testid="topology-node"]')).toHaveLength(2);
    await act(async () => root.unmount());
  });

  it("shows the empty text without traffic", async () => {
    const { container, root } = await render({ snapshot: null, live: false, emptyText: "press Start" });
    expect(container.querySelector('[data-testid="topology-empty"]')?.textContent).toBe("press Start");
    await act(async () => root.unmount());
  });

  it("clips link ends to the node box", () => {
    expect(clipToBox(0, 0, 100, 40, 200, 0)).toEqual({ x: 50, y: 0 });
    expect(clipToBox(0, 0, 100, 40, 0, -200)).toEqual({ x: 0, y: -20 });
  });
});
