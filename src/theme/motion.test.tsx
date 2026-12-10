// @vitest-environment happy-dom
/**
 * VU-020: animation is limited to the rail transition, the startup fade and
 * pulse, and toast entry. The MUI theme switches off everything MUI would
 * animate (transitions, ripples, the autofill probe keyframes, the spinner);
 * the computed-style proof over every view in a real browser is
 * scripts/e2e-ui-sweep.mjs. Here: the theme contract and that rendered MUI
 * components carry no transition in their generated styles.
 */
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { Button, CircularProgress, IconButton, Switch, TextField, ThemeProvider } from "@mui/material";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it } from "vitest";
import { muiTheme } from "./muiTheme";

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return sources(path);
    return /\.(ts|tsx|css)$/.test(name) && !/\.test\.tsx?$/.test(name) ? [path] : [];
  });
}

describe("motion policy (VU-020)", () => {
  it("the theme builds no transition and every duration is zero", () => {
    expect(muiTheme.transitions.create(["background-color", "box-shadow"], { duration: 250 })).toBe("none");
    for (const d of Object.values(muiTheme.transitions.duration)) expect(d).toBe(0);
    expect(muiTheme.transitions.getAutoHeightDuration(400)).toBe(0);
    expect(muiTheme.components?.MuiButtonBase?.defaultProps?.disableRipple).toBe(true);
  });

  it("rendered buttons, switches, inputs and the busy indicator carry no transition or animation", async () => {
    (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    await act(async () => {
      root.render(
        createElement(
          ThemeProvider,
          { theme: muiTheme },
          createElement(Button, { variant: "contained" }, "Run"),
          createElement(IconButton, { "aria-label": "x" }, "x"),
          createElement(Switch),
          createElement(TextField, { label: "Port" }),
          createElement(CircularProgress, { size: 14 }),
        ),
      );
    });
    const moving: string[] = [];
    for (const el of container.querySelectorAll("*")) {
      const cs = getComputedStyle(el);
      const t = cs.transition || cs.getPropertyValue("transition");
      const a = cs.animationName || cs.getPropertyValue("animation-name");
      const anim = cs.animation || cs.getPropertyValue("animation");
      if ((t && t !== "none" && !/^all 0s/.test(t)) || (a && a !== "none") || (anim && anim !== "none" && !/^none/.test(anim))) {
        moving.push(`${el.className} t=${t} a=${a} anim=${anim}`);
      }
    }
    expect(container.querySelectorAll("*").length).toBeGreaterThan(10);
    expect(moving).toEqual([]);
    await act(async () => root.unmount());
  });

  it("no component source declares a transition or animation outside the rail", () => {
    const offenders = sources(join(__dirname, ".."))
      .filter((path) => !/(SecondaryRail|NavRail)\.tsx$/.test(path))
      .filter((path) => /\b(transition|animation)\s*:\s*["'`](?!none)/.test(readFileSync(path, "utf8")));
    expect(offenders).toEqual([]);
  });
});
