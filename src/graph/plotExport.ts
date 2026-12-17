/**
 * MG-004: per-pane CSV of the visible window. One builder serves the Export
 * button and the automation method `plot_export_csv` (which reaches the view
 * as `plot:export`), so an agent gets the same file a user saves.
 *
 * Columns: the time first, in seconds on the plot's own axis (seconds since
 * the file's first frame for a recording, GR-017; session time live), then
 * one column per visible signal of the pane, headed `name [unit]`. Rows: the
 * shared axis rows inside the shown X window where at least one of those
 * signals was captured (the GR-014 mask). A signal that only holds its
 * earlier value on a row leaves its cell empty: the file holds captured
 * samples, never the chart's zero-order hold.
 */
import type { Range } from "./layout";
import { plotStore, type PlotSnapshot, type PlotStore } from "./plotState";
import { frozenRows } from "./feed";
import { lowerBound, shownXRange, upperBound } from "./viewport";
import { fixedSeconds } from "./measure";
import {
  isDesktop,
  onPlotExport,
  pickSavePath,
  writePlotCsv,
  type PlotExportDone,
  type PlotExportRequest,
} from "../runtime/desktop";
import { signalSeries, type PlotSignal } from "../runtime/signalSeries";

/** What the builder reads: the series store's shape. */
export interface CsvSource {
  readonly x: Float64Array;
  column(id: string): Float64Array | null;
  sampled(id: string): Uint8Array | null;
}

export interface PaneCsv {
  readonly csv: string;
  /** Data rows, header excluded. */
  readonly rows: number;
  /** Header cells, time first. */
  readonly columns: string[];
}

export const TIME_HEADER = "time [s]";

