/**
 * The Trace view's saved choices (SRS_visual_ui §4.3a, VU-039): display
 * mode, time column, history window, pinned rows and column filters. Column
 * widths are in traceColumns.ts.
 */

import { DEFAULT_HISTORY_WINDOW, DEFAULT_TRACE_MODE, HISTORY_WINDOW_OPTIONS, type HistoryWindow, type TraceDisplayMode } from "./traceDisplay";
import { parseFilterExpr } from "./filterExpr";
import { EMPTY_FILTER, activeExpr, type TraceFilter, type TraceFilterDir } from "./traceFilter";
import { DEFAULT_TRACE_TIME_MODE, type TraceTimeMode } from "./traceTime";
import { parseOneOf, uiSetting } from "./uiSettings";

export const traceModeSetting = uiSetting<TraceDisplayMode>(
  "trace.mode",
  DEFAULT_TRACE_MODE,
  parseOneOf<TraceDisplayMode>(["fixed", "sequential"], DEFAULT_TRACE_MODE),
  { sample: "sequential" },
);

export const traceTimeModeSetting = uiSetting<TraceTimeMode>(
  "trace.timeMode",
  DEFAULT_TRACE_TIME_MODE,
  parseOneOf<TraceTimeMode>(["session", "wall"], DEFAULT_TRACE_TIME_MODE),
  { sample: "wall" },
);

export const traceHistoryWindowSetting = uiSetting<HistoryWindow>(
  "trace.historyWindow",
  DEFAULT_HISTORY_WINDOW,
  parseOneOf<HistoryWindow>(HISTORY_WINDOW_OPTIONS, DEFAULT_HISTORY_WINDOW),
  { sample: 10_000 },
);

const MAX_SAVED_KEYS = 4096;
/** TR-027/TR-028: longest expression kept (history, saved filters, the applied one). */
export const MAX_EXPR_CHARS = 2000;

function stringSet(v: unknown): ReadonlySet<string> | null {
  if (!Array.isArray(v)) return null;
  return new Set(v.filter((x): x is string => typeof x === "string").slice(0, MAX_SAVED_KEYS));
}

const sameSet = <T>(a: ReadonlySet<T> | null, b: ReadonlySet<T> | null): boolean =>
  a === b || (a !== null && b !== null && a.size === b.size && [...a].every((x) => b.has(x)));

export const tracePinnedSetting = uiSetting<ReadonlySet<string>>(
  "trace.pinned",
  new Set<string>(),
  (v) => stringSet(v) ?? new Set<string>(),
  { sample: new Set(["0x1234:0x8001", "doip:0x8001"]), serialize: (s) => [...s], equals: sameSet },
);

const DIRS: readonly TraceFilterDir[] = ["rx", "tx", "unknown"];

export function parseTraceFilter(v: unknown): TraceFilter {
  if (typeof v !== "object" || v === null) return EMPTY_FILTER;
  const o = v as Partial<Record<keyof TraceFilter, unknown>>;
  const protocols = Array.isArray(o.protocols)
    ? new Set(o.protocols.filter((x): x is number => typeof x === "number" && Number.isInteger(x)))
    : null;
  const dirsRaw = stringSet(o.dirs);
  const dirs = dirsRaw === null ? null : new Set([...dirsRaw].filter((d): d is TraceFilterDir => DIRS.includes(d as TraceFilterDir)));
  const expr = typeof o.expr === "string" && o.expr.length <= MAX_EXPR_CHARS && parseFilterExpr(o.expr).ok ? o.expr : null;
  return { services: stringSet(o.services), names: stringSet(o.names), protocols, dirs, expr };
}

const arr = <T>(s: ReadonlySet<T> | null): T[] | null => (s === null ? null : [...s]);

export function serializeTraceFilter(f: TraceFilter): unknown {
  return {
    services: arr(f.services),
    names: arr(f.names),
    protocols: arr(f.protocols),
    dirs: arr(f.dirs),
    expr: activeExpr(f),
  };
}

