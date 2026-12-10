// @vitest-environment happy-dom
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { traceFilterHistorySetting } from "../runtime/traceSettings";
import { TraceFilterBar, draftState } from "./TraceFilterBar";

function setInputValue(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set;
  setter?.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

const q = (id: string) => document.body.querySelector(`[data-testid="${id}"]`);

describe("TraceFilterBar (TR-027, TR-028)", () => {
  let root: Root;
  let container: HTMLDivElement;

  beforeEach(() => {
    (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => root.unmount());
    document.body.innerHTML = "";
  });

  it("TR-027: an invalid expression shows its error in place and is not applied; a valid one applies and enters the history", async () => {
    const onApply = vi.fn();
    await act(async () => {
      root.render(createElement(TraceFilterBar, { applied: "someip", onApply }));
    });
    const input = q("trace-filter-expr-input") as HTMLInputElement;
    expect(input.value).toBe("someip");
    expect(q("trace-filter-expr-box")!.getAttribute("data-state")).toBe("applied");

    await act(async () => setInputValue(input, "someip && len >"));
    expect(q("trace-filter-expr-box")!.getAttribute("data-state")).toBe("invalid");
    expect(q("trace-filter-expr-error-text")!.textContent).toBe(
      "expected a value after '>' at column 16 · the previous filter still applies",
    );
    // The marked character is the end (a space stands in for it).
    expect(q("trace-filter-expr-error-mark")!.textContent).toBe(" ");
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(onApply).not.toHaveBeenCalled();
    expect((q("trace-filter-expr-apply") as HTMLButtonElement).disabled).toBe(true);

    await act(async () => setInputValue(input, "someip && len > 64"));
    expect(q("trace-filter-expr-error")).toBeNull();
    expect(q("trace-filter-expr-box")!.getAttribute("data-state")).toBe("valid");
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(onApply).toHaveBeenCalledWith("someip && len > 64");
    expect(traceFilterHistorySetting.getSnapshot()[0]).toBe("someip && len > 64");

    // A bad character is marked where it is.
    await act(async () => setInputValue(input, "len == 1 ^ 2"));
    expect(q("trace-filter-expr-error-mark")!.textContent).toBe("^");
    // Escape restores the applied text.
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(input.value).toBe("someip");
  });

  it("TR-027: the bar's state follows the draft", () => {
    expect(draftState("", null, true)).toBe("empty");
    expect(draftState(" sd ", "sd", true)).toBe("applied");
    expect(draftState("sd", null, true)).toBe("valid");
    expect(draftState("sd ==", "sd", false)).toBe("invalid");
  });
});
