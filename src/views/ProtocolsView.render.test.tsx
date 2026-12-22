// @vitest-environment happy-dom
// VU-033 / VU-035: the Protocols view, its rail and the panels moved from Network.
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const desktopMock = vi.hoisted(() => ({ traceAnalyze: vi.fn() }));

vi.mock("../runtime/desktop", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../runtime/desktop")>();
  return { ...actual, traceAnalyze: desktopMock.traceAnalyze };
});

import { analysisStore } from "../runtime/analysisStore";
import {
  parseProtocolPage,
  parseRailExpanded,
  PROTOCOLS_PAGE_KEY,
  PROTOCOLS_RAIL_KEY,
  protocolPageStore,
  protocolsRailStore,
} from "../runtime/protocolsDisplay";
import { uiSnapshot } from "../runtime/uiSettings";
import {
  AUTO_REFRESH_KEY,
  autoRefreshStore,
  refreshPeriodStore,
} from "../runtime/protocolsRefresh";
import { sessionStore } from "../runtime/sessionStore";
import { resumeView, suspendView } from "../shell/viewLifecycle";
import { VIEWS } from "../shell/viewRegistry";
import { fixtureReport } from "./analysisReport.fixture";
import { ProtocolsView } from "./ProtocolsView";

async function renderProtocols() {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => {
    resumeView("protocols");
    root.render(createElement(ProtocolsView));
  });
  const q = (id: string) => container.querySelector<HTMLElement>(`[data-testid="${id}"]`);
  return { container, root, q };
}

