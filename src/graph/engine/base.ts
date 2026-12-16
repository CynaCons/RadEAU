/**
 * State and math both engines share, so the handle behaves identically
 * whichever is mounted (GR-002): viewport resolution, layout, coordinate
 * conversion, diagnostics.
 */
import { computeLayout, type ChartLayout, type Range } from "../layout";
import { padY, rangesEqual, scanY, type Viewport } from "../viewport";
import { registerEngine, unregisterEngine } from "../../runtime/graphStats";
import { DiagnosticsLog, type DiagLevel, type DiagnosticsSnapshot } from "./diagnostics";
import {
  dataXRange,
  type ChartData,
  type ChartEngine,
  type ChartOptions,
  type Point,
  type RendererKind,
} from "./types";

const EMPTY_DATA: ChartData = { x: [], ys: [], length: 0, series: [] };
const DEFAULT_RANGE: Range = { min: 0, max: 1 };

export abstract class EngineBase implements ChartEngine {
  abstract readonly kind: RendererKind;
  protected data: ChartData = EMPTY_DATA;
  protected viewport: Viewport = { xRange: null, yRange: null, yMode: "window_auto", isLive: false };
  protected options: ChartOptions = { lineWidth: 2, markers: false };
  protected width = 0;
  protected height = 0;
  protected layout: ChartLayout = computeLayout(0, 0, DEFAULT_RANGE, DEFAULT_RANGE);
  protected cursor: Point | null = null;
  protected dataChanged = true;
  protected readonly diag: DiagnosticsLog;

  protected constructor(renderer: string) {
    this.diag = new DiagnosticsLog(renderer);
    registerEngine(this);
  }

  /** Draws the current state; called only from handle methods (LM-001). */
  protected abstract draw(): void;

  setData(data: ChartData, resetScales = false): void {
    this.update(data, resetScales ? { ...this.viewport, yRange: null } : null);
  }

  setViewport(viewport: Viewport): void {
    this.update(null, viewport);
  }

  update(data: ChartData | null, viewport: Viewport | null): void {
    if (data !== null) {
      this.data = data;
      this.dataChanged = true;
    }
    if (viewport !== null) this.viewport = viewport;
    this.relayout();
    this.draw();
  }

  getViewport(): Viewport {
    return { ...this.viewport, xRange: this.layout.xRange, yRange: this.layout.yRange };
  }

  getLayout(): ChartLayout {
    return this.layout;
  }

  setOptions(options: ChartOptions): void {
    if (
      options.lineWidth === this.options.lineWidth &&
      options.markers === this.options.markers &&
      options.markerFill === this.options.markerFill &&
      (options.interpolation ?? "linear") === (this.options.interpolation ?? "linear")
    ) {
      return;
    }
    this.options = options;
    this.dataChanged = true;
    this.draw();
  }

  setCursor(cursor: Point | null): void {
    // The crosshair lives on its own overlay layer; the engine only records
    // the position so diagnostics and conformance can read it back.
    this.cursor = cursor;
  }

  screenToData(p: Point): Point {
    const { rect, xRange, yRange } = this.layout;
    return {
      x: xRange.min + (p.x / Math.max(1, rect.w)) * (xRange.max - xRange.min),
      y: yRange.max - (p.y / Math.max(1, rect.h)) * (yRange.max - yRange.min),
    };
  }

  dataToScreen(p: Point): Point {
    const { rect, xRange, yRange } = this.layout;
    return {
      x: ((p.x - xRange.min) / Math.max(1e-300, xRange.max - xRange.min)) * rect.w,
      y: ((yRange.max - p.y) / Math.max(1e-300, yRange.max - yRange.min)) * rect.h,
    };
  }

  resize(width: number, height: number): void {
    if (width === this.width && height === this.height) return;
    this.width = width;
    this.height = height;
    this.onResize();
    this.relayout();
    this.draw();
  }

  redraw(): void {
    this.draw();
  }

  getDiagnostics(): DiagnosticsSnapshot {
    return this.diag.snapshot();
  }

  count(name: string, by = 1): void {
    this.diag.count(name, by);
  }

  gauge(name: string, value: number): void {
    this.diag.counters[name] = value;
  }

  note(level: DiagLevel, context: string, message: string, error?: unknown): void {
    this.diag.log(level, context, message, error);
  }

  dispose(): void {
    unregisterEngine(this);
  }

  protected onResize(): void {}

  protected get dpr(): number {
    return typeof window === "undefined" ? 1 : window.devicePixelRatio || 1;
  }

  private relayout(): void {
    const x = this.viewport.xRange ?? dataXRange(this.data) ?? DEFAULT_RANGE;
    let y = this.viewport.yRange;
    if (y === null) {
      const raw = scanY(
        this.data.x,
        this.data.ys,
        this.data.length,
        x,
        this.data.series.map((s) => s.visible),
        this.data.marks,
        this.options.interpolation,
      );
      y = raw ? padY(raw) : DEFAULT_RANGE;
    }
    const prev = this.layout;
    if (
      prev.width === this.width &&
      prev.height === this.height &&
      rangesEqual(prev.xRange, x) &&
      rangesEqual(prev.yRange, y)
    ) {
      return;
    }
    this.layout = computeLayout(this.width, this.height, x, y);
  }

  /** Samples per CSS px inside the exact window (zero guard band, §3.5). */
  protected samplesPerPx(start: number, end: number): number {
    return (end - start) / Math.max(1, this.layout.rect.w);
  }
}
