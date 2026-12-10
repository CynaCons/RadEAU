// @vitest-environment happy-dom
import { beforeEach, describe, expect, it } from "vitest";

import {
  clampColumnWidth,
  columnWidthVars,
  MAX_COLUMN_WIDTH,
  MIN_COLUMN_WIDTH,
  parseColumnWidths,
  resetColumnWidth,
  setColumnWidth,
  TRACE_COLUMN_WIDTHS_KEY,
  traceColumnWidths,
} from "./traceColumns";
import { uiSnapshot } from "./uiSettings";

describe("trace column widths (TR-022)", () => {
  beforeEach(() => {
    traceColumnWidths.set({});
    localStorage.clear();
  });

  it("clamps widths to the set limits", () => {
    expect(clampColumnWidth(5)).toBe(MIN_COLUMN_WIDTH);
    expect(clampColumnWidth(1e9)).toBe(MAX_COLUMN_WIDTH);
    expect(clampColumnWidth(Number.NaN)).toBe(MIN_COLUMN_WIDTH);
    expect(clampColumnWidth(321.6)).toBe(322);
  });

  it("parses stored widths and ignores malformed entries", () => {
    expect(parseColumnWidths(null)).toEqual({});
    expect(parseColumnWidths("not json")).toEqual({});
    expect(parseColumnWidths("[1,2]")).toEqual({});
    expect(parseColumnWidths('{"name":520,"time":"x","dir":3}')).toEqual({ name: 520, dir: MIN_COLUMN_WIDTH });
  });

  it("stores a width so the next start restores it, and resets to the default", () => {
    setColumnWidth("name", 640);
    expect(traceColumnWidths.getSnapshot()).toEqual({ name: 640 });
    // Saved in settings.json `ui` (VU-039); a fresh start parses it back.
    expect(uiSnapshot()[TRACE_COLUMN_WIDTHS_KEY]).toEqual({ name: 640 });
    expect(parseColumnWidths(uiSnapshot()[TRACE_COLUMN_WIDTHS_KEY])).toEqual({ name: 640 });
    resetColumnWidth("name");
    expect(traceColumnWidths.getSnapshot()).toEqual({});
  });

  it("turns widths into the wrapper's custom properties; icon columns keep theirs", () => {
    const columns = [
      { id: "expand", width: 40, resizable: false },
      { id: "name", width: 260 },
      { id: "payload", width: 300 },
    ];
    const vars = columnWidthVars(columns, { name: 900, expand: 400 });
    expect(vars).toEqual({
      "--trace-col-expand": "40px",
      "--trace-col-name": "900px",
      "--trace-col-payload": "300px",
      "--trace-table-min-width": "1240px",
    });
  });
});
