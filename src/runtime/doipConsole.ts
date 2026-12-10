/**
 * Protocols › DoIP › Console (SRS_diagnostics §16, DG-051..054): every UDS
 * request seen in the capture, from any tester, with its answers. The
 * engine builds the rows (`doip_trace_history`); this store follows them by
 * revision so a request that gets its answer later is updated in place, and
 * the page filters locally.
 */

import { doipCall, isDesktop } from "./desktop";
import type { ExternalStore } from "./useStoreSelector";
import type { StateTone } from "./doipDisplay";

export const CONSOLE_POLL_MS = 1000;
/** Rows asked for per poll; the engine keeps at most 20,000. */
const PAGE = 5000;
/** Rows the table draws at once (newest kept). */
export const CONSOLE_SHOWN_MAX = 1000;

export type ConsoleOutcome =
  | "positive"
  | "negative"
  | "pending"
  | "noResponse"
  | "superseded"
  | "nack"
  | "suppressed";

/** DG-055, DG-057: one UDS message decoded by the engine. */
export interface UdsDecoded {
  readonly summary: string;
  readonly detail: string;
  readonly fields: readonly { name: string; value: string; offset: number; len: number }[];
}

export interface ConsoleMessage {
  readonly kind: string;
  readonly tNs: number;
  readonly frameIdx: number;
  readonly source?: number;
  readonly hex: string;
  readonly len: number;
  readonly decoded?: UdsDecoded;
}

/** DG-056: a RequestDownload / RequestUpload with its blocks folded in. */
export interface ConsoleTransfer {
  readonly direction: "download" | "upload";
  readonly state: "requested" | "active" | "complete" | "aborted" | "incomplete";
  readonly dataFormat: number | null;
  readonly addressBytes: number | null;
  readonly sizeBytes: number | null;
  readonly memoryAddress: number | null;
  readonly memorySize: number | null;
  readonly maxBlockLength: number | null;
  readonly blocks: number;
  readonly bytes: number;
  readonly firstCounter: number | null;
  readonly lastCounter: number | null;
  readonly wraps: number;
  readonly repeats: number;
  readonly skips: number;
  readonly counterIssues?: readonly { block: number; kind: "repeat" | "skip"; expected: number; seen: number }[];
  readonly sizeMatches: boolean | null;
  readonly durationMs: number | null;
  readonly bytesPerSecond: number | null;
  readonly abortSid?: number;
  readonly messagesNotListed: number;
}

export interface ConsoleRow {
  readonly seq: number;
  readonly kind: "request" | "event";
  readonly tNs: number;
  readonly epochNs?: number;
  readonly conn: string;
  readonly transport: "tcp" | "udp";
  readonly tester?: number;
  readonly target?: number;
  readonly functional: boolean;
  readonly sid?: number;
  readonly service?: string;
  readonly ecuName?: string;
  readonly requestHex: string;
  readonly requestLen: number;
  readonly outcome?: ConsoleOutcome;
  readonly nrc?: number;
  readonly nrcName?: string;
  readonly pendings: number;
  readonly latencyMs?: number;
  readonly responders?: readonly number[];
  readonly event?: string;
  readonly open: boolean;
  readonly messages: readonly ConsoleMessage[];
  readonly rev: number;
  /** DG-055/057: the answer's decoded content in one line. */
  readonly detail?: string;
  readonly transfer?: ConsoleTransfer;
}

export interface ConsoleCounters {
  readonly frames: number;
  readonly doipFrames: number;
  readonly messages: number;
  readonly gaps: number;
  readonly resyncs: number;
  readonly retransmittedBytes: number;
  readonly evictedConns: number;
  readonly droppedRows: number;
  readonly unmatched: number;
  readonly missedFrames?: number;
}

export interface ConsoleProgress {
  readonly frames: number;
  readonly bytes: number;
  readonly totalBytes: number;
  readonly done: boolean;
  readonly error: string | null;
}

