// @vitest-environment happy-dom
/**
 * VU-023: states the colour shows also differ without colour. The running
 * app's grayscale review (v0.1.67) found these told apart by colour alone
 * (or a fill a few percent lighter): the selected renderer, Hex/Dec and PTP
 * history toggles, the Signals toolbar's pressed icon toggles, the legend's
 * spectrum toggle, the FFT detach button, an invalid text field's outline and
 * a filtered Trace column's header icon.
 */
import { ThemeProvider, ToggleButton, ToggleButtonGroup, TextField } from "@mui/material";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it } from "vitest";
import { EMPTY_FILTER } from "../runtime/traceFilter";
import { columnsForMode, renderHeader } from "../views/TraceView";
import { muiTheme } from "./muiTheme";
import { PRESSED_BAR, pressedBarSx } from "./stateCues";

async function mount(node: ReturnType<typeof createElement>) {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => root.render(createElement(ThemeProvider, { theme: muiTheme }, node)));
  const css = [...document.querySelectorAll("style")].map((s) => s.textContent ?? "").join("\n").replace(/\s+/g, "");
  return { container, css, done: async () => { await act(async () => root.unmount()); container.remove(); } };
}

describe("second non-chromatic indicators (VU-023)", () => {
  it("VU-023: a selected toggle button carries a bar along its foot", async () => {
    const m = await mount(
      createElement(ToggleButtonGroup, { value: "auto", exclusive: true }, [
        createElement(ToggleButton, { key: "a", value: "auto" }, "Auto"),
        createElement(ToggleButton, { key: "c", value: "canvas" }, "Canvas"),
      ]),
    );
    expect(m.container.querySelectorAll(".Mui-selected")).toHaveLength(1);
    expect(m.css).toMatch(/\.Mui-selected\{[^}]*box-shadow:inset0-2px0currentColor/);
    await m.done();
  });

  it("VU-023: an invalid field's outline is dashed and 2 px", async () => {
    const m = await mount(createElement(TextField, { error: true, value: "abc", size: "small" }));
    expect(m.container.querySelector(".Mui-error")).not.toBeNull();
    expect(m.css).toMatch(/\.Mui-error\.MuiOutlinedInput-notchedOutline\{[^}]*border-style:dashed;border-width:2px/);
    await m.done();
  });

  it("VU-023: a pressed icon toggle draws the same bar, an unpressed one none", () => {
    expect(pressedBarSx(true)).toEqual({ boxShadow: PRESSED_BAR });
    expect(pressedBarSx(false)).toEqual({ boxShadow: "none" });
  });

  it("VU-023: a filtered Trace column shows a funnel, an unfiltered one the list glyph", async () => {
    const columns = columnsForMode("sequential");
    const header = (dirs: TraceFilterDirs) =>
      mount(
        createElement("table", null,
          createElement("thead", null, renderHeader(columns, { ...EMPTY_FILTER, dirs }, () => undefined)),
        ),
      );
    const off = await header(null);
    const btn = off.container.querySelector('[data-testid="trace-filter-btn-dir"]')!;
    expect(btn.getAttribute("aria-pressed")).toBe("false");
    expect(btn.querySelector("svg")?.getAttribute("data-testid")).toBe("FilterListIcon");
    await off.done();
    const on = await header(new Set(["rx"] as const));
    const btnOn = on.container.querySelector('[data-testid="trace-filter-btn-dir"]')!;
    expect(btnOn.getAttribute("aria-pressed")).toBe("true");
    expect(btnOn.querySelector("svg")?.getAttribute("data-testid")).toBe("trace-filter-btn-dir-active");
    await on.done();
  });
});

type TraceFilterDirs = typeof EMPTY_FILTER.dirs;
