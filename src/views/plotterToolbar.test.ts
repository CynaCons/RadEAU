import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

// VU-049: layout cannot be measured without a renderer; this pins the rule
// that was broken (a scrolling row), the sizes are checked in the running app.
describe("plotter toolbar (VU-049)", () => {
  it("wraps and does not scroll sideways", () => {
    const source = readFileSync("src/views/SignalsView.tsx", "utf8");
    const at = source.indexOf('data-testid="plotter-toolbar"');
    const toolbar = source.slice(source.lastIndexOf("<Stack", at), at);
    expect(toolbar).toContain('flexWrap="wrap"');
    expect(toolbar).not.toContain("overflowX");
  });
});
