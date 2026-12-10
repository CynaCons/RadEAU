// @vitest-environment happy-dom
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const desktopState = vi.hoisted(() => ({
  automationCb: null as ((s: unknown) => void) | null,
  captureStateCb: null as ((s: unknown) => void) | null,
  closeConfirmCb: null as ((s: unknown) => void) | null,
}));

vi.mock("../runtime/desktop", () => ({
  closeWindow: vi.fn(),
  confirmCloseWindow: vi.fn(),
  onCloseConfirm: vi.fn((cb: (busy: unknown) => void) => {
    desktopState.closeConfirmCb = cb;
    return () => {
      desktopState.closeConfirmCb = null;
    };
  }),
  onFrameBatch: vi.fn(() => () => {}),
  reportUiStats: vi.fn(),
  minimizeWindow: vi.fn(),
  toggleMaximizeWindow: vi.fn(),
  onMaximizedChange: vi.fn((cb: (maximized: boolean) => void) => {
    cb(false);
    return () => {};
  }),
  onAutomationClients: vi.fn((cb: (s: unknown) => void) => {
    desktopState.automationCb = cb;
    return () => {
      desktopState.automationCb = null;
    };
  }),
  // VU-031: the session store saves a changed source 400 ms later, which can
  // fire after this file's tests are done.
  settingsSetCapture: vi.fn(async () => {}),
  startCapture: vi.fn(async () => true),
  stopCapture: vi.fn(async () => {}),
  onCaptureSession: vi.fn(() => () => {}),
  onCaptureLink: vi.fn(() => () => {}),
  onCaptureStats: vi.fn(() => () => {}),
  onCaptureState: vi.fn((cb: (s: unknown) => void) => {
    desktopState.captureStateCb = cb;
    return () => {
      desktopState.captureStateCb = null;
    };
  }),
  appInfo: vi.fn(async () => ({
    version: "0.1.0",
    buildProfile: "browser",
    os: "test",
    devgenAvailable: true,
  })),
  dependencyProbe: vi.fn(async () => []),
  onRecordingState: vi.fn(() => () => {}),
  recordingArm: vi.fn(async (armed: boolean) => ({
    armed,
    active: false,
    path: null,
    frames: 0,
    bytes: 0,
    dropped: 0,
    error: null,
    dir: "browser",
    startedMs: null,
  })),
  recordingDirSet: vi.fn(async (dir: string) => dir),
  recordingList: vi.fn(async () => []),
  recordingState: vi.fn(async () => ({
    armed: false,
    active: false,
    path: null,
    frames: 0,
    bytes: 0,
    dropped: 0,
    error: null,
    dir: "browser",
    startedMs: null,
  })),
}));

import { AGENT_SLOT_WIDTH, AppTopBar, FPS_SLOT_WIDTH, closeConfirmText } from "./AppTopBar";

describe("AppTopBar automation mirroring", () => {
  let host: HTMLDivElement;
  let root: Root;
  const q = (id: string) => host.querySelector<HTMLElement>(`[data-testid="${id}"]`);

  beforeEach(async () => {
    (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
    host = document.createElement("div");
    document.body.append(host);
    root = createRoot(host);
    await act(async () => root.render(createElement(AppTopBar, { onToggleRail: vi.fn() })));
  });

  afterEach(async () => {
    await act(async () => root.unmount());
    host.remove();
  });

  it("AU-003 flips the run control from capture:state without local commands", async () => {
    expect(q("appbar-run-btn")?.textContent).toMatch(/start/i);

    await act(async () => {
      desktopState.captureStateCb?.({
        running: true,
        source: { kind: "sim", addr: "127.0.0.1:5560" },
      });
    });

    expect(q("appbar-run-btn")?.textContent).toMatch(/stop/i);
  });

  it("AU-009 shows and hides the Agent chip from automation:clients", async () => {
    expect(q("appbar-agent-chip")).toBeNull();

    await act(async () => {
      desktopState.automationCb?.({ count: 2, lastMethod: "capture_start" });
    });

    const chip = q("appbar-agent-chip");
    expect(chip).not.toBeNull();
    expect(chip?.textContent).toBe("Agent");
    expect(chip?.getAttribute("aria-label")).toBe("2 agent client(s) · last: capture_start");

    await act(async () => {
      desktopState.automationCb?.({ count: 0, lastMethod: "capture_stop" });
    });

    expect(q("appbar-agent-chip")).toBeNull();
  });

  it("VU-044 keeps the agent and fps slots laid out whether or not they show", async () => {
    // The bar's children in order, and each slot's fixed width, before and after.
    const layout = () => {
      const bar = q("app-bar");
      const order = Array.from(bar?.children ?? []).map((el) => el.getAttribute("data-testid") ?? el.tagName);
      const width = (id: string) => q(id) && getComputedStyle(q(id) as HTMLElement).width;
      return { order, agent: width("appbar-agent-slot"), fps: width("appbar-fps-slot") };
    };
    const idle = layout();
    expect(idle.agent).toBe(`${AGENT_SLOT_WIDTH}px`);
    expect(idle.fps).toBe(`${FPS_SLOT_WIDTH}px`);

    await act(async () => {
      desktopState.automationCb?.({ count: 1, lastMethod: "trace_query" });
      desktopState.captureStateCb?.({ running: true, source: { kind: "sim", addr: "127.0.0.1:5560" } });
    });
    expect(q("appbar-agent-slot")?.contains(q("appbar-agent-chip"))).toBe(true);
    expect(q("appbar-fps-slot")?.contains(q("appbar-fps"))).toBe(true);
    expect(layout()).toEqual(idle);

    await act(async () => {
      desktopState.automationCb?.({ count: 0, lastMethod: "trace_query" });
      desktopState.captureStateCb?.({ running: false, source: null });
    });
    expect(q("appbar-agent-chip")).toBeNull();
    expect(layout()).toEqual(idle);
  });

  it("VU-029 shows the fps readout only while a session runs", async () => {
    await act(async () => {
      desktopState.captureStateCb?.({ running: false, source: null });
    });
    expect(q("appbar-fps")).toBeNull();
    await act(async () => {
      desktopState.captureStateCb?.({ running: true, source: { kind: "sim", addr: "127.0.0.1:5560" } });
    });
    expect(q("appbar-fps")?.textContent).toMatch(/^\d+ fps$/);
    await act(async () => {
      desktopState.captureStateCb?.({ running: false, source: null });
    });
    expect(q("appbar-fps")).toBeNull();
  });

  it("VU-030 asks before closing while a capture or the rest-bus runs", async () => {
    expect(closeConfirmText({ capture: true, restbus: false })).toBe("Closing RadEAU stops the capture.");
    expect(closeConfirmText({ capture: true, restbus: true })).toBe(
      "Closing RadEAU stops the capture and the rest-bus.",
    );
    await act(async () => {
      desktopState.closeConfirmCb?.({ capture: false, restbus: true });
    });
    const dialog = document.querySelector('[data-testid="close-confirm-dialog"]');
    expect(dialog?.textContent).toContain("Closing RadEAU stops the rest-bus.");
    await act(async () => {
      document.querySelector<HTMLElement>('[data-testid="close-confirm-cancel"]')?.click();
    });
    const { confirmCloseWindow } = await import("../runtime/desktop");
    expect(confirmCloseWindow).not.toHaveBeenCalled();
  });
});
