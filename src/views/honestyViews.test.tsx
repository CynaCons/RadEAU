import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { AUTOMATION_EMPTY } from "../runtime/automationDisplay";
import { AutomationView } from "./AutomationView";
import { SimulationView } from "./SimulationView";

describe("SimulationView honesty (v0.1.6)", () => {
  it("opens on the rest-bus page and says honestly it needs the desktop app (RB-017)", () => {
    const html = renderToStaticMarkup(<SimulationView />);
    expect(html).toContain('data-testid="simulation-rail"');
    expect(html).toContain('data-testid="simulation-nav-restbus"');
    expect(html).toContain('data-testid="simulation-nav-presets"');
    expect(html).toContain('data-testid="simulation-restbus-desktop-only"');
    expect(html).not.toContain("restbus-start");
    // VU-048: no page for a simulation that does not exist.
    expect(html).not.toContain("simulation-nav-node");
    expect(html).not.toContain("simulation-nav-signal");
  });
});

describe("AutomationView honesty (v0.1.6, AU-032)", () => {
  it("renders the empty script list and an empty console with no fabricated output", () => {
    const html = renderToStaticMarkup(<AutomationView />);
    expect(html).toContain('data-testid="automation-script-list"');
    expect(html).toContain('data-testid="automation-empty"');
    expect(html).toContain(AUTOMATION_EMPTY);
    expect(html).toContain('data-testid="automation-console"');
    expect(html).toContain('data-testid="automation-console-clear-btn"');
    expect(html).not.toContain("sd_monitor_soak.py");
    // AU-032: the runner is desktop-only; the browser says so and cannot run.
    expect(html).toContain('data-testid="automation-desktop-only"');
    expect(html).toMatch(/<button[^>]*disabled=""[^>]*data-testid="automation-run-btn"|<button[^>]*data-testid="automation-run-btn"[^>]*disabled=""/);
    expect(html).not.toContain("automation-stop-btn");
    expect(html).not.toContain("automation-delete-btn");
    expect(html).not.toContain("fusion-baseline");
  });
});
