// @vitest-environment happy-dom
// VU-041: Settings › Saved settings shows the folder and the last save time and
// offers Reset to defaults behind a confirmation.
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";

const desktopMock = vi.hoisted(() => ({
  isDesktop: vi.fn(() => true),
  settingsGet: vi.fn(),
  settingsReset: vi.fn(),
}));

vi.mock("../runtime/desktop", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../runtime/desktop")>();
  return {
    ...actual,
    isDesktop: desktopMock.isDesktop,
    settingsGet: desktopMock.settingsGet,
    settingsReset: desktopMock.settingsReset,
  };
});

import { autosaveStore } from "../runtime/autosaveStore";
import { SavedSettingsPanel, savedAtText } from "./SavedSettingsPanel";

const SAVED_AT = Date.UTC(2026, 11, 10, 9, 46, 37);
const file = (over: Record<string, unknown> = {}) => ({
  autosave: true,
  dir: "/home/op/.config/com.cynacons.radeau",
  savedAtMs: SAVED_AT,
  ui: {},
  ...over,
});

async function render() {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => root.render(createElement(SavedSettingsPanel, { active: true })));
  const q = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`);
  return { root, q };
}

describe("Saved settings panel (VU-041)", () => {
  afterEach(() => {
    vi.clearAllMocks();
    document.body.innerHTML = "";
  });

  it("VU-041 shows the folder, the last save time and the autosave state read from settings_get", async () => {
    desktopMock.settingsGet.mockResolvedValue(file());
    const { root, q } = await render();
    expect(desktopMock.settingsGet).toHaveBeenCalled();
    expect(q("settings-saved-dir")?.textContent).toBe("/home/op/.config/com.cynacons.radeau/settings.json");
    expect(q("settings-saved-at")?.textContent).toBe(`Last saved ${savedAtText(SAVED_AT)}`);
    expect(q("settings-saved-autosave")?.textContent).toBe("Autosave on");

    desktopMock.settingsGet.mockResolvedValue(file({ autosave: false }));
    await act(async () => autosaveStore.refresh());
    expect(q("settings-saved-autosave")?.textContent).toBe("Autosave off");
    expect(q("settings-saved-at")?.textContent).toMatch(/^Changes are not being saved\. Last saved /);
    await act(async () => root.unmount());
  });

  it("VU-041 resets only after the confirmation; Cancel keeps every setting", async () => {
    desktopMock.settingsGet.mockResolvedValue(file());
    desktopMock.settingsReset.mockResolvedValue(file({ savedAtMs: SAVED_AT + 1000 }));
    const { root, q } = await render();

    await act(async () => q("settings-saved-reset")!.click());
    expect(q("settings-reset-dialog")).not.toBeNull();
    await act(async () => q("settings-reset-cancel")!.click());
    expect(desktopMock.settingsReset).not.toHaveBeenCalled();

    await act(async () => q("settings-saved-reset")!.click());
    await act(async () => q("settings-reset-confirm")!.click());
    expect(desktopMock.settingsReset).toHaveBeenCalledTimes(1);
    expect(q("settings-saved-at")?.textContent).toBe(`Last saved ${savedAtText(SAVED_AT + 1000)}`);
    await act(async () => root.unmount());
  });

  it("VU-041 names an unsaved file and has no reset in browser mode", async () => {
    expect(savedAtText(null)).toBe("not saved yet");
    desktopMock.isDesktop.mockReturnValue(false);
    const { root, q } = await render();
    expect((q("settings-saved-reset") as HTMLButtonElement).disabled).toBe(true);
    expect(desktopMock.settingsGet).not.toHaveBeenCalled();
    await act(async () => root.unmount());
    desktopMock.isDesktop.mockReturnValue(true);
  });
});
