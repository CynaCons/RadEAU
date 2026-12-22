/**
 * Trace file mode (SRS_trace_view §3, TR-025): an opened capture file is
 * listed whole, frames numbered from 1 as Wireshark numbers them, read from
 * the file page by page (`trace_file_page`) instead of the live ring. Column
 * filters run in the core over the whole file. A page cache keeps the rows
 * around the viewport; a missing row is a placeholder until its page lands.
 */

import {
  onReplayClosed,
  onReplayOpened,
  onTraceFileFilterProgress,
  traceFileDistinct,
  traceFilePage,
  type FileFilter,
  type FilePage,
  type ReplayInfo,
} from "./desktop";
import { onCanNames, projectRow, renameCanRow, type TraceFrame } from "./frameModel";
import { sessionStore } from "./sessionStore";
import type { DisplayRows } from "./traceDisplay";
import {
  activeExpr,
  distinctValues,
  isFilterActive,
  type TraceFilter,
  type TraceFilterColumn,
  type TraceFilterOption,
} from "./traceFilter";

/** Rows per `trace_file_page` call. */
export const FILE_PAGE_ROWS = 200;
/** Pages kept (LRU): 60 × 200 rows around the viewport and the last jumps. */
const PAGE_CACHE_CAP = 60;
/**
 * TR-026: rows per window of the list. A browser cannot lay out a list
 * taller than about 2^25 px (1,048,576 rows of 32 px in WebKitGTK and
 * Chromium): a larger file is listed in windows of 500,000 rows.
 */
export const FILE_WINDOW_ROWS = 500_000;

export interface TraceFileSnapshot {
  /** The listed file, or null in ring mode. */
  readonly path: string | null;
  readonly info: ReplayInfo | null;
  /** Rows listed (all frames, or the matches of the filter). */
  readonly total: number;
  /** Bumped when a page lands: the table re-reads its rows. */
  readonly version: number;
  /** True while the filter's whole-file pass runs. */
  readonly filtering: boolean;
  /** TR-027: share of the file the running filter pass has read (0..1), null before the first report. */
  readonly filterProgress: number | null;
  readonly error: string | null;
  /** The last file opened, kept while back in ring mode (to return to it). */
  readonly lastPath: string | null;
  /** True while a column filter is applied (`total` counts its matches). */
  readonly filtered: boolean;
  /** TR-026: first row of the listed window (0 unless the list is longer than a window). */
  readonly windowStart: number;
  /** A row (within the window) to scroll to, bumped by `goToFrame`. */
  readonly jump: { index: number; seq: number } | null;
}

export function toFileFilter(f: TraceFilter): FileFilter | null {
  if (!isFilterActive(f)) return null;
  return {
    services: f.services === null ? null : [...f.services],
    names: f.names === null ? null : [...f.names],
    protocols: f.protocols === null ? null : [...f.protocols],
    dirs: f.dirs === null ? null : [...f.dirs],
    // TR-027: the expression runs in the core over the file.
    expr: activeExpr(f),
  };
}

function filterKey(filter: FileFilter | null): string {
  if (filter === null) return "";
  const sorted = (v: readonly (string | number)[] | null) =>
    v === null ? null : [...v].map(String).sort();
  return JSON.stringify([
    sorted(filter.services),
    sorted(filter.names),
    sorted(filter.protocols),
    sorted(filter.dirs),
    filter.expr ?? null,
  ]);
}

function errMessage(err: unknown): string {
  if (err instanceof Error) return err.message;
  return String(err);
}

/** A placeholder row while its page is read. */
function pendingRow(frame: number): TraceFrame {
  return {
    id: -frame,
    tS: 0,
    time: "",
    dir: "unknown",
    source: "",
    sourceTitle: "",
    protocol: "",
    serviceMethod: "",
    name: "reading…",
    type: "",
    session: "",
    length: "",
    payload: "",
    deltaGlobal: "",
    deltaKey: "",
    channel: "",
    key: `pending:${frame}`,
    proto: -1,
    sv: 0,
    m: 0,
    srcEp: 0,
    ty: 0,
    se: 0,
    sa: 0,
    da: 0,
    sm: 0,
    vl: -1,
    rc: -1,
    ch: 0,
  };
}