export interface HistoryAnswer {
  readonly rows: readonly ConsoleRow[];
  readonly more: boolean;
  readonly rev: number;
  readonly total: number;
  readonly generation: number;
  readonly counters: ConsoleCounters;
  readonly source: { kind: "ring"; running: boolean } | { kind: "file"; path: string };
  readonly progress?: ConsoleProgress;
}

export interface ConsoleState {
  /** Ascending by seq. */
  readonly rows: readonly ConsoleRow[];
  readonly source: HistoryAnswer["source"] | null;
  readonly counters: ConsoleCounters | null;
  readonly progress: ConsoleProgress | null;
  readonly error: string | null;
}

const INITIAL: ConsoleState = { rows: [], source: null, counters: null, progress: null, error: null };

/** Applies one answer: a new generation starts over; changed rows replace theirs. */
export function mergeRows(prev: readonly ConsoleRow[], changed: readonly ConsoleRow[]): ConsoleRow[] {
  if (changed.length === 0) return prev as ConsoleRow[];
  const bySeq = new Map<number, ConsoleRow>();
  for (const r of prev) bySeq.set(r.seq, r);
  for (const r of changed) bySeq.set(r.seq, r);
  return Array.from(bySeq.values()).sort((a, b) => a.seq - b.seq);
}

export class DoipConsoleStore implements ExternalStore<ConsoleState> {
  private state: ConsoleState = INITIAL;
  private listeners = new Set<() => void>();
  private rev = 0;
  private generation: number | null = null;
  private polling = false;

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): ConsoleState => this.state;

  private set(patch: Partial<ConsoleState>): void {
    this.state = { ...this.state, ...patch };
    for (const cb of this.listeners) cb();
  }

  /** Applies an answer (exported for tests). */
  apply(a: HistoryAnswer): void {
    let rows = this.state.rows;
    if (a.generation !== this.generation) {
      this.generation = a.generation;
      rows = [];
    }
    this.rev = a.rev;
    this.set({
      rows: mergeRows(rows, a.rows),
      source: a.source,
      counters: a.counters,
      progress: a.progress ?? null,
      error: null,
    });
  }

  /** New and changed rows since the last poll (several pages if needed). */
  async refresh(): Promise<void> {
    if (!isDesktop() || this.polling) return;
    this.polling = true;
    try {
      for (let i = 0; i < 8; i += 1) {
        const a = await doipCall<HistoryAnswer>("doip_trace_history", {
          changedSince: this.generation === null ? 0 : this.rev,
          events: true,
          limit: PAGE,
        });
        if (this.generation !== null && a.generation !== this.generation) {
          // Another session or file: read it from the start.
          this.generation = a.generation;
          this.rev = 0;
          this.set({ rows: [] });
          continue;
        }
        // A capped page: carry on from the last row's revision.
        const last = a.more ? Math.max(this.rev, ...a.rows.map((r) => r.rev)) : a.rev;
        this.apply({ ...a, rev: last });
        if (!a.more) break;
      }
    } catch (e) {
      this.set({ error: e instanceof Error ? e.message : String(e) });
    } finally {
      this.polling = false;
    }
  }
}

export const doipConsoleStore = new DoipConsoleStore();

// ---------------------------------------------------------------- display

export const addr = (a: number | undefined): string =>
  a === undefined ? "" : `0x${a.toString(16).toUpperCase().padStart(4, "0")}`;

const OUTCOME_TEXT: Record<ConsoleOutcome, string> = {
  positive: "positive",
  negative: "negative",
  pending: "waiting",
  noResponse: "no response",
  superseded: "superseded",
  nack: "NACK",
  suppressed: "suppressed",
};

export function outcomeTone(o: ConsoleOutcome | undefined): StateTone {
  switch (o) {
    case "positive":
    case "suppressed":
      return "success";
    case "pending":
    case "superseded":
      return "warning";
    case "negative":
    case "nack":
    case "noResponse":
      return "error";
    case undefined:
      return "idle";
  }
}

