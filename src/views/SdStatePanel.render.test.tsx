// @vitest-environment happy-dom
// NV-002: the SD monitor shows the core's SD state machine with TTL
// countdowns, and selecting a transition opens its frame in the Trace.
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { SdSnapshot } from "../runtime/desktop";
import { sdStateStore, sdTransitionRows, sdTone } from "../runtime/sdStateStore";
import { traceJumpStore } from "../runtime/traceJump";
import { SD_EMPTY, SdStatePanel } from "./SdStatePanel";

const SNAPSHOT: SdSnapshot = {
  source: "ring",
  path: null,
  live: true,
  nowS: 9.5,
  messages: 120,
  reboots: 0,
  services: [
    {
      service: 0x1101,
      instance: 1,
      name: "CameraObjects",
      server: "10.42.0.11",
      serverName: "camera",
      major: 1,
      minor: 0,
      state: "down",
      reason: "TTL expired",
      ttlS: 3,
      ttlRemainingS: null,
      sinceS: 7.096,
      lastOfferS: 4.096,
      offers: 8,
      frameIdx: 1200,
    },
    {
      service: 0x1102,
      instance: 1,
      name: "RadarTargets",
      server: "10.42.0.12",
      serverName: "radar",
      major: 1,
      minor: 0,
      state: "up",
      reason: "Offer",
      ttlS: 3,
      ttlRemainingS: 2.44,
      sinceS: 0.061,
      lastOfferS: 9.061,
      offers: 13,
      frameIdx: 2410,
    },
  ],
  subscriptions: [
    {
      service: 0x1103,
      instance: 1,
      eventgroup: 2,
      name: "LidarClusters",
      client: "10.42.0.20",
      clientName: "fusion",
      server: "10.42.0.13",
      serverName: "lidar",
      state: "nacked",
      reason: "SubscribeNack",
      ttlRemainingS: null,
      sinceS: 0.077,
      frameIdx: 40,
    },
  ],
  transitions: [
    {
      tS: 0.061,
      frameIdx: 30,
      service: 0x1102,
      instance: 1,
      eventgroup: null,
      name: "RadarTargets",
      server: "10.42.0.12",
      client: null,
      from: null,
      to: "up",
      reason: "Offer",
    },
    {
      tS: 7.096,
      frameIdx: 1200,
      service: 0x1101,
      instance: 1,
      eventgroup: null,
      name: "CameraObjects",
      server: "10.42.0.11",
      client: null,
      from: "up",
      to: "down",
      reason: "TTL expired",
    },
  ],
  droppedTransitions: 0,
  droppedKeys: 0,
};

async function render() {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => {
    root.render(createElement(SdStatePanel, { active: true, running: true }));
  });
  const q = (id: string) => container.querySelector<HTMLElement>(`[data-testid="${id}"]`);
  return { root, q };
}

describe("SdStatePanel (NV-002)", () => {
  afterEach(() => {
    sdStateStore.applyForTest(null);
    vi.restoreAllMocks();
  });

  it("shows an honest empty state before any SD traffic (NV-004)", async () => {
    const { root, q } = await render();
    expect(q("sd-state-empty")?.textContent).toBe(SD_EMPTY.browser);
    await act(async () => root.unmount());
  });

  it("lists services with state, reason and TTL left, and subscriptions (NV-002, SD-002, SD-003)", async () => {
    sdStateStore.applyForTest(SNAPSHOT);
    const { root, q } = await render();
    expect(q("sd-state-caption")?.textContent).toBe(
      "1 of 2 services up · 1 subscriptions · 120 SD messages · at 9.500 s",
    );
    const camera = q("sd-service-0x1101-1");
    expect(camera?.dataset["state"]).toBe("down");
    expect(camera?.textContent).toContain("TTL expired");
    expect(q("sd-service-0x1101-1-ttl")?.textContent).toBe("—");
    expect(q("sd-service-0x1102-1-ttl")?.textContent).toBe("2.4 / 3 s");
    expect(q("sd-service-0x1102-1")?.textContent).toContain("radar 10.42.0.12");
    expect(q("sd-subscription-0x1103-2-10.42.0.20")?.dataset["state"]).toBe("nacked");
    await act(async () => root.unmount());
  });

  it("selecting a transition opens its frame in the Trace, newest first (NV-002, TR-024)", async () => {
    sdStateStore.applyForTest(SNAPSHOT);
    const request = vi.spyOn(traceJumpStore, "request");
    const { root, q } = await render();
    const newest = q("sd-transition-0");
    expect(newest?.textContent).toContain("up → down");
    expect(newest?.textContent).toMatch(/1200$/);
    await act(async () => newest?.click());
    expect(request).toHaveBeenCalledWith(1200, null);
    await act(async () => {
      q("sd-transition-1")?.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(request).toHaveBeenLastCalledWith(30, null);
    await act(async () => root.unmount());
  });

  it("formats transitions and tones (NV-002)", () => {
    const rows = sdTransitionRows(SNAPSHOT.transitions, 1);
    expect(rows).toHaveLength(1);
    expect(rows[0]?.subject).toBe("0x1101.1 CameraObjects at 10.42.0.11");
    expect(rows[0]?.change).toBe("up → down");
    expect(sdTone("acked")).toBe("ok");
    expect(sdTone("requested")).toBe("pending");
    expect(sdTone("nacked")).toBe("fault");
    expect(sdTone("discarded")).toBe("fault");
  });
});
