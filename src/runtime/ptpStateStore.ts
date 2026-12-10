/**
 * NV-003: the PTP page's copy of the core's passive gPTP model (sync tree,
 * per-clock offset to the grandmaster and rate ratio), its tree rows and the
 * aligned blocks its two charts draw.
 */
import { ptpState, type PtpClockRow, type PtpClockState, type PtpSnapshot } from "./desktop";

export interface PtpStateStoreSnapshot {
  readonly data: PtpSnapshot | null;
  readonly error: string | null;
}

/** Poll period while a session runs and the PTP page is visible. */
export const PTP_POLL_MS = 1000;

export class PtpStateStore {
  private snapshot: PtpStateStoreSnapshot = { data: null, error: null };
  private listeners = new Set<() => void>();
  private inFlight: Promise<void> | null = null;

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): PtpStateStoreSnapshot => this.snapshot;

  /** Single-flight fetch: overlapping calls share the request in progress. */
  refresh(): Promise<void> {
    if (this.inFlight) return this.inFlight;
    this.inFlight = ptpState()
      .then((data) => this.set({ data, error: null }))
      .catch((err: unknown) => {
        const message = err instanceof Error ? err.message : String(err);
        if (this.snapshot.error !== message) this.set({ data: this.snapshot.data, error: message });
      })
      .finally(() => {
        this.inFlight = null;
      });
    return this.inFlight;
  }

  applyForTest(data: PtpSnapshot | null): void {
    this.set({ data, error: null });
  }

  private set(next: PtpStateStoreSnapshot): void {
    this.snapshot = next;
    for (const cb of this.listeners) cb();
  }
}

export const ptpStateStore = new PtpStateStore();

/** How a clock state reads: in sync, settling, a fault, or not measured. */
export type PtpTone = "ok" | "pending" | "fault" | "neutral";

export function ptpTone(state: PtpClockState): PtpTone {
  switch (state) {
    case "synced":
      return "ok";
    case "converging":
      return "pending";
    case "silent":
      return "fault";
    case "grandmaster":
    case "bridge":
    case "measuring":
      return "neutral";
  }
}

/** Signed offset with a unit that fits: ns below 10 µs, µs below 10 ms. */
export function formatOffsetNs(ns: number | null): string {
  if (ns === null || !Number.isFinite(ns)) return "—";
  const sign = ns > 0 ? "+" : ns < 0 ? "−" : "";
  const a = Math.abs(ns);
  if (a < 10_000) return `${sign}${a.toFixed(0)} ns`;
  if (a < 10_000_000) return `${sign}${(a / 1000).toFixed(1)} µs`;
  return `${sign}${(a / 1e6).toFixed(2)} ms`;
}

export function formatPpm(ppm: number | null): string {
  if (ppm === null || !Number.isFinite(ppm)) return "—";
  const sign = ppm > 0 ? "+" : ppm < 0 ? "−" : "";
  return `${sign}${Math.abs(ppm).toFixed(3)} ppm`;
}

export function clockLabel(clock: Pick<PtpClockRow, "name" | "mac">): string {
  return clock.name ?? clock.mac;
}

export interface PtpTreeRow {
  readonly key: string;
  readonly testId: string;
  readonly depth: number;
  readonly clock: PtpClockRow;
  /** How this clock hangs off its parent: "port 3" of the bridge above. */
  readonly via: string | null;
}

/**
 * The sync tree: the grandmaster at the root, the bridges that measured it
 * below, every other clock under the bridge port that measured it; clocks
 * nothing places come last at the top level, so nothing is hidden.
 */
export function ptpTreeRows(snapshot: PtpSnapshot): PtpTreeRow[] {
  const byId = new Map(snapshot.clocks.map((c) => [c.identity, c]));
  const placed = new Set<string>();
  const rows: PtpTreeRow[] = [];
  const add = (clock: PtpClockRow, depth: number, via: string | null) => {
    if (placed.has(clock.identity)) return;
    placed.add(clock.identity);
    rows.push({ key: clock.identity, testId: `ptp-clock-${clockLabel(clock)}`, depth, clock, via });
  };
  const children = (bridge: string) =>
    snapshot.clocks
      .filter((c) => c.upstream?.identity === bridge && c.role !== "grandmaster")
      .sort((a, b) => (a.upstream?.port ?? 0) - (b.upstream?.port ?? 0));
  const addBridge = (bridge: PtpClockRow, depth: number, via: string | null) => {
    add(bridge, depth, via);
    for (const child of children(bridge.identity)) {
      if (child.role === "bridge") addBridge(child, depth + 1, `port ${child.upstream?.port ?? "?"}`);
      else add(child, depth + 1, `port ${child.upstream?.port ?? "?"}`);
    }
  };
  const gm = snapshot.clocks.find((c) => c.role === "grandmaster");
  if (gm) {
    add(gm, 0, null);
    const up = gm.upstream ? byId.get(gm.upstream.identity) : undefined;
    if (up) addBridge(up, 1, `GM on port ${gm.upstream?.port ?? "?"}`);
  }
  for (const bridge of snapshot.clocks.filter((c) => c.role === "bridge")) addBridge(bridge, 0, null);
  for (const clock of snapshot.clocks) add(clock, 0, null);
  return rows;
}

