/**
 * Plot state outside React: pane assignments, colors, visibility, the shared
 * time base (MG-001) and the shared cursor (MG-002). Render loops read these
 * objects directly — refs, not component state (LM-004) — and React
 * components subscribe only to the slices they render.
 */
import type { Interpolation } from "./engine/types";
import tokens from "../theme/tokens.json";
import type { Range } from "./layout";
import type { PlotSignal } from "../runtime/signalSeries";

/** The sixteen-hue series palette from the token module (VU §2.5). */
export const SERIES_PALETTE: readonly string[] = tokens.series;

export type ZoomMode = "x" | "y" | "xy";

export interface PaneState {
  readonly id: string;
  readonly signals: readonly PlotSignal[];
}

/** Default live window (§8: 300 s, user minimum 5 s). */
export const DEFAULT_LIVE_WINDOW_S = 300;
export const MIN_LIVE_WINDOW_S = 5;

/** Service.Event.Signal of every signal on the plot. */
export function plottedPaths(panes: readonly PaneState[]): ReadonlySet<string> {
  return new Set(panes.flatMap((p) => p.signals.map((s) => `${s.serviceName}.${s.eventName}.${s.signal}`)));
}

class Emitter {
  private listeners = new Set<() => void>();
  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };
  protected emit(): void {
    for (const cb of this.listeners) cb();
  }
}

export interface PlotSnapshot {
  readonly panes: readonly PaneState[];
  readonly colors: ReadonlyMap<string, string>;
  readonly hidden: ReadonlySet<string>;
  /** Signals whose spectrum the FFT view draws (the legend's toggle, FF-001). */
  readonly spectrum: ReadonlySet<string>;
  readonly live: boolean;
  readonly paused: boolean;
  readonly zoomMode: ZoomMode;
  readonly autoscale: boolean;
  readonly markers: boolean;
  /** GR-023: how captured samples are joined; linear by default. */
  readonly interpolation: Interpolation;
  readonly sharedCursor: boolean;
  readonly windowS: number;
}

export class PlotStore extends Emitter {
  private snap: PlotSnapshot = {
    panes: [{ id: "pane-1", signals: [] }],
    colors: new Map(),
    hidden: new Set(),
    spectrum: new Set(),
    live: true,
    paused: false,
    zoomMode: "x",
    autoscale: true,
    markers: false,
    interpolation: "linear",
    sharedCursor: true,
    windowS: DEFAULT_LIVE_WINDOW_S,
  };
  /** Shared X range while live follow is off (MG-001). */
  xRange: Range | null = null;
  /** Bumped on any change a render loop must redraw for. */
  revision = 0;
  /** Bumped by Fit All so every pane bypasses its autoscale deadband. */
  fitRequest = 0;
  /**
   * While paused: the newest axis time when the pause began (-Infinity when
   * nothing was plotted yet). The chart and the CSV export (MG-004) both show
   * the rows up to it, so the export matches the frozen chart. Null when not
   * paused, or paused without a recorded time (each pane then freezes at its
   * own first paused frame).
   */
  pausedAt: number | null = null;

  getSnapshot = (): PlotSnapshot => this.snap;

  private set(patch: Partial<PlotSnapshot>): void {
    this.snap = { ...this.snap, ...patch };
    this.revision += 1;
    this.emit();
  }

  /** First palette color not in use, else index modulo 16 (VU-005). */
  private colorFor(id: string, colors: Map<string, string>): string {
    const existing = colors.get(id);
    if (existing) return existing;
    const used = new Set(colors.values());
    const free = SERIES_PALETTE.find((c) => !used.has(c));
    return free ?? SERIES_PALETTE[colors.size % SERIES_PALETTE.length] ?? "";
  }

  /** Adds a signal to a pane, moving it there if another pane holds it. */
  assign(paneId: string, signal: PlotSignal): void {
    const colors = new Map(this.snap.colors);
    // A newly plotted signal starts with its spectrum off (FF-006); a move keeps the choice.
    const panes = this.snap.panes.map((p) => ({
      ...p,
      signals: p.signals.filter((s) => s.id !== signal.id),
    }));
    const target = panes.find((p) => p.id === paneId) ?? panes[0];
    if (!target) return;
    target.signals = [...target.signals, signal];
    colors.set(signal.id, this.colorFor(signal.id, colors));
    this.set({ panes, colors });
  }

