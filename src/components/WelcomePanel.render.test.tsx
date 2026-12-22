// @vitest-environment happy-dom
// DM-003, DM-005: the stopped, empty Trace offers the demo and names the files
// the window opens, with buttons for the same.
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";

const h = vi.hoisted(() => ({
  snap: { phase: "idle", error: null as string | null, info: null, available: true },
  listeners: new Set<() => void>(),
  started: 0,
}));

vi.mock("../runtime/demo", () => ({
  demoStore: {
    subscribe: (cb: () => void) => {
      h.listeners.add(cb);
      return () => h.listeners.delete(cb);
    },
    getSnapshot: () => h.snap,
    start: () => {
      h.started += 1;
      return Promise.resolve();
    },
  },
}));

import { WelcomePanel } from "./WelcomePanel";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let host: HTMLElement | null = null;

function render(): HTMLElement {
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
  act(() => root?.render(createElement(WelcomePanel)));
  return host;
}

const q = (el: HTMLElement, id: string) => el.querySelector<HTMLElement>(`[data-testid="${id}"]`);

afterEach(() => {
  act(() => root?.unmount());
  host?.remove();
  root = null;
  h.snap = { phase: "idle", error: null, info: null, available: true };
  h.started = 0;
});

describe("WelcomePanel", () => {
  it("dm_003 offers Try demo and starts it in one press", () => {
    const el = render();
    const btn = q(el, "welcome-try-demo") as HTMLButtonElement;
    expect(btn.textContent).toContain("Try demo");
    expect(btn.disabled).toBe(false);
    expect(el.textContent).toContain("No setup, no terminal.");
    act(() => btn.click());
    expect(h.started).toBe(1);
  });

  it("dm_005 names the droppable files and offers the same as buttons", () => {
    const el = render();
    const zone = q(el, "welcome-drop-zone");
    expect(zone?.textContent).toContain(".pcap .pcapng");
    expect(zone?.textContent).toContain(".arxml");
    expect(q(el, "welcome-open-capture")?.textContent).toBe("Open capture…");
    expect(q(el, "welcome-import-arxml")?.textContent).toBe("Import ARXML or DBC…");
  });

  it("dm_003 shows the start in progress and a failure", () => {
    h.snap = { phase: "error", error: "monitor link refused", info: null, available: true };
    const el = render();
    expect(q(el, "welcome-demo-error")?.textContent).toBe(
      "The demo could not start: monitor link refused",
    );
    act(() => {
      h.snap = { phase: "starting", error: null, info: null, available: true };
      for (const cb of h.listeners) cb();
    });
    const btn = q(el, "welcome-try-demo") as HTMLButtonElement;
    expect(btn.textContent).toContain("Starting demo…");
    expect(btn.disabled).toBe(true);
  });

  it("dm_003 says the demo needs the desktop app in a browser", () => {
    h.snap = { phase: "idle", error: null, info: null, available: false };
    const el = render();
    expect((q(el, "welcome-try-demo") as HTMLButtonElement).disabled).toBe(true);
    expect(el.textContent).toContain("The demo runs in the desktop app.");
  });
});