/** RFC 4180 quoting for a header cell. */
function cell(text: string): string {
  return /[",\r\n]/.test(text) ? `"${text.replace(/"/g, '""')}"` : text;
}

export function columnHeader(s: Pick<PlotSignal, "name" | "unit">): string {
  const unit = s.unit.trim();
  return unit ? `${s.name} [${unit}]` : s.name;
}

/** Time with microsecond resolution, nanoseconds when it has them (ZM-004). */
export function formatTime(t: number): string {
  return fixedSeconds(t);
}

/**
 * A value at 15 significant digits (all a double holds exactly in decimal),
 * so scaling noise such as 20.400000000000002 reads 20.4.
 */
export function formatValue(v: number): string {
  return String(Number(v.toPrecision(15)));
}

/**
 * The CSV of `signals` (a pane's, in its order) over `window`; `hidden`
 * signals are left out like the chart leaves them out.
 */
export function buildPaneCsv(
  signals: readonly PlotSignal[],
  hidden: ReadonlySet<string>,
  src: CsvSource,
  window: Range | null,
  /** Rows of `src` the chart reads (fewer while paused); all by default. */
  len: number = src.x.length,
): PaneCsv {
  const shown = signals.filter((s) => !hidden.has(s.id));
  const columns = [TIME_HEADER, ...shown.map(columnHeader)];
  const lines = [columns.map(cell).join(",")];
  const x = src.x;
  const cols = shown.map((s) => src.column(s.id));
  const masks = shown.map((s) => src.sampled(s.id));
  let rows = 0;
  if (window !== null && shown.length > 0) {
    const n = Math.min(len, x.length);
    const from = lowerBound(x, n, window.min);
    const to = upperBound(x, n, window.max);
    const cells: string[] = new Array<string>(shown.length + 1);
    for (let r = from; r < to; r++) {
      let any = false;
      for (let k = 0; k < shown.length; k++) {
        const m = masks[k];
        const c = cols[k];
        const v = c && m && m[r] === 1 ? (c[r] as number) : NaN;
        if (Number.isFinite(v)) {
          cells[k + 1] = formatValue(v);
          any = true;
        } else {
          cells[k + 1] = "";
        }
      }
      if (!any) continue;
      cells[0] = formatTime(x[r] as number);
      lines.push(cells.join(","));
      rows += 1;
    }
  }
  return { csv: lines.join("\n") + "\n", rows, columns };
}

/**
 * The CSV of pane `pane` (1-based) as the view shows it now; while paused,
 * the frozen chart's window and rows, not the rows received since the pause.
 */
export function currentPaneCsv(
  pane: number,
  store: PlotStore = plotStore,
  src: CsvSource = signalSeries,
): PaneCsv | null {
  const snap = store.getSnapshot();
  const p = snap.panes[pane - 1];
  if (!p) return null;
  const x = src.x;
  const len = snap.paused ? frozenRows(x, x.length, store.pausedAt ?? Infinity) : x.length;
  const window = shownXRange(x, len, snap.live, snap.windowS, store.xRange);
  return buildPaneCsv(p.signals, snap.hidden, src, window, len);
}

/** Visible signals of a pane: the button is off without any. */
export function visibleCount(snap: PlotSnapshot, pane: number): number {
  return snap.panes[pane - 1]?.signals.filter((s) => !snap.hidden.has(s.id)).length ?? 0;
}

/** `radeau-signals-pane1-<yyyyMMdd-HHmmss>.csv` in local time. */
export function defaultCsvName(pane: number, now: Date = new Date()): string {
  const p2 = (n: number) => String(n).padStart(2, "0");
  const stamp = `${now.getFullYear()}${p2(now.getMonth() + 1)}${p2(now.getDate())}-${p2(now.getHours())}${p2(now.getMinutes())}${p2(now.getSeconds())}`;
  return `radeau-signals-pane${pane}-${stamp}.csv`;
}

export function formatCsvSummary(done: Pick<PlotExportDone, "rows" | "bytes">): string {
  const kb = Math.max(1, Math.round(done.bytes / 1024));
  return `Exported ${done.rows.toLocaleString("en-US")} rows · ${kb.toLocaleString("en-US")} KB`;
}

export interface CsvOutcome {
  readonly ok: boolean;
  readonly message: string;
  readonly done?: PlotExportDone;
}

/**
 * The Export button: save dialog, then the core writes the file. Browser
 * mode downloads it instead.
 */
export async function exportPaneCsv(pane: number): Promise<CsvOutcome> {
  const built = currentPaneCsv(pane);
  if (!built) return { ok: false, message: `pane ${pane} is not shown` };
  const name = defaultCsvName(pane);
  if (!isDesktop()) {
    const url = URL.createObjectURL(new Blob([built.csv], { type: "text/csv" }));
    const a = document.createElement("a");
    a.href = url;
    a.download = name;
    a.click();
    URL.revokeObjectURL(url);
    const bytes = new TextEncoder().encode(built.csv).length;
    return { ok: true, message: formatCsvSummary({ rows: built.rows, bytes }) };
  }
  let path: string | null;
  try {
    path = await pickSavePath(name);
  } catch (err) {
    return {
      ok: false,
      message: err instanceof Error ? err.message : String(err),
    };
  }
  if (!path) return { ok: false, message: "export cancelled" };
  try {
    // Built again after the dialog, so the file is the window shown when saved.
    const now = currentPaneCsv(pane) ?? built;
    const done = await writePlotCsv({ pane, path, ...now });
    return { ok: true, message: formatCsvSummary(done), done };
  } catch (err) {
    return {
      ok: false,
      message: err instanceof Error ? err.message : String(err),
    };
  }
}

/** Answers an agent's `plot:export` with the same CSV. */
export function answerExport(
  req: PlotExportRequest,
  write: typeof writePlotCsv = writePlotCsv,
  build: (pane: number) => PaneCsv | null = currentPaneCsv,
): Promise<unknown> {
  const built = build(req.pane) ?? {
    csv: `${TIME_HEADER}\n`,
    rows: 0,
    columns: [TIME_HEADER],
  };
  return write({
    request: req.id,
    pane: req.pane,
    path: req.path,
    ...built,
  }).catch(() => undefined);
}

/** Starts answering `plot:export`; returns a stop function. */
export function startPlotExport(): () => void {
  return onPlotExport((req) => void answerExport(req));
}
