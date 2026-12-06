/**
 * Signal series store (GR-009, MG-003): one shared time axis and one value
 * column per plotted signal, filled from the core's decoded frame ring by
 * incremental reads. Panes project over these arrays without copying.
 *
 * Every row is a decoded SOME/IP message carrying at least one plotted
 * signal. A column without a value in that row holds its previous value
 * (zero-order hold — a decoded signal holds its value between frames), or
 * NaN before its first sample, which the chart draws as a gap. A parallel
 * mask per column marks the rows where the signal was actually captured, so
 * sample markers fall on real samples and not on held values (GR-014).
 */
import { fetchSignalSamples, isDesktop, type SignalBatch, type SignalKey } from "./desktop";

export interface PlotSignal extends SignalKey {
  /** Stable identity: service:event:signal. */
  readonly id: string;
  readonly name: string;
  readonly unit: string;
  readonly eventName: string;
  readonly serviceName: string;
}

export function signalId(service: number, event: number, signal: string): string {
  return `${service}:${event}:${signal}`;
}

const POLL_MS = 100;
const START_ROWS = 4096;
/** Retention bound (§1: the raw buffer stays bounded by an explicit policy). */
export const MAX_ROWS = 2_000_000;
/** Rows dropped at once when full, so trimming is amortized. */
const TRIM_ROWS = MAX_ROWS / 8;
const LIVE_PUBLISH_MS = 100;

export type FetchSamples = (query: Parameters<typeof fetchSignalSamples>[0]) => Promise<SignalBatch>;

export class SignalSeriesStore {
  private t = new Float64Array(START_ROWS);
  private cols = new Map<string, Float64Array>();
  /** 1 where the row carries a captured value of the column, 0 where held. */
  private masks = new Map<string, Uint8Array>();
  private len = 0;
  private signals: PlotSignal[] = [];
  private cursor: number | null = null;
  private generation: number | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private inFlight = false;
  private active = false;
  private epoch = 0;
  private unknown = new Set<string>();
  private file: string | null = null;
  private loading = false;
  /** Bumped on every change of the arrays; the render loop dedups on it. */
  version = 0;
  /** Bumped when the set of columns or their identity changes. */
  structure = 0;
  private listeners = new Set<() => void>();
  private lastPublish = 0;
  private publishTimer: ReturnType<typeof setTimeout> | null = null;

  constructor(private readonly fetch: FetchSamples = fetchSignalSamples) {}

  /** Time axis view, index-aligned with every column. */
  get x(): Float64Array {
    return this.t.subarray(0, this.len);
  }

  get length(): number {
    return this.len;
  }

  column(id: string): Float64Array | null {
    const c = this.cols.get(id);
    return c ? c.subarray(0, this.len) : null;
  }

  /** Captured-sample mask of a column, index-aligned with `x` (GR-014). */
  sampled(id: string): Uint8Array | null {
    const m = this.masks.get(id);
    return m ? m.subarray(0, this.len) : null;
  }

  lastValue(id: string): number | null {
    const c = this.cols.get(id);
    if (!c || this.len === 0) return null;
    const v = c[this.len - 1] as number;
    return Number.isFinite(v) ? v : null;
  }

  /** GR-017: the recording the plot reads whole, or null for the capture. */
  get sourceFile(): string | null {
    return this.file;
  }

  /** True while a recording is still being read (pages pending). */
  get reading(): boolean {
    return this.loading;
  }

  isUnknown(id: string): boolean {
    return this.unknown.has(id);
  }

  /** Signals whose union every pane draws from. Resets history on change. */
  setSignals(signals: readonly PlotSignal[]): void {
    const ids = signals.map((s) => s.id).join("|");
    if (ids === this.signals.map((s) => s.id).join("|")) return;
    this.signals = signals.slice();
    this.resetHistory();
    this.schedule(0);
  }

  /** Visible-view gate: no polling while hidden (keep-alive, VU-027). */
  setActive(active: boolean): void {
    if (this.active === active) return;
    this.active = active;
    if (active) this.schedule(0);
    else this.cancel();
  }

  /** Drops plotted history; reads continue from the current ring position. */
  clear(): void {
    this.len = 0;
    for (const id of this.cols.keys()) this.cols.set(id, new Float64Array(this.t.length));
    for (const id of this.masks.keys()) this.masks.set(id, new Uint8Array(this.t.length));
    this.version += 1;
    this.structure += 1;
    this.notify(true);
  }

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  /** Throttled (10 Hz) version for legend live values. */
  getPublishVersion = (): number => this.lastPublish;

