// @vitest-environment happy-dom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi, afterEach, beforeEach } from "vitest";

const desktopMock = vi.hoisted(() => ({
  traceAnalyze: vi.fn(),
}));

vi.mock("../runtime/desktop", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../runtime/desktop")>();
  return {
    ...actual,
    traceAnalyze: desktopMock.traceAnalyze,
  };
});

import { analysisStore } from "../runtime/analysisStore";
import { sessionStore } from "../runtime/sessionStore";
import { fixtureReport } from "./analysisReport.fixture";
import { resumeView, suspendView } from "../shell/viewLifecycle";
import { NetworkView } from "./NetworkView";
import { navigationStore } from "../shell/navigationStore";
import { protocolPageStore } from "../runtime/protocolsDisplay";

async function renderNetwork() {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => {
    resumeView("network");
    root.render(createElement(NetworkView));
  });
  return { container, root };
}

describe("NetworkView", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    desktopMock.traceAnalyze.mockReset();
  });

  afterEach(async () => {
    await act(async () => {
      await sessionStore.stop();
    });
    analysisStore.resetForTest();
    vi.restoreAllMocks();
  });

  it("renders honest empty states (NV-004) and updates stats when devgen runs", async () => {
    const { container, root } = await renderNetwork();

    // The Connection panel shows the current source and link state from sessionStore
    expect(container.querySelector('[data-testid="network-connection-panel"]')).not.toBeNull();
    const sourceKind = container.querySelector('[data-testid="network-source-kind"]');
    expect(sourceKind).not.toBeNull();
    expect(sourceKind?.textContent).toBeTruthy();

    // Topology canvas (NV-007) shows its empty state; SD monitor / PTP stay honest (NV-004)
    expect(container.querySelector('[data-testid="network-topology-panel"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="topology-empty"]')).not.toBeNull();
    expect(container.querySelectorAll('[data-testid="topology-node"]').length).toBe(0);

    // VU-035: SOME/IP, SD monitor and PTP moved to Protocols; a line links to them
    expect(container.querySelector('[data-testid="network-sd-panel"]')).toBeNull();
    expect(container.querySelector('[data-testid="network-ptp-panel"]')).toBeNull();
    expect(container.querySelector('[data-testid="network-someip-panel"]')).toBeNull();
    expect(container.querySelector('[data-testid="network-protocols-links"]')).not.toBeNull();

    // Ensure stats are not present yet
    expect(container.querySelector('[data-testid="network-stat-received"]')).toBeNull();

    // Start session
    await act(async () => {
      await sessionStore.start();
    });

    // Advance time for stats (MIRROR_STATS_MS is 1000)
    await act(async () => {
      vi.advanceTimersByTime(1100);
    });

    // live counters update when a devgen session runs
    const received = container.querySelector('[data-testid="network-stat-received"]');
    expect(received).not.toBeNull();
    expect(received?.textContent).toMatch(/Received/);

    const emitted = container.querySelector('[data-testid="network-stat-emitted"]');
    expect(emitted).not.toBeNull();
    expect(emitted?.textContent).toMatch(/Emitted/);

    await act(async () => {
      suspendView("network");
      root.unmount();
    });
  });

  it("runs AN-008 analysis and renders snapshot tables", async () => {
    desktopMock.traceAnalyze.mockResolvedValueOnce(fixtureReport);
    const { container, root } = await renderNetwork();

    const button = container.querySelector<HTMLButtonElement>(
      '[data-testid="network-analyze-btn"]',
    );
    expect(button).not.toBeNull();

    await act(async () => {
      button?.click();
      await Promise.resolve();
    });

    expect(desktopMock.traceAnalyze).toHaveBeenCalledWith({ kind: "ring" }, undefined);
    expect(container.querySelector('[data-testid="network-analysis-caption"]')?.textContent)
      .toMatch(/Snapshot of 4,200 frames · \d{2}:\d{2}:\d{2}/);
    expect(container.querySelector('[data-testid="network-endpoints-table"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="network-conversations-table"]')).not.toBeNull();
    // The protocol tables render in the Protocols view now (VU-035)
    expect(container.querySelector('[data-testid="network-someip-table"]')).toBeNull();

    await act(async () => {
      suspendView("network");
      root.unmount();
    });
  });

  it("links each moved panel to its Protocols page (VU-035)", async () => {
    const { container, root } = await renderNetwork();
    expect(navigationStore.getSnapshot()).toBe("trace");
    const links = Array.from(
      container.querySelectorAll<HTMLButtonElement>('[data-testid^="network-link-"]'),
    ).map((el) => [el.dataset["testid"], el.textContent]);
    expect(links).toEqual([
      ["network-link-someip", "SOME/IP"],
      ["network-link-sd", "SOME/IP-SD"],
      ["network-link-ptp", "PTP"],
    ]);

    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-testid="network-link-sd"]')?.click();
    });
    expect(navigationStore.getSnapshot()).toBe("protocols");
    expect(protocolPageStore.getSnapshot()).toBe("sd");

    await act(async () => {
      navigationStore.navigate("trace");
      protocolPageStore.set("someip");
      suspendView("network");
      root.unmount();
    });
  });
});