const sameFilter = (a: TraceFilter, b: TraceFilter): boolean =>
  sameSet(a.services, b.services) &&
  sameSet(a.names, b.names) &&
  sameSet(a.protocols, b.protocols) &&
  sameSet(a.dirs, b.dirs) &&
  activeExpr(a) === activeExpr(b);

export const traceFilterSetting = uiSetting<TraceFilter>("trace.filter", EMPTY_FILTER, parseTraceFilter, {
  sample: {
    services: new Set(["4660:32769"]),
    names: null,
    protocols: new Set([17]),
    dirs: new Set(["rx"]),
    expr: "someip.service == 0x1234 && dir == rx",
  },
  serialize: serializeTraceFilter,
  equals: sameFilter,
});

/** TR-028: the last 20 applied expressions, newest first, no repeats. */
export const FILTER_HISTORY_CAP = 20;

function exprList(v: unknown, cap: number): string[] {
  if (!Array.isArray(v)) return [];
  const out: string[] = [];
  for (const x of v) {
    if (typeof x !== "string" || x.trim() === "" || x.length > MAX_EXPR_CHARS || out.includes(x)) continue;
    out.push(x);
    if (out.length >= cap) break;
  }
  return out;
}

const sameList = (a: readonly string[], b: readonly string[]): boolean =>
  a === b || (a.length === b.length && a.every((x, i) => x === b[i]));

export const traceFilterHistorySetting = uiSetting<readonly string[]>(
  "trace.filterHistory",
  [],
  (v) => exprList(v, FILTER_HISTORY_CAP),
  { sample: ["doip && uds.sid == 0x22", "someip"], equals: sameList },
);

/** TR-028: `expr` goes to the top of the history, which keeps 20. */
export function pushFilterHistory(history: readonly string[], expr: string): readonly string[] {
  const e = expr.trim();
  if (e === "") return history;
  return [e, ...history.filter((x) => x !== e)].slice(0, FILTER_HISTORY_CAP);
}

/** TR-028: a named saved filter. */
export interface SavedFilter {
  name: string;
  expr: string;
}

export const SAVED_FILTERS_CAP = 100;

function parseSavedFilters(v: unknown): readonly SavedFilter[] {
  if (!Array.isArray(v)) return [];
  const out: SavedFilter[] = [];
  for (const x of v) {
    if (typeof x !== "object" || x === null) continue;
    const { name, expr } = x as Record<string, unknown>;
    if (typeof name !== "string" || typeof expr !== "string") continue;
    const n = name.trim().slice(0, 80);
    if (n === "" || expr.trim() === "" || expr.length > MAX_EXPR_CHARS || out.some((s) => s.name === n)) continue;
    out.push({ name: n, expr });
    if (out.length >= SAVED_FILTERS_CAP) break;
  }
  return out;
}

export const traceSavedFiltersSetting = uiSetting<readonly SavedFilter[]>(
  "trace.savedFilters",
  [],
  parseSavedFilters,
  {
    sample: [{ name: "UDS reads", expr: "doip && uds.sid == 0x22" }],
    equals: (a, b) => a.length === b.length && a.every((x, i) => x.name === b[i]!.name && x.expr === b[i]!.expr),
  },
);

/** TR-028: saves `expr` under `name`, replacing a filter of that name in place. */
export function saveNamedFilter(saved: readonly SavedFilter[], name: string, expr: string): readonly SavedFilter[] {
  const n = name.trim().slice(0, 80);
  if (n === "" || expr.trim() === "") return saved;
  const at = saved.findIndex((s) => s.name === n);
  if (at >= 0) return saved.map((s, i) => (i === at ? { name: n, expr } : s));
  return [...saved, { name: n, expr }].slice(0, SAVED_FILTERS_CAP);
}

export function deleteNamedFilter(saved: readonly SavedFilter[], name: string): readonly SavedFilter[] {
  return saved.filter((s) => s.name !== name);
}
