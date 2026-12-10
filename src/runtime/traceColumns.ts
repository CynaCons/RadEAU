/**
 * Trace column widths (TR-022): the operator drags a column header's edge to
 * resize it; widths are clamped to set limits and kept between starts.
 *
 * Widths reach the table through CSS custom properties on the table wrapper
 * (`--trace-col-<id>`), not through React props: a drag rewrites those
 * properties directly on every pointer move, so the virtual table, its rows
 * and any open frame detail are never re-rendered or remounted while the
 * operator resizes (TR-023). The store is written once, on release.
 */

import { unwrapJson, uiSetting } from "./uiSettings";
import { shallowEqual } from "./useStoreSelector";

export const TRACE_COLUMN_WIDTHS_KEY = "trace.columnWidths";
export const MIN_COLUMN_WIDTH = 40;
export const MAX_COLUMN_WIDTH = 2000;

export type ColumnWidths = Readonly<Record<string, number>>;

export function clampColumnWidth(width: number): number {
  if (!Number.isFinite(width)) return MIN_COLUMN_WIDTH;
  return Math.round(Math.min(MAX_COLUMN_WIDTH, Math.max(MIN_COLUMN_WIDTH, width)));
}

/** Parses the stored widths; drops anything that is not a finite number. */
export function parseColumnWidths(raw: unknown): ColumnWidths {
  if (raw === null || raw === undefined) return {};
  try {
    const value: unknown = unwrapJson(raw);
    if (typeof value !== "object" || value === null || Array.isArray(value)) return {};
    const out: Record<string, number> = {};
    for (const [id, w] of Object.entries(value as Record<string, unknown>)) {
      if (typeof w === "number" && Number.isFinite(w)) out[id] = clampColumnWidth(w);
    }
    return out;
  } catch {
    return {};
  }
}

export const traceColumnWidths = uiSetting<ColumnWidths>(TRACE_COLUMN_WIDTHS_KEY, {}, parseColumnWidths, {
  sample: { name: 640, time: 150 },
  equals: shallowEqual,
});

export function setColumnWidth(id: string, width: number): void {
  const prev = traceColumnWidths.getSnapshot();
  const w = clampColumnWidth(width);
  if (prev[id] === w) return;
  traceColumnWidths.set({ ...prev, [id]: w });
}

/** Back to the default width (double-click on the handle). */
export function resetColumnWidth(id: string): void {
  const prev = traceColumnWidths.getSnapshot();
  if (!(id in prev)) return;
  const next = { ...prev };
  delete next[id];
  traceColumnWidths.set(next);
}

export function columnVar(id: string): string {
  return `--trace-col-${id}`;
}

export const TABLE_MIN_WIDTH_VAR = "--trace-table-min-width";

interface SizedColumn {
  id: string;
  width: number;
  resizable?: boolean;
}

export function effectiveWidth(column: SizedColumn, widths: ColumnWidths): number {
  return column.resizable === false ? column.width : (widths[column.id] ?? column.width);
}

/** The custom properties the table wrapper carries for these widths. */
export function columnWidthVars(columns: readonly SizedColumn[], widths: ColumnWidths): Record<string, string> {
  const vars: Record<string, string> = {};
  let total = 0;
  for (const c of columns) {
    const w = effectiveWidth(c, widths);
    vars[columnVar(c.id)] = `${w}px`;
    total += w;
  }
  vars[TABLE_MIN_WIDTH_VAR] = `${total}px`;
  return vars;
}
