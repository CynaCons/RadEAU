// Must stay the first import: it has to run before react-dom evaluates.
import "./devPerfTracks";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
// Fonts are bundled with the application (VU-006), never referenced by name
// and hoped for.
import "@fontsource/roboto/400.css";
import "@fontsource/roboto/500.css";
import "@fontsource/roboto/700.css";
import "@fontsource/roboto-mono/400.css";
import "@fontsource/roboto-mono/700.css";
import { App } from "./App";
import { autosaveStore } from "./runtime/autosaveStore";
import { installContextLossHotkey } from "./runtime/contextLossHotkey";
import { guardSelectAll } from "./runtime/selectAllGuard";
import { isDesktop, settingsGet, settingsSetUi } from "./runtime/desktop";
import { flushUiSettings, startUiSettings } from "./runtime/uiSettings";

installContextLossHotkey();
window.addEventListener("keydown", guardSelectAll);

/** A core that does not answer must not keep the window blank. */
const SETTINGS_WAIT_MS = 3_000;

async function loadSettings(): Promise<Record<string, unknown> | null> {
  const saved = await Promise.race([
    settingsGet(),
    new Promise<null>((resolve) => setTimeout(() => resolve(null), SETTINGS_WAIT_MS)),
  ]);
  autosaveStore.load(saved);
  return saved?.ui ?? null;
}

// VU-039: every saved setting is in place before the first render, so no
// view paints its defaults first and then jumps.
void startUiSettings({
  load: loadSettings,
  sink: isDesktop() ? { send: settingsSetUi } : null,
  storage: typeof localStorage === "undefined" ? null : localStorage,
}).finally(() => {
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
});

// A change typed in the last 300 ms is sent before the window goes.
window.addEventListener("beforeunload", () => void flushUiSettings());

// Startup overlay (VU-025): painted by index.html before any framework code;
// removed here after mount via a 220 ms fade.
requestAnimationFrame(() => {
  const overlay = document.getElementById("startup-overlay");
  if (!overlay) return;
  overlay.classList.add("fading");
  window.setTimeout(() => overlay.remove(), 240);
});
