import { describe, expect, it } from "vitest";

import { AUTOMATION_EMPTY, appendLines, droppedText, scriptFailed, scriptStateText } from "./automationDisplay";
import type { ScriptLine, ScriptSummary } from "./desktop";

/** Former fabricated script / console strings that must never reappear. */
const FABRICATED = [
  "sd_monitor_soak.py",
  "fusion_latency_report.py",
  "camera_dropout_probe.py",
  "replay_regression.py",
  "ptp_offset_export.py",
  "RadEAU automation API",
  "session open: fusion-baseline",
];

const base: ScriptSummary = {
  id: 1,
  path: "/x/capture_status.py",
  name: "capture_status.py",
  args: [],
  interpreter: "python3",
  pid: 42,
  running: false,
  stopping: false,
  stopped: false,
  exitCode: 0,
  signal: null,
  error: null,
  startedMs: 0,
  elapsedMs: 10,
  lines: 3,
  droppedStdout: 0,
  droppedStderr: 0,
};

const line = (n: number): ScriptLine => ({ n, stream: "stdout", tMs: n, text: `l${n}` });

describe("automationDisplay honesty", () => {
  it("uses the pinned empty-state copy", () => {
    expect(AUTOMATION_EMPTY).toBe(
      "no scripts run yet — pick a Python script and run it; it reaches RadEAU on the automation port",
    );
  });

  it("never embeds fabricated script names or console output", () => {
    for (const bad of FABRICATED) {
      expect(AUTOMATION_EMPTY.includes(bad), `fabricated string leaked: ${bad}`).toBe(false);
    }
  });
});

// AU-032: the list names each script's state from the engine's report.
describe("script runner display (AU-032)", () => {
  it("names running, stopping, exits, stops and failures", () => {
    expect(scriptStateText({ ...base, running: true })).toBe("running");
    expect(scriptStateText({ ...base, running: true, stopping: true })).toBe("stopping…");
    expect(scriptStateText(base)).toBe("exit 0");
    expect(scriptStateText({ ...base, exitCode: 3 })).toBe("exit 3");
    expect(scriptStateText({ ...base, stopped: true, exitCode: null, signal: 15 })).toBe("stopped (SIGTERM)");
    expect(scriptStateText({ ...base, stopped: true, exitCode: null, signal: 9 })).toBe("stopped (SIGKILL)");
    expect(scriptStateText({ ...base, exitCode: null, error: "boom" })).toBe("failed: boom");
    expect(scriptFailed({ ...base, exitCode: 3 })).toBe(true);
    expect(scriptFailed(base)).toBe(false);
    expect(scriptFailed({ ...base, stopped: true, signal: 15 })).toBe(false);
  });

  it("counts lines over the rate limit", () => {
    expect(droppedText(base)).toBe("");
    expect(droppedText({ ...base, droppedStdout: 9950, droppedStderr: 1 })).toBe("9,951 lines over 50/s not shown");
  });

  it("appends polled lines once and keeps the tail", () => {
    const held = appendLines([], [line(1), line(2)]);
    expect(appendLines(held, [line(2), line(3)]).map((l) => l.n)).toEqual([1, 2, 3]);
    expect(appendLines(held, [line(1)])).toBe(held);
    expect(appendLines(held, [line(3), line(4)], 3).map((l) => l.n)).toEqual([2, 3, 4]);
  });
});