  /** Test seam and the poller's sink. */
  apply(batch: SignalBatch, keys: readonly string[]): void {
    if (batch.reset) {
      this.len = 0;
      this.structure += 1;
    }
    this.cursor = batch.next;
    this.generation = batch.generation;
    const file = batch.file ?? null;
    const loading = file !== null && batch.more;
    if (file !== this.file || loading !== this.loading) {
      this.file = file;
      this.loading = loading;
      this.version += 1;
      this.notify(true);
    }
    this.unknown = new Set(batch.unknown.map((i) => keys[i]).filter((k): k is string => k !== undefined));
    // A single batch larger than the retention bound keeps only its tail.
    const from = Math.max(0, batch.t.length - MAX_ROWS);
    const n = batch.t.length - from;
    if (n === 0) {
      if (batch.reset) {
        this.version += 1;
        this.notify(true);
      }
      return;
    }
    this.trimFor(n);
    this.ensureCapacity(this.len + n);
    const t = this.t;
    let at = this.len;
    for (let r = 0; r < n; r++) t[at + r] = batch.t[from + r] as number;
    keys.forEach((id, k) => {
      const col = this.cols.get(id);
      const mask = this.masks.get(id);
      const src = batch.values[k];
      if (!col || !mask || !src) return;
      let held = at > 0 ? (col[at - 1] as number) : NaN;
      for (let r = 0; r < n; r++) {
        const v = src[from + r];
        const captured = v !== null && v !== undefined;
        if (captured) held = v;
        col[at + r] = held;
        mask[at + r] = captured ? 1 : 0;
      }
    });
    at += n;
    this.len = at;
    this.version += 1;
    this.notify(false);
  }

  private resetHistory(): void {
    this.epoch += 1;
    this.len = 0;
    this.cursor = null;
    this.generation = null;
    this.unknown = new Set();
    const cols = new Map<string, Float64Array>();
    const masks = new Map<string, Uint8Array>();
    for (const s of this.signals) {
      cols.set(s.id, new Float64Array(this.t.length));
      masks.set(s.id, new Uint8Array(this.t.length));
    }
    this.cols = cols;
    this.masks = masks;
    this.version += 1;
    this.structure += 1;
    this.notify(true);
  }

  /** Drops the oldest rows in one block so `incoming` more rows fit. */
  private trimFor(incoming: number): void {
    if (this.len + incoming <= MAX_ROWS) return;
    const drop = Math.min(this.len, Math.max(TRIM_ROWS, this.len + incoming - MAX_ROWS));
    const keep = this.len - drop;
    this.t.copyWithin(0, drop, this.len);
    for (const c of this.cols.values()) c.copyWithin(0, drop, this.len);
    for (const m of this.masks.values()) m.copyWithin(0, drop, this.len);
    this.len = keep;
    this.structure += 1;
  }

  private ensureCapacity(rows: number): void {
    if (rows <= this.t.length) return;
    let cap = this.t.length;
    while (cap < rows) cap *= 2;
    cap = Math.min(cap, MAX_ROWS);
    const grow = (a: Float64Array) => {
      const b = new Float64Array(cap);
      b.set(a.subarray(0, this.len));
      return b;
    };
    this.t = grow(this.t);
    for (const [id, c] of this.cols) this.cols.set(id, grow(c));
    for (const [id, m] of this.masks) {
      const b = new Uint8Array(cap);
      b.set(m.subarray(0, this.len));
      this.masks.set(id, b);
    }
    this.structure += 1;
  }

  private notify(force: boolean): void {
    const now = Date.now();
    if (force || now - this.lastPublish >= LIVE_PUBLISH_MS) {
      this.lastPublish = now;
      for (const cb of this.listeners) cb();
      return;
    }
    if (this.publishTimer !== null) return;
    this.publishTimer = setTimeout(() => {
      this.publishTimer = null;
      this.lastPublish = Date.now();
      for (const cb of this.listeners) cb();
    }, LIVE_PUBLISH_MS);
  }

  private cancel(): void {
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
  }

  private schedule(ms: number): void {
    this.cancel();
    if (!this.active || this.signals.length === 0 || !isDesktop()) return;
    this.timer = setTimeout(() => void this.poll(), ms);
  }

  private async poll(): Promise<void> {
    this.timer = null;
    if (this.inFlight) return;
    this.inFlight = true;
    const epoch = this.epoch;
    const keys = this.signals.map((s) => s.id);
    let more = false;
    try {
      const batch = await this.fetch({
        keys: this.signals.map(({ service, event, signal }) => ({ service, event, signal })),
        after: this.cursor,
        generation: this.generation,
      });
      // The signal set changed while the read was in flight: discard it.
      if (epoch === this.epoch) {
        this.apply(batch, keys);
        more = batch.more;
      }
    } catch {
      // Core not ready or capture between sessions: try again next tick.
    } finally {
      this.inFlight = false;
    }
    this.schedule(more ? 0 : POLL_MS);
  }
}

/** Application-wide store shared by every pane (one buffer per signal). */
export const signalSeries = new SignalSeriesStore();