export interface ConsoleRowView {
  readonly seq: number;
  readonly time: string;
  readonly tester: string;
  readonly ecu: string;
  /** Functional request: the ECUs that answered. */
  readonly responders: string;
  readonly service: string;
  readonly request: string;
  readonly outcome: string;
  readonly tone: StateTone;
  readonly latency: string;
  readonly pendings: string;
  /** Decoded DIDs, DTCs, fields (DG-055, DG-057); for a transfer its facts. */
  readonly detail: string;
}

const hex2 = (n: number): string => n.toString(16).toUpperCase().padStart(2, "0");

/** `16,384 B`, `1.2 MB` (decimal units, as throughput). */
function bytesText(n: number): string {
  if (n < 10_000) return `${n.toLocaleString("en-US")} B`;
  if (n < 10_000_000) return `${(n / 1000).toFixed(1)} kB`;
  return `${(n / 1_000_000).toFixed(1)} MB`;
}

/**
 * DG-056: a transfer in one line: direction and state, blocks, bytes moved
 * against announced, throughput, counter problems.
 */
export function transferText(t: ConsoleTransfer): string {
  const parts = [`${t.direction} ${t.state}`];
  parts.push(`${t.blocks.toLocaleString("en-US")} block${t.blocks === 1 ? "" : "s"}`);
  parts.push(t.memorySize === null ? bytesText(t.bytes) : `${bytesText(t.bytes)} of ${bytesText(t.memorySize)}`);
  if (t.bytesPerSecond !== null && t.bytesPerSecond > 0) parts.push(`${bytesText(Math.round(t.bytesPerSecond))}/s`);
  if (t.wraps > 0) parts.push(`counter wrapped ${t.wraps}×`);
  const problems: string[] = [];
  if (t.skips > 0) problems.push(`${t.skips} skipped`);
  if (t.repeats > 0) problems.push(`${t.repeats} repeated`);
  if (problems.length > 0) parts.push(`counter: ${problems.join(", ")}`);
  if (t.sizeMatches === false) parts.push("size differs from announced");
  return parts.join(" · ");
}

/** DG-056: the counter problems, one line each. */
export function counterIssueText(i: { block: number; kind: string; expected: number; seen: number }): string {
  return `block ${i.block}: ${i.kind === "repeat" ? "repeated" : "skipped"} counter 0x${hex2(i.seen)} (expected 0x${hex2(i.expected)})`;
}

/** Capture time in seconds, as the Trace's Time column. */
export const captureTime = (tNs: number): string => (tNs / 1e9).toFixed(6);

export function consoleRowView(r: ConsoleRow): ConsoleRowView {
  const ecu = addr(r.target);
  const responders = r.functional ? `→ ${(r.responders ?? []).map(addr).join(", ") || "none"}` : "";
  let outcome = r.outcome ? OUTCOME_TEXT[r.outcome] : "";
  if (r.outcome === "negative" && r.nrc !== undefined) {
    outcome = `NRC 0x${r.nrc.toString(16).toUpperCase().padStart(2, "0")} ${r.nrcName ?? ""}`.trim();
  } else if (r.outcome === "nack" && r.nrc !== undefined) {
    outcome = `NACK 0x${r.nrc.toString(16).toUpperCase().padStart(2, "0")} ${r.nrcName ?? ""}`.trim();
  } else if (r.functional && r.outcome && (r.responders?.length ?? 0) > 0) {
    outcome = `${outcome} (${r.responders!.length} ECUs)`;
  }
  const more = r.requestLen > 32 ? ` … (${r.requestLen} bytes)` : "";
  return {
    seq: r.seq,
    time: captureTime(r.tNs),
    tester: addr(r.tester),
    ecu,
    responders,
    service: r.kind === "event" ? (r.event ?? "") : (r.service ?? ""),
    request: r.kind === "event" ? "" : r.requestHex.split(" ").slice(0, 32).join(" ") + more,
    outcome: r.kind === "event" ? "" : outcome,
    tone: r.kind === "event" ? "idle" : outcomeTone(r.outcome),
    latency: r.latencyMs === undefined ? "" : `${r.latencyMs.toFixed(3)} ms`,
    pendings: r.pendings > 0 ? String(r.pendings) : "",
    detail: r.transfer ? transferText(r.transfer) : (r.detail ?? ""),
  };
}

