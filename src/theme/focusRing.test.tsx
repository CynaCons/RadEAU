// @vitest-environment happy-dom
/**
 * VU-024: keyboard focus shows a 2 px accent-primary outline at 2 px offset
 * on every interactive element. One global `:focus-visible` rule in the MUI
 * theme carries it; no component may switch outlines off. (The tab-through
 * of every view is checked in the running app.)
 */
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { CssBaseline, ThemeProvider } from "@mui/material";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it } from "vitest";
import { color, muiTheme } from "./muiTheme";

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return sources(path);
    return /\.(ts|tsx|css)$/.test(name) && !/\.test\.tsx?$/.test(name) ? [path] : [];
  });
}

describe("keyboard focus ring (VU-024)", () => {
  it("the theme injects one global :focus-visible rule: 2 px accent-primary outline, 2 px offset", async () => {
    (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    await act(async () => {
      root.render(createElement(ThemeProvider, { theme: muiTheme }, createElement(CssBaseline)));
    });
    const css = [...document.querySelectorAll("style")].map((s) => s.textContent ?? "").join("\n");
    // Switches, checkboxes and slider thumbs: the hidden input has the focus,
    // the visible root carries Mui-focusVisible.
    const rule = /body :focus-visible,\s*body \.Mui-focusVisible\s*\{([^}]*)\}/.exec(css);
    expect(rule).not.toBeNull();
    const body = (rule?.[1] ?? "").replace(/\s+/g, "");
    expect(body).toContain(`outline:2pxsolid${color["accent-primary"]}`);
    expect(body).toContain("outline-offset:2px");
    await act(async () => root.unmount());
  });

  it("no component switches the outline off", () => {
    const offenders = sources(join(__dirname, "..")).filter((path) =>
      /outline\s*:\s*(["']?none["']?|0\b|["']0["'])/.test(readFileSync(path, "utf8")),
    );
    expect(offenders).toEqual([]);
  });
});
