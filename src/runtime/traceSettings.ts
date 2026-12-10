/**
 * The Trace view's saved choices (SRS_visual_ui §4.3a, VU-039): display
 * mode, time column, history window, pinned rows and column filters. Column
 * widths are in traceColumns.ts.
 */

import { DEFAULT_HISTORY_WINDOW, DEFAULT_TRACE_MODE, HISTORY_WINDOW_OPTIONS, type HistoryWindow, type TraceDisplayMode } from "./traceDisplay";
import { EMPTY_FILTER, type TraceFilter, type TraceFilterDir } from "./traceFilter";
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
  return { services: stringSet(o.services), names: stringSet(o.names), protocols, dirs };
}

const arr = <T>(s: ReadonlySet<T> | null): T[] | null => (s === null ? null : [...s]);

export function serializeTraceFilter(f: TraceFilter): unknown {
  return { services: arr(f.services), names: arr(f.names), protocols: arr(f.protocols), dirs: arr(f.dirs) };
}

const sameFilter = (a: TraceFilter, b: TraceFilter): boolean =>
  sameSet(a.services, b.services) && sameSet(a.names, b.names) && sameSet(a.protocols, b.protocols) && sameSet(a.dirs, b.dirs);

export const traceFilterSetting = uiSetting<TraceFilter>("trace.filter", EMPTY_FILTER, parseTraceFilter, {
  sample: { services: new Set(["4660:32769"]), names: null, protocols: new Set([17]), dirs: new Set(["rx"]) },
  serialize: serializeTraceFilter,
  equals: sameFilter,
});