  /**
   * Replaces every pane at once (AU-026: an agent's layout; VU-040: the
   * layout saved at the last run). A colour given in `given` wins (a saved
   * plot comes back in its colours); otherwise signals keep their colour
   * when already plotted and new ones take the next free one.
   */
  replace(panes: readonly PaneState[], hidden: ReadonlySet<string>, given?: ReadonlyMap<string, string>): void {
    const keep = new Set(panes.flatMap((p) => p.signals.map((s) => s.id)));
    const colors = new Map([...this.snap.colors].filter(([id]) => keep.has(id)));
    if (given) for (const [id, c] of given) if (keep.has(id) && SERIES_PALETTE.includes(c)) colors.set(id, c);
    for (const p of panes) for (const s of p.signals) colors.set(s.id, this.colorFor(s.id, colors));
    const first = panes[0] ?? { id: "pane-1", signals: [] };
    // Known signals keep their spectrum choice, new ones start off (FF-006).
    const spectrum = new Set([...keep].filter((id) => this.snap.spectrum.has(id)));
    this.set({
      panes: [first, ...panes.slice(1, 2)],
      colors,
      hidden: new Set([...hidden].filter((id) => keep.has(id))),
      spectrum,
    });
  }

  remove(id: string): void {
    const panes = this.snap.panes.map((p) => ({ ...p, signals: p.signals.filter((s) => s.id !== id) }));
    const colors = new Map(this.snap.colors);
    colors.delete(id);
    const hidden = new Set(this.snap.hidden);
    hidden.delete(id);
    const spectrum = new Set(this.snap.spectrum);
    spectrum.delete(id);
    this.set({ panes, colors, hidden, spectrum });
  }

  /** The legend's spectrum toggle and the FFT list's remove glyph (FF-001). */
  setSpectrum(id: string, on: boolean): void {
    if (this.snap.spectrum.has(id) === on) return;
    if (on && !this.snap.panes.some((p) => p.signals.some((s) => s.id === id))) return;
    const spectrum = new Set(this.snap.spectrum);
    if (on) spectrum.add(id);
    else spectrum.delete(id);
    this.set({ spectrum });
  }

  toggleVisible(id: string): void {
    const hidden = new Set(this.snap.hidden);
    if (hidden.has(id)) hidden.delete(id);
    else hidden.add(id);
    this.set({ hidden });
  }

  /** One or two panes; collapsing merges pane two into pane one (MG-001). */
  setSplit(split: boolean): void {
    const [first, second] = this.snap.panes;
    if (!first) return;
    if (split && !second) {
      this.set({ panes: [first, { id: "pane-2", signals: [] }] });
    } else if (!split && second) {
      const ids = new Set(first.signals.map((s) => s.id));
      const merged = [...first.signals, ...second.signals.filter((s) => !ids.has(s.id))];
      this.set({ panes: [{ ...first, signals: merged }] });
    }
  }

  setLive(live: boolean): void {
    if (live === this.snap.live) return;
    if (live) this.xRange = null;
    this.set({ live });
  }

  /** Writes the shared X range and stops live follow (§6: zoom/pan disable live). */
  setXRange(range: Range): void {
    this.xRange = range;
    if (this.snap.live) this.set({ live: false });
    else {
      this.revision += 1;
    }
  }

  fitAll(): void {
    this.xRange = null;
    this.fitRequest += 1;
    this.set({ live: false, autoscale: true });
  }

  /** `at`: the newest axis time at the pause (see `pausedAt`). */
  setPaused(paused: boolean, at: number | null = null): void {
    if (paused && !this.snap.paused) this.pausedAt = at;
    if (!paused) this.pausedAt = null;
    this.set({ paused });
  }

  setZoomMode(zoomMode: ZoomMode): void {
    this.set({ zoomMode });
  }

  setAutoscale(autoscale: boolean): void {
    if (autoscale) this.fitRequest += 1;
    this.set({ autoscale });
  }

  setMarkers(markers: boolean): void {
    this.set({ markers });
  }

  setInterpolation(interpolation: Interpolation): void {
    this.set({ interpolation });
  }

  setSharedCursor(sharedCursor: boolean): void {
    this.set({ sharedCursor });
  }

  setWindow(seconds: number): void {
    if (!Number.isFinite(seconds)) return;
    this.set({ windowS: Math.max(MIN_LIVE_WINDOW_S, seconds) });
  }
}

export interface CursorState {
  readonly t: number | null;
  readonly origin: string | null;
}

/**
 * Shared cursor (MG-002): the originating pane publishes; others apply it
 * imperatively and never re-publish. Equal values short-circuit.
 */
export class CursorStore extends Emitter {
  private state: CursorState = { t: null, origin: null };
  getSnapshot = (): CursorState => this.state;
  set(t: number | null, origin: string | null): void {
    if (t === this.state.t && origin === this.state.origin) return;
    this.state = { t, origin };
    this.emit();
  }
}

export const plotStore = new PlotStore();
export const cursorStore = new CursorStore();