/** Projects a page; Δ columns run within the page (the previous row of a page start is not known). */
export function projectPage(page: Pick<FilePage, "batch" | "endpoints"> & Partial<Pick<FilePage, "channels">>): TraceFrame[] {
  const rows: TraceFrame[] = [];
  const lastByKey = new Map<string, number>();
  let prevT: number | null = null;
  for (let k = 0; k < page.batch.i.length; k += 1) {
    const row = projectRow(page.batch, k, prevT, lastByKey, page.endpoints, page.channels);
    // The time column of a file is relative to its first frame.
    lastByKey.set(row.key, row.tS);
    prevT = row.tS;
    rows.push(row);
  }
  return rows;
}

type PageReader = typeof traceFilePage;

export class TraceFileStore {
  private path: string | null = null;
  private lastPath: string | null = null;
  private info: ReplayInfo | null = null;
  private total = 0;
  private version = 0;
  private filtering = false;
  private filterProgress: number | null = null;
  private error: string | null = null;
  private filter: FileFilter | null = null;
  private filterId = "";
  private pages = new Map<number, TraceFrame[]>();
  private inflight = new Set<number>();
  private listeners = new Set<() => void>();
  private snapshot: TraceFileSnapshot;
  /** Bumped on every file/filter change: late pages of the old view are dropped. */
  private generation = 0;
  private windowStart = 0;
  private jump: { index: number; seq: number } | null = null;

