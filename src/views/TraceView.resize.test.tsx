// @vitest-environment happy-dom
// TR-022/TR-023: dragging a header edge resizes the column through the
// wrapper's custom properties, live and without a React render; the width
// is stored once on release.
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it } from "vitest";

import { traceColumnWidths } from "../runtime/traceColumns";
import { ColumnResizeHandle, columnsForMode } from "./TraceView";

function pointer(type: string, clientX: number): Event {
  const e = new MouseEvent(type, { bubbles: true, clientX, button: 0 });
  Object.defineProperty(e, "pointerId", { value: 1 });
  return e;
}

describe("Trace column resize handle (TR-022, TR-023)", () => {
  it("resizes live through custom properties and stores the width on release", async () => {
    (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
    traceColumnWidths.set({});
    const columns = columnsForMode("sequential");
    const name = columns.find((c) => c.id === "name")!;
    const wrap = document.createElement("div");
    wrap.setAttribute("data-trace-columns", "");
    wrap.style.setProperty("--trace-col-name", "260px");
    wrap.style.setProperty("--trace-table-min-width", "1600px");
    const th = document.createElement("th");
    th.getBoundingClientRect = () => ({ width: 260 }) as DOMRect;
    wrap.append(th);
    document.body.append(wrap);
    const root = createRoot(th);
    let renders = 0;
    const Probe = () => {
      renders += 1;
      return createElement(ColumnResizeHandle, { column: name });
    };
    await act(async () => root.render(createElement(Probe)));
    const handle = th.querySelector<HTMLElement>("[data-testid='trace-col-resize-name']")!;
    expect(handle.getAttribute("role")).toBe("separator");
    const before = renders;

    await act(async () => {
      handle.dispatchEvent(pointer("pointerdown", 500));
      handle.dispatchEvent(pointer("pointermove", 700));
    });
    // Live: the property moved with the pointer, nothing stored yet.
    expect(wrap.style.getPropertyValue("--trace-col-name")).toBe("460px");
    expect(wrap.style.getPropertyValue("--trace-table-min-width")).toBe("1800px");
    expect(traceColumnWidths.getSnapshot()).toEqual({});
    expect(renders).toBe(before);

    await act(async () => {
      handle.dispatchEvent(pointer("pointermove", 900));
      handle.dispatchEvent(pointer("pointerup", 900));
    });
    expect(wrap.style.getPropertyValue("--trace-col-name")).toBe("660px");
    expect(traceColumnWidths.getSnapshot()).toEqual({ name: 660 });

    await act(async () => {
      handle.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    });
    expect(traceColumnWidths.getSnapshot()).toEqual({});
    await act(async () => root.unmount());
    wrap.remove();
  });

  it("gives every data column a handle but not the expand and pin columns", () => {
    const ids = columnsForMode("fixed").filter((c) => c.resizable === false).map((c) => c.id);
    expect(ids).toEqual(["expand", "pin"]);
  });
});
