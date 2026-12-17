/**
 * Measurement cursors (GR-015, GR-016): two time cursors on the shared time
 * axis and the readout between them. Pressing on the plot sets cursor 1,
 * dragging to the release point sets cursor 2, Escape clears both. Cursors
 * are kept as times, not row indices, so they stay on the same instant when
 * the series store trims its oldest rows; every readout snaps them to the
 * nearest row again, exactly like the hover cursor (ZM-003).
 */
import { nearestIndex } from "./viewport";

export interface MeasureState {
  /** First cursor, set where the press landed. */
  readonly t1: number | null;
  /** Second cursor, set where the drag was released; null after a click. */
  readonly t2: number | null;
}

const EMPTY: MeasureState = { t1: null, t2: null };

/** Pointer travel in CSS px before a press becomes a two-cursor drag. */
export const MEASURE_DRAG_PX = 3;

export class MeasureStore {
  private state: MeasureState = EMPTY;
  private listeners = new Set<() => void>();

  getSnapshot = (): MeasureState => this.state;

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  set(t1: number | null, t2: number | null): void {
    if (t1 === this.state.t1 && t2 === this.state.t2) return;
    this.state = t1 === null ? EMPTY : { t1, t2 };
    for (const cb of this.listeners) cb();
  }

  clear(): void {
    this.set(null, null);
  }
}

export const measureStore = new MeasureStore();

export interface MeasureValue {
  readonly v1: number | null;
  readonly v2: number | null;
  /** v2 − v1 when both are finite. */
  readonly dv: number | null;
}

export interface MeasureReadout {
  /** Snapped row times (the time of the frame each cursor sits on). */
  readonly t1: number;
  readonly t2: number | null;
  readonly i1: number;
  readonly i2: number | null;
  /** t2 − t1, null with a single cursor. */
  readonly dt: number | null;
  /** One entry per column, in the order given. */
  readonly values: readonly MeasureValue[];
}

function at(col: ArrayLike<number> | null, i: number | null): number | null {
  if (col === null || i === null || i < 0) return null;
  const v = col[i] as number;
  return Number.isFinite(v) ? v : null;
}

/**
 * Snaps both cursors to their nearest rows of the shared time axis and reads
 * every column there. A column holds a signal's last captured value at each
 * row (zero-order hold), so the value at a cursor is the value of that
 * signal's latest frame at or before the cursor — what the Trace shows.
 */
export function measureReadout(
  x: ArrayLike<number>,
  length: number,
  columns: readonly (ArrayLike<number> | null)[],
  state: MeasureState,
): MeasureReadout | null {
  if (state.t1 === null || length <= 0) return null;
  const i1 = nearestIndex(x, length, state.t1);
  if (i1 < 0) return null;
  const i2 = state.t2 === null ? null : nearestIndex(x, length, state.t2);
  const t1 = x[i1] as number;
  const t2 = i2 === null || i2 < 0 ? null : (x[i2] as number);
  const values = columns.map((col) => {
    const v1 = at(col, i1);
    const v2 = at(col, i2);
    return { v1, v2, dv: v1 !== null && v2 !== null ? v2 - v1 : null };
  });
  return { t1, t2, i1, i2: t2 === null ? null : i2, dt: t2 === null ? null : t2 - t1, values };
}

/**
 * Seconds in the axis' own unit: at least microsecond digits, and down to
 * nanoseconds when the time has them (ZM-004): `12.345678 s`,
 * `12.345678125 s`.
 */
export function formatTime(t: number): string {
  return `${fixedSeconds(t)} s`;
}

/** `t` with 9 decimals, trailing zeros trimmed down to 6 (ZM-004). */
export function fixedSeconds(t: number): string {
  const s = t.toFixed(9).replace(/0{1,3}$/, "");
  return s === "-0.000000" ? "0.000000" : s;
}

/** A time difference in the unit that keeps it readable: µs, ms or s. */
export function formatDelta(dt: number): string {
  const sign = dt < 0 ? "−" : dt > 0 ? "+" : "";
  const a = Math.abs(dt);
  if (a === 0) return "0 s";
  if (a < 1e-6) return `${sign}${(a * 1e9).toFixed(0)} ns`;
  if (a < 1e-3) return `${sign}${(a * 1e6).toFixed(3)} µs`;
  if (a < 1) return `${sign}${(a * 1e3).toFixed(3)} ms`;
  return `${sign}${a.toFixed(6)} s`;
}

/** A signal value: integers as they are, others to 7 significant digits. */
export function formatValue(v: number | null, signed = false): string {
  if (v === null) return "—";
  const sign = signed && v > 0 ? "+" : "";
  if (Number.isInteger(v)) return `${sign}${v}`;
  const p = Number(v.toPrecision(7));
  return `${sign}${String(p)}`;
}
