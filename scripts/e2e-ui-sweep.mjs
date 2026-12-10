/**
 * Browser-mode UI sweep: what a happy-dom render cannot measure, measured in
 * a real layout engine (headless Chrome / Chromium over CDP) against the Vite
 * dev server with the TS mirror generator running.
 *
 *   VU-007  every numeric Trace column and live readout keeps its text width
 *           across 1,000 updates that run every digit position through all
 *           ten digit shapes (tabular numerals in the bundled fonts)
 *   VU-010  the nav rail measures 65 px collapsed and 240 px expanded, and
 *           every entry keeps its accessible name in both states
 *   VU-020  without the media query, the same sweep over every view with the
 *           rails open and closed finds a non-zero transition or animation
 *           only on the permitted sites: the rail width/label transition
 *           (inside a `*-rail` element, 225 ms width or opacity) and toast
 *           entry; the startup overlay keeps its fade and pulse
 *   VU-021  with prefers-reduced-motion forced, a computed-style sweep of every
 *           element (and ::before/::after) of every view, with the rails open
 *           and closed, finds no non-zero transition or animation; the
 *           startup overlay's fade and pulse are included
 *
 *   node scripts/e2e-ui-sweep.mjs [--chrome <path>] [--port <vite port>]
 *
 * Linux/macOS (the WebView2 harnesses are e2e-smoke/e2e-release). Exits 1 on
 * a failed check and prints one JSON line of measurements.
 */
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { CdpSession, cdpPageTarget, reachable, repoRoot, sleep, waitFor } from "./e2e-lib.mjs";

const arg = (name, fallback) => {
  const at = process.argv.indexOf(name);
  return at > 0 ? process.argv[at + 1] : fallback;
};
const CHROME = arg("--chrome", process.env.CHROME ?? "google-chrome");
const VITE_PORT = Number(arg("--port", "1420"));
const URL = `http://localhost:${VITE_PORT}`;
const CDP_PORT = 9300 + Math.floor(Math.random() * 4000);
const VIEWS = ["trace", "signals", "network", "recorder", "simulation", "automation", "protocols", "settings"];

const children = [];
function start(cmd, args, opts = {}) {
  const child = spawn(cmd, args, { stdio: "ignore", detached: true, ...opts });
  children.push(child);
  return child;
}
function stopAll() {
  for (const c of children) {
    try {
      process.kill(-c.pid, "SIGTERM");
    } catch {
      /* gone */
    }
  }
}

const failures = [];
const check = (ok, what) => {
  if (!ok) failures.push(what);
};

// --- in-page probes --------------------------------------------------------

/** VU-021 / VU-020: elements whose computed transition or animation is not zero. */
const MOTION_SWEEP = `(() => {
  // VU-020 permitted sites: the rail transition and toast entry.
  const permitted = (el, cs) =>
    (el.closest('[data-testid$="-rail"]') && /^(width|opacity)$/.test(cs.transitionProperty) && cs.transitionDuration === "0.225s" && cs.animationName === "none") ||
    !!el.closest('[data-toast]');
  const secs = (v) => Math.max(...v.split(",").map((s) => (s.trim().endsWith("ms") ? parseFloat(s) / 1000 : parseFloat(s)) || 0));
  const moving = [];
  const probe = (el, pseudo) => {
    const cs = getComputedStyle(el, pseudo);
    const t = secs(cs.transitionDuration) + secs(cs.transitionDelay);
    const a = cs.animationName !== "none" ? secs(cs.animationDuration) : 0;
    if ((t > 0 || a > 0) && pseudo === null && permitted(el, cs)) allowed += 1;
    else if (t > 0 || a > 0) {
      const id = el.getAttribute("data-testid") || el.id || (typeof el.className === "string" ? el.className.split(" ")[0] : el.tagName);
      moving.push((pseudo ?? "") + el.tagName.toLowerCase() + "[" + id + "] " + (t > 0 ? "transition " + cs.transitionProperty + " " + cs.transitionDuration : "") + (a > 0 ? " animation " + cs.animationName + " " + cs.animationDuration : ""));
    }
  };
  let n = 0;
  let allowed = 0;
  for (const el of document.querySelectorAll("*")) {
    n += 1;
    probe(el, null);
    probe(el, "::before");
    probe(el, "::after");
  }
  return { elements: n, moving, allowed };
})()`;

