// @vitest-environment happy-dom
// VU-048: Settings shows only what works.
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it } from "vitest";

import { SettingsView } from "./SettingsView";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe("SettingsView shows only what works (VU-048)", () => {
  it("has no placeholder control and no version caption", async () => {
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    await act(async () => root.render(createElement(SettingsView)));
    expect(host.querySelector('[data-testid="settings-interface-panel"]')).not.toBeNull();
    expect(host.textContent).not.toContain("arrives");
    for (const gone of [
      "settings-transmit-only-switch",
      "settings-low-overhead-switch",
      "settings-automation-port-field",
      "settings-collect-stats-switch",
      "settings-log-sd-switch",
      "settings-memory-panel",
    ]) {
      expect(host.querySelector(`[data-testid="${gone}"]`), gone).toBeNull();
    }
    await act(async () => root.unmount());
    host.remove();
  });
});
