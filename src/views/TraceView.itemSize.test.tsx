// @vitest-environment happy-dom
// TR-020: an expanded row's dissection detail counts toward the virtualized
// item's height, so a detail taller than the viewport scrolls without the
// open row unmounting or the list jumping.
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";

vi.mock("../components/TraceDetailPanel", () => ({
  TraceDetailPanel: ({ idx }: { idx: number }) => createElement("div", { "data-testid": `detail-${idx}` }),
}));

import {
  columnsForMode,
  makeTableComponents,
  TRACE_ITEM_SIZING,
  traceItemSize,
  type TraceTableContext,
} from "./TraceView";
import type { TraceFrame } from "../runtime/frameModel";

function sized<T extends HTMLElement>(el: T, h: number): T {
  Object.defineProperty(el, "offsetHeight", { configurable: true, value: h });
  return el;
}

function row(index: number | null, h: number, detail = false): HTMLTableRowElement {
  const tr = sized(document.createElement("tr"), h);
  if (index !== null) tr.dataset["index"] = String(index);
  if (detail) tr.dataset["traceDetail"] = "";
  return tr;
}

describe("Trace virtual item size (TR-020)", () => {
  it("adds the trailing detail row to the expanded item and nothing else", () => {
    const body = document.createElement("tbody");
    const top = row(null, 640); // Virtuoso padding-top filler
    const r0 = row(0, 32);
    const r1 = row(1, 32);
    const detail = row(null, 2400, true);
    const r2 = row(2, 32);
    const bottom = row(null, 9000); // padding-bottom filler, no data-index
    body.append(top, r0, r1, detail, r2, bottom);
    expect(traceItemSize(r0, "offsetHeight")).toBe(32);
    expect(traceItemSize(r1, "offsetHeight")).toBe(32 + 2400);
    expect(traceItemSize(r2, "offsetHeight")).toBe(32);
  });

  it("does not count the padding filler after the last row", () => {
    const body = document.createElement("tbody");
    const last = row(7, 32);
    body.append(last, row(null, 5000));
    expect(traceItemSize(last, "offsetHeight")).toBe(32);
  });

  it("keeps rows measured: no fixed item height, detail-aware size function", () => {
    // Virtuoso does not leave fixed sizing when fixedItemHeight is dropped
    // after mount, so toggling it on expansion pinned the open detail at 32 px.
    expect(TRACE_ITEM_SIZING).not.toHaveProperty("fixedItemHeight");
    expect(TRACE_ITEM_SIZING.itemSize).toBe(traceItemSize);
    expect(TRACE_ITEM_SIZING.defaultItemHeight).toBe(32);
  });

  it("keeps widths untouched", () => {
    const tr = row(0, 32);
    Object.defineProperty(tr, "offsetWidth", { configurable: true, value: 1200 });
    document.createElement("tbody").append(tr, row(null, 800, true));
    expect(traceItemSize(tr, "offsetWidth")).toBe(1200);
  });

  it("marks the rendered dissection row so the item size includes it", async () => {
    (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
    const columns = columnsForMode("sequential");
    const { TableRow } = makeTableComponents(columns);
    const frame = { id: 5 } as unknown as TraceFrame;
    const context = {
      columns,
      rows: { length: 1, get: () => frame },
      mode: "sequential",
      pinned: new Set<string>(),
      onTogglePin: () => {},
      expansion: { slotKey: "5", idx: 42, showCapturedIdx: false },
      onToggleExpand: () => {},
      timeMode: "relative",
      sessionEpochMs: null,
    } as unknown as TraceTableContext;
    const table = document.createElement("table");
    const body = document.createElement("tbody");
    table.append(body);
    const root = createRoot(body);
    await act(async () => {
      root.render(
        createElement(TableRow as never, {
          context,
          "data-index": 0,
          "data-item-index": 0,
          style: {},
          children: createElement("td", null, "x"),
        }),
      );
    });
    const [itemRow, detailRow] = [...body.children] as HTMLElement[];
    expect(detailRow!.dataset["testid"]).toBe("trace-detail-row-42");
    expect(detailRow!.dataset["traceDetail"]).toBe("");
    sized(itemRow!, 32);
    sized(detailRow!, 1800);
    expect(traceItemSize(itemRow!, "offsetHeight")).toBe(1832);
    await act(async () => root.unmount());
  });
});