/** The startup overlay is gone after mount: put a copy back to read its rules. */
const OVERLAY_PROBE = `(() => {
  const o = document.createElement("div");
  o.id = "startup-overlay";
  const m = document.createElement("img");
  m.className = "mark";
  o.appendChild(m);
  document.body.appendChild(o);
  const r = { overlay: getComputedStyle(o).transitionDuration, overlayProperty: getComputedStyle(o).transitionProperty, mark: getComputedStyle(m).animationName + " " + getComputedStyle(m).animationDuration };
  o.remove();
  return r;
})()`;

/**
 * VU-007: for each numeric site, the width of its text in its own computed
 * font across 1,000 digit rewrites (position p of update k shows digit
 * (k + p) mod 10, so every position runs through all ten shapes).
 */
const TABULAR_PROBE = `(() => {
  const numericHeaders = ["No.", "Time", "Δ", "Δt", "Session", "Length"];
  const table = document.querySelector('[data-testid="trace-table"] table');
  const heads = table ? Array.from(table.querySelectorAll("thead th")).map((th) => th.textContent.trim()) : [];
  const sites = [];
  const row = table ? table.querySelector("tbody tr[data-index]") : null;
  if (row) {
    const cells = Array.from(row.children);
    heads.forEach((h, i) => {
      if (numericHeaders.some((n) => h.startsWith(n)) && cells[i]) sites.push({ name: "Trace " + h, el: cells[i] });
    });
  }
  for (const id of ["appbar-fps", "replay-time-readout", "trace-filtered-chip", "trace-file-count"]) {
    const el = document.querySelector('[data-testid="' + id + '"]');
    if (el) sites.push({ name: id, el });
  }
  const out = [];
  for (const { name, el } of sites) {
    const cs = getComputedStyle(el);
    const span = document.createElement("span");
    span.style.cssText = "position:absolute;visibility:hidden;white-space:pre;font:" + cs.font + ";font-variant-numeric:" + cs.fontVariantNumeric + ";letter-spacing:" + cs.letterSpacing;
    el.appendChild(span);
    const base = (el.textContent || "").replace(/\\s+/g, " ").trim() || "12.3456";
    const sample = /\\d/.test(base) ? base : "12.3456";
    const widths = new Set();
    let digits = 0;
    for (let k = 0; k < 1000; k += 1) {
      let p = 0;
      span.textContent = sample.replace(/\\d/g, () => String((k + p++) % 10));
      digits = p;
      widths.add(span.getBoundingClientRect().width.toFixed(3));
    }
    // Control: the same rewrites with proportional figures.
    span.style.fontVariantNumeric = "proportional-nums";
    const prop = new Set();
    for (let k = 0; k < 10; k += 1) {
      let p = 0;
      span.textContent = sample.replace(/\\d/g, () => String((k + p++) % 10));
      prop.add(span.getBoundingClientRect().width.toFixed(3));
    }
    span.remove();
    out.push({ name, sample, digits, tabular: cs.fontVariantNumeric, font: cs.fontFamily.split(",")[0], widths: [...widths], proportionalWidths: prop.size });
  }
  return out;
})()`;

const RAIL_PROBE = `(() => {
  const rail = document.querySelector('[data-testid="nav-rail"]');
  const names = Array.from(document.querySelectorAll('[data-testid^="nav-"][aria-label]')).map((e) => e.getAttribute("aria-label"));
  return { width: rail ? rail.getBoundingClientRect().width : null, names };
})()`;

