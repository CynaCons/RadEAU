/**
 * The engine handle (SRS_graphing §2.1, GR-002). Both engines implement it
 * identically; the plot component above owns data, viewport policy, timers.
 */
import type { ChartLayout, Range } from "../layout";
import type { Viewport } from "../viewport";
import type { DiagnosticsSnapshot } from "./diagnostics";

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
  /** Set by the owner on structural change; bypasses the sampled signature. */
  readonly dirty?: boolean;
}

export interface ChartOptions {
  /** Stroke width in CSS px (VU §6.1: 2.0). */
  readonly lineWidth: number;
  /** Draw point markers where density is below 2 samples/px. */
  readonly markers: boolean;
}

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
  dispose(): void;
}

export interface EngineCallbacks {
  /** The engine can no longer draw; the host swaps to the fallback. */
  onUnavailable(reason: string): void;
}

/** Resolves null ranges to the data extent ("fit to data"). */
export function dataXRange(data: ChartData): Range | null {
  if (data.length <= 0) return null;
  const min = data.x[0] as number;
  const max = data.x[data.length - 1] as number;
  return Number.isFinite(min) && Number.isFinite(max) ? { min, max } : null;
}