describe("ProtocolsView", () => {
  beforeEach(() => {
    desktopMock.traceAnalyze.mockReset();
  });

  beforeEach(() => {
    protocolPageStore.set("someip");
  });

  afterEach(async () => {
    analysisStore.resetForTest();
    protocolPageStore.set("someip");
    protocolsRailStore.set(true);
  });

  it("is in the main rail between Automation and Settings (VU-033)", () => {
    const ids = VIEWS.map((v) => v.id);
    expect(ids.indexOf("protocols")).toBe(ids.indexOf("automation") + 1);
    expect(ids.indexOf("settings")).toBe(ids.indexOf("protocols") + 1);
    expect(VIEWS.find((v) => v.id === "protocols")?.label).toBe("Protocols");
  });

  it("lists DoIP, SOME/IP, SOME/IP-SD, PTP and CAN, all enabled, and opens on DoIP (VU-033, VU-034)", async () => {
    protocolPageStore.set(parseProtocolPage(null));
    const { container, root, q } = await renderProtocols();
    const entries = Array.from(
      container.querySelectorAll<HTMLElement>('[data-testid^="protocols-nav-"]:not([data-testid$="-caption"])'),
    ).map((el) => el.getAttribute("aria-label"));
    expect(entries).toEqual(["DoIP", "SOME/IP", "SOME/IP-SD", "PTP", "CAN"]);
    expect(container.querySelectorAll("button[data-testid^=protocols-nav-]:disabled").length).toBe(0);
    expect(q("protocols-nav-doip")?.getAttribute("aria-current")).toBe("page");
    expect(q("doip-page")).not.toBeNull();
    expect(q("protocols-source-strip")).toBeNull();

    await act(async () => q("protocols-nav-someip")?.click());
    expect(q("doip-page")).toBeNull();
    expect(q("protocols-page-someip")).not.toBeNull();
    await act(async () => {
      suspendView("protocols");
      root.unmount();
    });
  });

  it("carries the SOME/IP, SD and PTP panels with their Network test ids (VU-035)", async () => {
    desktopMock.traceAnalyze.mockResolvedValueOnce(fixtureReport);
    const { root, q } = await renderProtocols();

    expect(q("network-someip-panel")).not.toBeNull();
    expect(q("network-someip-empty")).not.toBeNull();

    await act(async () => {
      q("protocols-analyze-btn")?.click();
      await Promise.resolve();
    });
    expect(desktopMock.traceAnalyze).toHaveBeenCalledWith({ kind: "ring" }, undefined);
    expect(q("protocols-analysis-caption")?.textContent).toMatch(/Snapshot of 4,200 frames/);
    expect(q("network-someip-table")).not.toBeNull();
    expect(q("network-someip-row-0x1101-0x8001")).not.toBeNull();
    expect(q("network-sd-panel")).toBeNull();

    await act(async () => q("protocols-nav-sd")?.click());
    expect(q("network-sd-table")).not.toBeNull();
    expect(q("network-someip-panel")).toBeNull();

    await act(async () => q("protocols-nav-ptp")?.click());
    expect(q("network-ptp-table")?.textContent).toContain("125.0000 ms");

    await act(async () => {
      suspendView("protocols");
      root.unmount();
    });
  });

  it("remembers the page and the rail state between starts (VU-033)", async () => {
    const { root, q } = await renderProtocols();
    await act(async () => q("protocols-nav-ptp")?.click());
    expect(uiSnapshot()[PROTOCOLS_PAGE_KEY]).toBe("ptp");

    expect(q("protocols-rail")?.dataset["expanded"]).toBe("true");
    await act(async () => q("protocols-rail-toggle")?.click());
    expect(q("protocols-rail")?.dataset["expanded"]).toBe("false");
    expect(uiSnapshot()[PROTOCOLS_RAIL_KEY]).toBe(false);

    // What a fresh start reads back (settings.json `ui`, VU-039)
    expect(parseProtocolPage(uiSnapshot()[PROTOCOLS_PAGE_KEY])).toBe("ptp");
    expect(parseRailExpanded(uiSnapshot()[PROTOCOLS_RAIL_KEY])).toBe(false);
    // and the localStorage form of v0.1.36..v0.1.41
    expect(parseProtocolPage('"ptp"')).toBe("ptp");
    expect(parseRailExpanded("false")).toBe(false);
    await act(async () => {
      suspendView("protocols");
      root.unmount();
    });
  });

  it("falls back to the first page, DoIP, for a missing or unknown saved page", () => {
    expect(parseProtocolPage(null)).toBe("doip");
    expect(parseProtocolPage('"x"')).toBe("doip");
    expect(parseProtocolPage('"doip"')).toBe("doip");
    expect(parseProtocolPage("garbage{")).toBe("doip");
    expect(parseProtocolPage('"sd"')).toBe("sd");
    expect(parseRailExpanded(null)).toBe(true);
  });

  it("auto refresh re-runs the analysis every period while the session runs, keeping the tables (VU-042)", async () => {
    vi.useFakeTimers();
    try {
      desktopMock.traceAnalyze.mockResolvedValue(fixtureReport);
      protocolPageStore.set("someip");
      refreshPeriodStore.set(2000);
      const { root, q } = await renderProtocols();
      expect(q("protocols-refresh-caption")).toBeNull();

      await act(async () => q("protocols-autorefresh-switch")?.querySelector("input")?.click());
      expect(autoRefreshStore.getSnapshot()).toBe(true);
      expect(uiSnapshot()[AUTO_REFRESH_KEY]).toBe(true);
      // Session stopped: nothing runs yet (§4.3)
      await act(async () => {
        vi.advanceTimersByTime(5000);
      });
      expect(desktopMock.traceAnalyze).not.toHaveBeenCalled();

      await act(async () => {
        await sessionStore.start();
      });
      await act(async () => {
        vi.advanceTimersByTime(1);
      });
      expect(desktopMock.traceAnalyze).toHaveBeenCalledTimes(1);
      expect(q("network-someip-table")).not.toBeNull();
      expect(q("protocols-refresh-caption")?.textContent).toMatch(/^refreshed \d\d:\d\d:\d\d · every 2 s$/);

      // The next refresh is in flight: the previous tables stay on screen
      let release: (r: typeof fixtureReport) => void = () => {};
      desktopMock.traceAnalyze.mockImplementationOnce(
        () => new Promise((resolve) => (release = resolve)),
      );
      await act(async () => {
        vi.advanceTimersByTime(2000);
      });
      expect(desktopMock.traceAnalyze).toHaveBeenCalledTimes(2);
      expect(q("network-someip-table")).not.toBeNull();
      await act(async () => {
        release(fixtureReport);
        await Promise.resolve();
      });
      expect(q("network-someip-table")).not.toBeNull();

      // Stop: one last refresh, then idle
      await act(async () => {
        await sessionStore.stop();
      });
      await act(async () => {
        vi.advanceTimersByTime(10_000);
      });
      const afterStop = desktopMock.traceAnalyze.mock.calls.length;
      expect(afterStop).toBe(3);
      await act(async () => {
        vi.advanceTimersByTime(10_000);
      });
      expect(desktopMock.traceAnalyze).toHaveBeenCalledTimes(3);

      await act(async () => {
        autoRefreshStore.set(false);
        suspendView("protocols");
        root.unmount();
      });
    } finally {
      await act(async () => {
        await sessionStore.stop();
      });
      vi.useRealTimers();
    }
  });
});