/** Opens the first MUI select found (a Menu in a Popover); true when its listbox appeared. */
const MENU_OPEN = `(async () => {
  const b = document.querySelector('[role="combobox"][aria-haspopup="listbox"]');
  if (!b) return false;
  b.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0 }));
  await new Promise((r) => setTimeout(r, 300));
  return !!document.querySelector('[role="menu"], [role="listbox"]');
})()`;

const click = (testId) => `(() => { const el = document.querySelector('[data-testid="${testId}"]'); if (!el) return false; el.click(); return true; })()`;

// --- run -------------------------------------------------------------------

const profile = mkdtempSync(join(tmpdir(), "radeau-sweep-"));
let cdp = null;
try {
  if (!(await reachable(URL, 500))) {
    start("npx", ["vite", "--port", String(VITE_PORT), "--strictPort"], { cwd: repoRoot });
    if (!(await reachable(URL, 60_000))) throw new Error(`vite did not come up on ${URL}`);
  }
  start(CHROME, [
    "--headless=new",
    `--remote-debugging-port=${CDP_PORT}`,
    `--user-data-dir=${profile}`,
    "--no-first-run",
    "--no-default-browser-check",
    "--window-size=1440,900",
    "about:blank",
  ]);
  const target = await cdpPageTarget(CDP_PORT, 20_000);
  cdp = new CdpSession(target.webSocketDebuggerUrl);
  await cdp.open();
  await cdp.send("Page.enable");
  await cdp.send("Runtime.enable");
  await cdp.send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
  await cdp.send("Page.navigate", { url: URL });
  await waitFor(() => cdp.eval(`!!document.querySelector('[data-testid="nav-rail"]')`), 30_000, "app shell");
  await cdp.eval(`document.fonts.ready.then(() => true)`);

  const result = { vu007: null, vu010: null, vu020: null, vu021: null };

  // VU-010: measured widths and names in both states.
  const collapsed = await cdp.eval(RAIL_PROBE);
  await cdp.eval(click("appbar-rail-toggle"));
  await sleep(400);
  const expanded = await cdp.eval(RAIL_PROBE);
  await cdp.eval(click("appbar-rail-toggle"));
  await sleep(400);
  result.vu010 = { collapsed: collapsed.width, expanded: expanded.width, entries: collapsed.names.length };
  check(collapsed.width === 65, `VU-010 collapsed rail ${collapsed.width} px`);
  check(expanded.width === 240, `VU-010 expanded rail ${expanded.width} px`);
  check(
    collapsed.names.length >= 8 && JSON.stringify(collapsed.names) === JSON.stringify(expanded.names),
    `VU-010 accessible names differ: ${collapsed.names} / ${expanded.names}`,
  );

  // Rows to measure: start the mirror generator.
  await cdp.eval(click("nav-trace"));
  await cdp.eval(click("appbar-run-btn"));
  await waitFor(() => cdp.eval(`!!document.querySelector('[data-testid="trace-table"] tbody tr[data-index]')`), 15_000, "trace rows");
  await sleep(1500);
  const tab = await cdp.eval(TABULAR_PROBE);
  result.vu007 = tab.map((s) => ({ site: s.name, digits: s.digits, distinctWidths: s.widths.length, width: Number(s.widths[0]), font: s.font, proportionalWidths: s.proportionalWidths }));
  check(tab.length >= 3, `VU-007 found only ${tab.length} numeric sites`);
  for (const s of tab) {
    check(s.widths.length === 1, `VU-007 ${s.name}: ${s.widths.length} widths over 1000 updates (${s.widths.slice(0, 4)})`);
    check(/tabular-nums/.test(s.tabular), `VU-007 ${s.name}: font-variant-numeric ${s.tabular}`);
  }

  // VU-020: what moves without the media query, over every view, rails open
  // and closed, with each view's menus closed (MUI menus and dialogs mount
  // only when open; their transitions come from the same theme).
  {
    const movingNormal = new Set();
    let sweptNormal = 0;
    let railMoving = 0;
    for (const view of VIEWS) {
      await cdp.eval(click(`nav-${view}`));
      await sleep(600);
      for (const railOpen of [false, true]) {
        if (railOpen) await cdp.eval(click("appbar-rail-toggle"));
        await sleep(400);
        const s = await cdp.eval(MOTION_SWEEP);
        sweptNormal += s.elements;
        railMoving += s.allowed;
        for (const m of s.moving) movingNormal.add(`${view}: ${m}`);
        if (railOpen) await cdp.eval(click("appbar-rail-toggle"));
      }
    }
    // An open MUI select menu (Settings) as well: Popover, Menu, Backdrop.
    await cdp.eval(click("nav-settings"));
    await sleep(400);
    const opened = await cdp.eval(MENU_OPEN);
    await sleep(400);
    if (opened) {
      const s = await cdp.eval(MOTION_SWEEP);
      sweptNormal += s.elements;
      for (const m of s.moving) movingNormal.add(`menu: ${m}`);
      await cdp.eval(`(() => { const l = document.querySelector('[role="listbox"]'); l && l.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); return true; })()`);
      await sleep(300);
    }
    check(opened, "VU-020 no MUI select menu could be opened for the sweep");
    const overlayNormal = await cdp.eval(OVERLAY_PROBE);
    result.vu020 = { elementsSwept: sweptNormal, views: VIEWS.length, menuOpened: opened, railTransitions: railMoving, movingCount: movingNormal.size, moving: [...movingNormal].slice(0, 20), overlay: overlayNormal };
    check(railMoving > 0, "VU-020 the rail transition is gone (no permitted rail element moves)");
    check(movingNormal.size === 0, `VU-020 ${movingNormal.size} elements move outside the permitted sites: ${[...movingNormal].slice(0, 8).join("; ")}`);
    check(
      overlayNormal.overlay === "0.22s" && /^startup-pulse 1\.2s$/.test(overlayNormal.mark),
      `VU-020 startup overlay fade/pulse missing: ${JSON.stringify(overlayNormal)}`,
    );
  }

  // VU-021: the same sweep over every view with prefers-reduced-motion forced.
  await cdp.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  const moving = new Set();
  let swept = 0;
  for (const view of VIEWS) {
    await cdp.eval(click(`nav-${view}`));
    await sleep(600);
    for (const railOpen of [false, true]) {
      if (railOpen) await cdp.eval(click("appbar-rail-toggle"));
      await sleep(300);
      const s = await cdp.eval(MOTION_SWEEP);
      swept += s.elements;
      for (const m of s.moving) moving.add(`${view}: ${m}`);
      if (railOpen) await cdp.eval(click("appbar-rail-toggle"));
    }
  }
  const overlay = await cdp.eval(OVERLAY_PROBE);
  result.vu021 = { elementsSwept: swept, views: VIEWS.length, moving: [...moving].slice(0, 20), movingCount: moving.size, overlay };
  check(moving.size === 0, `VU-021 ${moving.size} elements still move under reduced motion: ${[...moving].slice(0, 5).join("; ")}`);
  check(overlay.overlay === "0s" && /none|0s/.test(overlay.mark), `VU-021 startup overlay: ${JSON.stringify(overlay)}`);

  await cdp.eval(click("appbar-run-btn"));
  console.log(JSON.stringify(result));
} catch (e) {
  failures.push(String(e?.stack ?? e));
} finally {
  cdp?.close();
  stopAll();
  await sleep(300);
  rmSync(profile, { recursive: true, force: true });
}
if (failures.length > 0) {
  console.error(`FAIL (${failures.length}):\n- ${failures.join("\n- ")}`);
  process.exit(1);
}
console.log("e2e-ui-sweep: VU-007, VU-010, VU-020, VU-021 passed");
