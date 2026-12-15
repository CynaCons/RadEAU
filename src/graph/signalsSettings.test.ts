import { afterEach, describe, expect, it } from "vitest";
import { hydrateUiSettings, resetUiSettingsForTest, uiSnapshot } from "../runtime/uiSettings";
import {
  clampSplit,
  DEFAULT_PLOT_OPTIONS,
  paneSplitSetting,
  parsePlotOptions,
  splitKeyStep,
  SPLIT_DEFAULT,
  stepSplit,
} from "./signalsSettings";

afterEach(() => resetUiSettingsForTest());

describe("split view divider (MG-006)", () => {
  it("clamps pane 1's share to 15–85 % and each pane to at least 80 px", () => {
    expect(clampSplit(0.05)).toBe(0.15);
    expect(clampSplit(0.95)).toBe(0.85);
    expect(clampSplit(0.4)).toBe(0.4);
    expect(clampSplit(Number.NaN)).toBe(SPLIT_DEFAULT);
    // 400 px: 80 px is 20 %, tighter than 15 %.
    expect(clampSplit(0.1, 400)).toBeCloseTo(0.2, 9);
    expect(clampSplit(0.9, 400)).toBeCloseTo(0.8, 9);
    // 1000 px: the percentages bind.
    expect(clampSplit(0.1, 1000)).toBe(0.15);
    // Too short for two 80 px panes: 50/50.
    expect(clampSplit(0.2, 150)).toBe(SPLIT_DEFAULT);
  });

  it("arrow keys step 5 % and stop at the limits", () => {
    expect(splitKeyStep("ArrowDown")).toBe(0.05);
    expect(splitKeyStep("ArrowUp")).toBe(-0.05);
    expect(splitKeyStep("ArrowLeft")).toBe(0);
    expect(stepSplit(0.5, 0.05)).toBe(0.55);
    expect(stepSplit(0.37, -0.05)).toBe(0.32);
    expect(stepSplit(0.17, -0.05)).toBe(0.15);
    expect(stepSplit(0.85, 0.05)).toBe(0.85);
    expect(stepSplit(0.25, -0.05, 400)).toBeCloseTo(0.2, 9);
  });

  it("is saved as ui.signals.paneSplit and comes back; a bad value reads as 50/50 or clamps", () => {
    expect(paneSplitSetting.getSnapshot()).toBe(SPLIT_DEFAULT);
    paneSplitSetting.set(0.3);
    expect(uiSnapshot()["signals.paneSplit"]).toBe(0.3);
    resetUiSettingsForTest();
    expect(paneSplitSetting.getSnapshot()).toBe(SPLIT_DEFAULT);
    hydrateUiSettings({ "signals.paneSplit": 0.3 });
    expect(paneSplitSetting.getSnapshot()).toBe(0.3);
    hydrateUiSettings({ "signals.paneSplit": "garbage" });
    expect(paneSplitSetting.getSnapshot()).toBe(SPLIT_DEFAULT);
    hydrateUiSettings({ "signals.paneSplit": 0.99 });
    expect(paneSplitSetting.getSnapshot()).toBe(0.85);
  });
});

describe("interpolation option (GR-023)", () => {
  it("is linear by default and when the saved value is unknown; step is kept", () => {
    expect(DEFAULT_PLOT_OPTIONS.interpolation).toBe("linear");
    expect(parsePlotOptions({}).interpolation).toBe("linear");
    expect(parsePlotOptions({ interpolation: "cubic" }).interpolation).toBe("linear");
    expect(parsePlotOptions({ interpolation: "step" }).interpolation).toBe("step");
  });
});
