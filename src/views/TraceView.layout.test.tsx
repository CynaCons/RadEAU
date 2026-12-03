// @vitest-environment happy-dom
// TR-018: the trace table fills the window width; Payload absorbs spare width.
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it } from "vitest";
import { columnsForMode, makeTableComponents } from "./TraceView";

describe("Trace table layout (TR-018)", () => {
  it("spans the full region width and lets Payload grow", async () => {
    (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
    const columns = columnsForMode("sequential");
    const { Table } = makeTableComponents(columns);
    const host = document.createElement("div");
    const root = createRoot(host);
    await act(async () => {
      root.render(createElement(Table as never, { style: {}, context: undefined }));
    });
    const table = host.querySelector("table")!;
    expect(table.style.width).toBe("100%");
    expect(table.style.tableLayout).toBe("fixed");
    const minWidth = columns.reduce((sum, c) => sum + c.width, 0);
    expect(table.style.minWidth).toBe(`${minWidth}px`);
    const cols = [...host.querySelectorAll("col")];
    const payload = cols[columns.findIndex((c) => c.id === "payload")]!;
    expect(payload.style.width).toBe("");
    expect(cols.filter((c) => c.style.width === "")).toHaveLength(1);
    await act(async () => root.unmount());
  });
});
