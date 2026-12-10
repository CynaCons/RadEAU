/**
 * Automation view copy and pure helpers (SRS_visual_ui.md §5.5,
 * SRS_automation AU-032). No fabricated scripts or console output: the list
 * and the console show only what the engine's script runner reports.
 */

import type { ScriptLine, ScriptSummary } from "./desktop";

export const AUTOMATION_EMPTY =
  "no scripts run yet — pick a Python script and run it; it reaches RadEAU on the automation port";

export const AUTOMATION_DESKTOP_ONLY = "scripts run in the desktop app only";

/** Lines the console keeps per script (the engine keeps 5,000). */
export const CONSOLE_LINES = 5_000;

const SIGNALS: Record<number, string> = { 2: "SIGINT", 9: "SIGKILL", 15: "SIGTERM" };

/** One word or two for a script's state, as the list shows it. */
export function scriptStateText(s: ScriptSummary): string {
  if (s.running) return s.stopping ? "stopping…" : "running";
  if (s.error) return `failed: ${s.error}`;
  const how = s.signal !== null ? (SIGNALS[s.signal] ?? `signal ${s.signal}`) : `exit ${s.exitCode ?? "?"}`;
  return s.stopped ? `stopped (${how})` : how;
}

/** True when a finished script did not end cleanly (shown in `error`). */
export function scriptFailed(s: ScriptSummary): boolean {
  if (s.running || s.stopped) return false;
  return s.error !== null || s.signal !== null || (s.exitCode ?? 0) !== 0;
}

/** Lines over the rate limit, as the console header says it; "" for none. */
export function droppedText(s: ScriptSummary): string {
  const n = s.droppedStdout + s.droppedStderr;
  if (n === 0) return "";
  return `${n.toLocaleString("en-US")} line${n === 1 ? "" : "s"} over 50/s not shown`;
}

/** Appends newly polled lines, skipping any already held, keeping the tail. */
export function appendLines(
  held: readonly ScriptLine[],
  next: readonly ScriptLine[],
  cap = CONSOLE_LINES,
): ScriptLine[] {
  const last = held.at(-1)?.n ?? 0;
  const fresh = next.filter((l) => l.n > last);
  if (fresh.length === 0) return held as ScriptLine[];
  const all = held.concat(fresh);
  return all.length > cap ? all.slice(all.length - cap) : all;
}
