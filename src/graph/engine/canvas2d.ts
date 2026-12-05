/**
 * Canvas2D fallback engine (SRS_graphing §4): the identical handle over a 2D
 * context. Draws every in-window sample — no decimation (GR-001) — and skips
 * a redraw when neither data, viewport nor size changed.
 */
import { lowerBound, upperBound } from "../viewport";
import { EngineBase } from "./base";
import { isSample, markerDiameter } from "./pack";

export class Canvas2DEngine extends EngineBase {
  readonly kind = "canvas2d" as const;
  private ctx: CanvasRenderingContext2D;
  private lastLayout: unknown = null;

  constructor(private readonly canvas: HTMLCanvasElement) {
    super("canvas2d");
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("Canvas2D context unavailable");
    this.ctx = ctx;
    this.diag.log("info", "init", "canvas2d engine ready");
  }

  protected override onResize(): void {
    const dpr = this.dpr;
    this.canvas.width = Math.max(1, Math.round(this.width * dpr));
    this.canvas.height = Math.max(1, Math.round(this.height * dpr));
    this.lastLayout = null;
  }

  override redraw(): void {
    this.lastLayout = null;
    this.draw();
  }

  protected draw(): void {
    // Redundant-redraw guard: same layout object and no new data → nothing to do.
    if (!this.dataChanged && this.lastLayout === this.layout) {
      this.diag.count("skipUnchanged");
      return;
    }
    const t0 = performance.now();
    const { ctx } = this;
    const dpr = this.dpr;
    const { rect, xRange, yRange } = this.layout;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, this.canvas.width, this.canvas.height);
    const { x, ys, length, series, marks } = this.data;
    if (rect.w > 0 && rect.h > 0 && length > 0) {
      ctx.save();
      ctx.beginPath();
      ctx.rect(rect.x * dpr, rect.y * dpr, rect.w * dpr, rect.h * dpr);
      ctx.clip();
      const sx = (rect.w * dpr) / Math.max(1e-300, xRange.max - xRange.min);
      const sy = (rect.h * dpr) / Math.max(1e-300, yRange.max - yRange.min);
      const ox = rect.x * dpr;
      const oy = rect.y * dpr;
      const start = Math.max(0, lowerBound(x, length, xRange.min) - 1);
      const end = Math.min(length, upperBound(x, length, xRange.max) + 1);
      const exactStart = lowerBound(x, length, xRange.min);
      const exactEnd = upperBound(x, length, xRange.max);
      const diameter = this.options.markers ? markerDiameter(this.samplesPerPx(exactStart, exactEnd)) : 0;
      ctx.lineWidth = this.options.lineWidth * dpr;
      ctx.lineJoin = "miter";
      ctx.miterLimit = 4;
      let drawn = 0;
      let dots = 0;
      for (let s = 0; s < ys.length; s++) {
        const y = ys[s];
        const style = series[s];
        if (!y || !style || !style.visible) continue;
        ctx.strokeStyle = style.color;
        ctx.fillStyle = style.color;
        ctx.beginPath();
        let pen = false;
        for (let i = start; i < end; i++) {
          const v = y[i] as number;
          if (!Number.isFinite(v)) {
            pen = false;
            continue;
          }
          const px = ox + ((x[i] as number) - xRange.min) * sx;
          const py = oy + (yRange.max - v) * sy;
          if (pen) ctx.lineTo(px, py);
          else ctx.moveTo(px, py);
          pen = true;
          drawn++;
        }
        ctx.stroke();
        if (diameter > 0) {
          // GR-014: one dot per captured sample. A dot landing on the same
          // device pixel as the previous one adds nothing visible, so it is
          // skipped: dense windows stay cheap without dropping any position.
          const r = (diameter * dpr) / 2;
          const mask = marks?.[s] ?? null;
          let lastX = NaN;
          let lastY = NaN;
          ctx.beginPath();
          for (let i = exactStart; i < exactEnd; i++) {
            if (!isSample(y, mask, i)) continue;
            const px = ox + ((x[i] as number) - xRange.min) * sx;
            const py = oy + (yRange.max - (y[i] as number)) * sy;
            const rx = Math.round(px);
            const ry = Math.round(py);
            if (rx === lastX && ry === lastY) continue;
            lastX = rx;
            lastY = ry;
            ctx.moveTo(px + r, py);
            ctx.arc(px, py, r, 0, Math.PI * 2);
            dots++;
          }
          ctx.fill();
        }
      }
      ctx.restore();
      this.diag.counters["lastDrawnVertices"] = drawn;
      this.diag.counters["lastDrawnMarkers"] = dots;
    }
    this.dataChanged = false;
    this.lastLayout = this.layout;
    this.diag.count("draws");
    this.diag.time("draw", performance.now() - t0);
  }
}
