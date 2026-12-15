/**
 * The engine handle (SRS_graphing §2.1, GR-002). Both engines implement it
 * identically; the plot component above owns data, viewport policy, timers.
 */
import type { ChartLayout, Range } from "../layout";
import type { Viewport } from "../viewport";
import type { DiagLevel, DiagnosticsSnapshot } from "./diagnostics";

export type RendererKind = "webgl2" | "canvas2d";

export interface SeriesStyle {
  readonly color: string;
  readonly visible: boolean;
}

/**
 * One aligned block: `x` is monotonic time in seconds; every `ys[i]` is
 * index-aligned to it. A null entry is a series with no data; a non-finite
 * value is a gap that breaks the line.
 */
export interface ChartData {
  readonly x: ArrayLike<number>;
  readonly ys: readonly (ArrayLike<number> | null)[];
  readonly length: number;
  readonly series: readonly SeriesStyle[];
  /**
   * Per series, 1 where the row is a captured sample and 0 where the value is
   * held from an earlier row (GR-014). Absent or null: every finite row is a
   * sample. Markers are drawn only on captured samples.
   */
  readonly marks?: readonly (ArrayLike<number> | null)[];
  /** Set by the owner on structural change; bypasses the sampled signature. */
  readonly dirty?: boolean;
}

export interface ChartOptions {
  /** Stroke width in CSS px (VU §6.1: 2.0). */
  readonly lineWidth: number;
  /** Draw a dot at every captured sample in the window (GR-014). */
  readonly markers: boolean;
  /**
   * Plot background as #rrggbb: fills the hole of each sample marker so it
   * reads as a ring over the line (GR-014). Default: the surface-canvas token.
   */
  readonly markerFill?: string;
  /**
   * How consecutive captured samples are joined (GR-023): a straight line
   * (default) or sample and hold, the value kept until the next sample and a
   * vertical step there.
   */
  readonly interpolation?: Interpolation;
}

/** GR-023: line between two captured samples. */
export type Interpolation = "linear" | "step";

export interface Point {
  readonly x: number;
  readonly y: number;
}

export interface ChartEngine {
  readonly kind: RendererKind;
  setData(data: ChartData, resetScales?: boolean): void;
  setViewport(viewport: Viewport): void;
  /** Applies data and/or viewport and draws once. */
  update(data: ChartData | null, viewport: Viewport | null): void;
  getViewport(): Viewport;
  getLayout(): ChartLayout;
  setOptions(options: ChartOptions): void;
  setCursor(cursor: Point | null): void;
  /** Plot-rect-relative CSS px ↔ data coordinates. */
  screenToData(p: Point): Point;
  dataToScreen(p: Point): Point;
  resize(width: number, height: number): void;
  redraw(): void;
  getDiagnostics(): DiagnosticsSnapshot;
  /** LM-003: the plot's feed decisions, kept in this engine's diagnostics. */
  count(name: string, by?: number): void;
  gauge(name: string, value: number): void;
  /** An error or fatal entry keeps `error`'s stack (GR-008: the log export carries it). */
  note(level: DiagLevel, context: string, message: string, error?: unknown): void;
  dispose(): void;
}

export interface EngineCallbacks {
  /** The engine can no longer draw; the host swaps to the fallback. */
  onUnavailable(reason: string): void;
  /**
   * GR-006: the context came back (restored or re-created). With this set
   * the engine does not repaint by itself: the host redraws through a handle
   * call on its next frame (LM-001). Without it the engine repaints at once.
   */
  onRecovered?(): void;
}

/** Resolves null ranges to the data extent ("fit to data"). */
export function dataXRange(data: ChartData): Range | null {
  if (data.length <= 0) return null;
  const min = data.x[0] as number;
  const max = data.x[data.length - 1] as number;
  return Number.isFinite(min) && Number.isFinite(max) ? { min, max } : null;
}