/** The clocks that have a measured history (charted), in tree order. */
export function chartedClocks(snapshot: PtpSnapshot): PtpClockRow[] {
  return ptpTreeRows(snapshot)
    .map((r) => r.clock)
    .filter((c) => c.series.tS.length > 0);
}

export type PtpMetric = "offset" | "rate";

export interface PtpChartBlock {
  /** Union of every charted clock's sample times, ascending, seconds. */
  readonly x: Float64Array;
  /** Per clock: values at its samples, linearly interpolated between them, NaN outside. */
  readonly ys: Float64Array[];
  /** Per clock: 1 at its own samples (marker), 0 on interpolated rows. */
  readonly marks: Uint8Array[];
  readonly length: number;
  readonly ids: string[];
  readonly xRange: { readonly min: number; readonly max: number } | null;
}

/**
 * One aligned block for the chart engine: offsets in µs or rates in ppm per
 * clock over the last `windowS` seconds of the snapshot. Each clock is
 * measured at its own instants, so the other clocks' rows are filled by
 * interpolation (no markers there) and the lines stay continuous.
 */
export function ptpChartBlock(
  clocks: readonly PtpClockRow[],
  metric: PtpMetric,
  nowS: number,
  windowS: number,
): PtpChartBlock {
  const min = Math.max(0, nowS - windowS);
  const times = new Set<number>();
  for (const c of clocks) for (const t of c.series.tS) if (t >= min - 2) times.add(t);
  const x = Float64Array.from([...times].sort((a, b) => a - b));
  const ys: Float64Array[] = [];
  const marks: Uint8Array[] = [];
  for (const c of clocks) {
    const y = new Float64Array(x.length).fill(Number.NaN);
    const m = new Uint8Array(x.length);
    const pts: [number, number][] = [];
    c.series.tS.forEach((t, i) => {
      const v = metric === "offset" ? (c.series.offsetNs[i] ?? Number.NaN) / 1000 : (c.series.ratePpm[i] ?? Number.NaN);
      if (Number.isFinite(v)) pts.push([t, v]);
    });
    let j = 0;
    for (let i = 0; i < x.length; i += 1) {
      const t = x[i] as number;
      while (j + 1 < pts.length && (pts[j + 1] as [number, number])[0] <= t) j += 1;
      const a = pts[j];
      if (!a || t < a[0]) continue;
      if (t === a[0]) {
        y[i] = a[1];
        m[i] = 1;
        continue;
      }
      const b = pts[j + 1];
      if (!b) continue;
      y[i] = a[1] + ((b[1] - a[1]) * (t - a[0])) / (b[0] - a[0]);
    }
    ys.push(y);
    marks.push(m);
  }
  const last = x.length > 0 ? (x[x.length - 1] as number) : null;
  return {
    x,
    ys,
    marks,
    length: x.length,
    ids: clocks.map((c) => c.identity),
    xRange: last === null ? null : { min: Math.max(0, Math.max(last, nowS) - windowS), max: Math.max(last, nowS) },
  };
}

/** The strip line above the tree. */
export function ptpCaption(snapshot: PtpSnapshot): string {
  const ends = snapshot.clocks.filter((c) => c.role === "endStation");
  const synced = ends.filter((c) => c.state === "synced").length;
  const parts = [
    snapshot.grandmaster ? `grandmaster ${snapshot.grandmaster.name ?? snapshot.grandmaster.identity}` : "no grandmaster seen",
    `${synced} of ${ends.length} end stations within ±5 µs`,
  ];
  const interval = snapshot.grandmaster?.syncIntervalMs;
  if (interval !== null && interval !== undefined) parts.push(`Sync every ${interval.toFixed(1)} ms`);
  parts.push(`domain ${snapshot.domain ?? "—"}`);
  parts.push(`at ${snapshot.nowS.toFixed(3)} s`);
  return parts.join(" · ");
}