  constructor(private readonly readPage: PageReader = traceFilePage, listen = true) {
    this.snapshot = this.build();
    if (listen) {
      // CN-010: pages read before a DBC was loaded take its names.
      onCanNames(() => this.renameCanRows());
      // TR-025: replay_open (Recorder, a dropped file or an agent) lists the file.
      onReplayOpened((info) => this.open(info));
      // CP-044: a closed file leaves the Trace (no "List file" offer either).
      onReplayClosed(() => this.forget());
      // TR-027: the whole-file filter pass reports its progress.
      onTraceFileFilterProgress((p) => {
        if (!this.filtering || p.path !== this.path || p.total <= 0) return;
        this.filterProgress = Math.min(1, p.done / p.total);
        this.publish();
      });
      // A capture from any other source shows its frames: back to the ring.
      let wasRunning = false;
      sessionStore.subscribe(() => {
        const s = sessionStore.getSnapshot();
        if (s.running && !wasRunning && s.sourceKind !== "pcap" && this.path !== null) this.close();
        wasRunning = s.running;
      });
    }
  }

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): TraceFileSnapshot => this.snapshot;

  /** Lists `info`'s file in the Trace. */
  open(info: ReplayInfo): void {
    this.info = info;
    this.path = info.path;
    this.lastPath = info.path;
    this.total = info.frames;
    this.reset();
    this.publish();
    this.fetch(0);
  }

  /** Another source started: the Trace shows the ring again; the file can be listed again. */
  close(): void {
    this.path = null;
    this.reset();
    this.publish();
  }

  /** CP-044: the file was closed: back to the ring and nothing to return to. */
  forget(): void {
    this.path = null;
    this.lastPath = null;
    this.info = null;
    this.total = 0;
    this.filtering = false;
    this.filterProgress = null;
    this.reset();
    this.publish();
  }

  /** Returns to the last opened file. */
  reopen(): void {
    if (this.info === null) return;
    this.open(this.info);
  }

  setFilter(filter: TraceFilter): void {
    const next = toFileFilter(filter);
    const id = filterKey(next);
    if (id === this.filterId) return;
    this.filter = next;
    this.filterId = id;
    this.reset();
    this.total = next === null ? (this.info?.frames ?? 0) : 0;
    this.filtering = next !== null;
    this.filterProgress = null;
    this.publish();
    this.fetch(0);
  }

  /** TR-026: shows the window holding row `start` (0-based). */
  setWindow(start: number): void {
    const clamped = Math.max(0, Math.min(start, Math.max(0, this.total - 1)));
    const next = Math.floor(clamped / FILE_WINDOW_ROWS) * FILE_WINDOW_ROWS;
    if (next === this.windowStart) return;
    this.windowStart = next;
    this.version += 1;
    this.publish();
  }

  /**
   * Scrolls to frame `frame` (from 1). Unfiltered rows are file positions;
   * with a filter the first listed row at or after `frame` is found among
   * the loaded pages, else the frame is not listed. False when not listed.
   */
  goToFrame(frame: number): boolean {
    if (this.path === null || !Number.isFinite(frame) || frame < 1) return false;
    let row: number | null = null;
    if (this.filter === null) {
      if (frame > this.total) return false;
      row = frame - 1;
    } else {
      for (const [page, rows] of [...this.pages.entries()].sort((a, b) => a[0] - b[0])) {
        const at = rows.findIndex((r) => r.id >= frame);
        if (at >= 0) {
          row = page * FILE_PAGE_ROWS + at;
          break;
        }
      }
      if (row === null) return false;
    }
    this.setWindow(row);
    this.jump = { index: row - this.windowStart, seq: (this.jump?.seq ?? 0) + 1 };
    this.publish();
    return true;
  }

  /** The rows the table shows. `get` never throws: missing rows are placeholders. */
  rows(): DisplayRows {
    const start = this.windowStart;
    const total = Math.max(0, Math.min(FILE_WINDOW_ROWS, this.total - start));
    return {
      length: total,
      get: (windowIndex: number): TraceFrame => {
        const index = start + windowIndex;
        const page = Math.floor(index / FILE_PAGE_ROWS);
        const rows = this.pages.get(page);
        const row = rows?.[index - page * FILE_PAGE_ROWS];
        if (row !== undefined) {
          // LRU: touched pages move to the back.
          this.pages.delete(page);
          this.pages.set(page, rows!);
          return row;
        }
        this.fetch(page);
        return pendingRow(index + 1);
      },
    };
  }

  /** Filter popover options over the whole file. */
  async distinct(column: TraceFilterColumn): Promise<TraceFilterOption[]> {
    if (this.path === null) return [];
    const d = await traceFileDistinct({ path: this.path, column });
    const rows = projectPage(d);
    return distinctValues(rows, column, d.counts);
  }

  private renameCanRows(): void {
    let changed = false;
    for (const [page, rows] of this.pages) {
      const next = rows.map(renameCanRow);
      if (next.every((row, i) => row === rows[i])) continue;
      this.pages.set(page, next);
      changed = true;
    }
    if (!changed) return;
    this.version += 1;
    this.publish();
  }

  private reset(): void {
    this.generation += 1;
    this.windowStart = 0;
    this.jump = null;
    this.pages.clear();
    this.inflight.clear();
    this.error = null;
    this.version += 1;
  }

  private fetch(page: number): void {
    const path = this.path;
    if (path === null || this.inflight.has(page) || this.pages.has(page)) return;
    if (page > 0 && page * FILE_PAGE_ROWS >= this.total) return;
    this.inflight.add(page);
    const generation = this.generation;
    void this.readPage({
      path,
      start: page * FILE_PAGE_ROWS,
      count: FILE_PAGE_ROWS,
      filter: this.filter,
    })
      .then((result) => {
        if (generation !== this.generation) return;
        this.inflight.delete(page);
        this.pages.set(page, projectPage(result));
        while (this.pages.size > PAGE_CACHE_CAP) {
          const oldest = this.pages.keys().next().value as number;
          this.pages.delete(oldest);
        }
        this.total = result.total;
        this.filtering = false;
        this.version += 1;
        this.publish();
      })
      .catch((err: unknown) => {
        if (generation !== this.generation) return;
        this.inflight.delete(page);
        this.filtering = false;
        this.error = errMessage(err);
        this.publish();
      });
  }

  private build(): TraceFileSnapshot {
    return {
      path: this.path,
      info: this.info,
      total: this.total,
      version: this.version,
      filtering: this.filtering,
      filterProgress: this.filterProgress,
      error: this.error,
      lastPath: this.lastPath,
      filtered: this.filter !== null,
      windowStart: this.windowStart,
      jump: this.jump,
    };
  }

  private publish(): void {
    this.snapshot = this.build();
    for (const cb of this.listeners) cb();
  }
}

export const traceFileStore = new TraceFileStore();
