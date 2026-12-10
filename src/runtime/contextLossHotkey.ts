/**
 * GR-006 live check: in a debug build (the one that offers the devgen
 * source), Ctrl+Alt+Shift+L loses the WebGL2 context of every mounted chart
 * through WEBGL_lose_context, so the 10 s forced re-init can be watched in
 * the running app and read back from `ui_stats.graph`. Release builds ignore
 * the keys.
 */
import { appInfoStore } from "./appInfoStore";
import { loseAllContexts } from "./graphStats";

function isContextLossChord(e: Pick<KeyboardEvent, "key" | "ctrlKey" | "altKey" | "shiftKey">): boolean {
  return e.ctrlKey && e.altKey && e.shiftKey && e.key.toLowerCase() === "l";
}

export function installContextLossHotkey(): void {
  if (typeof window === "undefined") return;
  void appInfoStore
    .ensureLoaded()
    .then((info) => {
      if (!info.devgenAvailable) return;
      window.addEventListener("keydown", (e) => {
        if (!isContextLossChord(e)) return;
        e.preventDefault();
        const n = loseAllContexts();
        console.warn(`[graph] debug: forced WebGL2 context loss on ${n} chart(s)`);
      });
    })
    .catch(() => undefined);
}
