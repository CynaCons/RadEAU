// @vitest-environment happy-dom
import { describe, expect, it } from "vitest";

import { guardSelectAll } from "./selectAllGuard";

function press(target: Element): boolean {
  target.addEventListener("keydown", (e) => guardSelectAll(e as KeyboardEvent), { once: true });
  const e = new KeyboardEvent("keydown", { key: "a", ctrlKey: true, cancelable: true });
  target.dispatchEvent(e);
  return e.defaultPrevented;
}

describe("Ctrl+A (VU-051)", () => {
  it("selects nothing outside a text field", () => {
    expect(press(document.createElement("div"))).toBe(true);
    expect(press(document.createElement("input"))).toBe(false);
    expect(press(document.createElement("textarea"))).toBe(false);
  });
});