export type OutcomeFilter = "all" | "positive" | "negative" | "noResponse" | "open" | "problems";

export interface ConsoleFilter {
  readonly ecu: string;
  readonly outcome: OutcomeFilter;
  readonly text: string;
  readonly events: boolean;
}

export const EMPTY_CONSOLE_FILTER: ConsoleFilter = { ecu: "", outcome: "all", text: "", events: false };

/** ECU addresses seen (targets and responders), for the ECU filter. */
export function ecusSeen(rows: readonly ConsoleRow[]): string[] {
  const set = new Set<number>();
  for (const r of rows) {
    if (r.kind !== "request") continue;
    if (r.target !== undefined) set.add(r.target);
    for (const x of r.responders ?? []) set.add(x);
  }
  return Array.from(set)
    .sort((a, b) => a - b)
    .map(addr);
}

export function matchesFilter(r: ConsoleRow, f: ConsoleFilter): boolean {
  if (r.kind === "event" && !f.events) return false;
  if (f.ecu) {
    const want = f.ecu.toLowerCase();
    const hit =
      addr(r.target).toLowerCase() === want || (r.responders ?? []).some((x) => addr(x).toLowerCase() === want);
    if (!hit) return false;
  }
  if (r.kind === "request" && f.outcome !== "all") {
    const o = r.outcome;
    const ok =
      f.outcome === "open"
        ? r.open
        : f.outcome === "problems"
          ? o === "negative" || o === "nack" || o === "noResponse"
          : o === f.outcome;
    if (!ok) return false;
  } else if (r.kind === "event" && f.outcome !== "all") {
    return false;
  }
  const words = f.text.toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length > 0) {
    const hay = [
      r.requestHex,
      r.service ?? "",
      r.detail ?? "",
      r.event ?? "",
      r.nrcName ?? "",
      r.conn,
      addr(r.target),
      addr(r.tester),
    ]
      .join(" ")
      .toLowerCase();
    if (!words.every((w) => hay.includes(w))) return false;
  }
  return true;
}

/** Text for the console's source line. */
export function sourceText(s: ConsoleState): string {
  if (!s.source) return "";
  if (s.source.kind === "ring") {
    return s.source.running ? "from the running capture" : "from the last capture";
  }
  const name = s.source.path.split(/[\\/]/).pop() ?? s.source.path;
  const p = s.progress;
  if (p && !p.done && p.totalBytes > 0) {
    return `from ${name}, reading ${Math.floor((100 * p.bytes) / p.totalBytes)}%`;
  }
  if (p?.error) return `from ${name}: ${p.error}`;
  return `from ${name} (${(p?.frames ?? 0).toLocaleString("en-US")} frames, read whole)`;
}

/** What the capture lost or could not follow, said once under the table. */
export function countersNote(c: ConsoleCounters | null): string {
  if (!c) return "";
  const parts: string[] = [];
  if (c.gaps > 0) parts.push(`${c.gaps} TCP gap${c.gaps === 1 ? "" : "s"} skipped`);
  if (c.unmatched > 0) parts.push(`${c.unmatched} answer${c.unmatched === 1 ? "" : "s"} without a request`);
  if (c.droppedRows > 0) parts.push(`${c.droppedRows.toLocaleString("en-US")} oldest rows dropped`);
  if ((c.missedFrames ?? 0) > 0) parts.push(`${c.missedFrames!.toLocaleString("en-US")} frames left the ring unread`);
  return parts.join(" · ");
}

/** Milliseconds from the request to a message of its row. */
export function fromRequestMs(row: ConsoleRow, m: ConsoleMessage): string {
  if (m.kind === "request") return "";
  return `+${((m.tNs - row.tNs) / 1e6).toFixed(3)} ms`;
}
