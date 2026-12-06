/**
 * Canvas2D fallback engine (SRS_graphing §4): the identical handle over a 2D
 * context. Draws every in-window sample — no decimation (GR-001) — and skips
 * a redraw when neither data, viewport nor size changed.
 */
import { lowerBound, upperBound } from "../viewport";
import { EngineBase } from "./base";
import { isSample, markerDiameter, markerInnerFraction } from "./pack";

/** A CSS colour as 0–255 RGB, normalized by the 2D context itself. */
function rgbOf(ctx: CanvasRenderingContext2D, color: string): [number, number, number] {
  const prev = ctx.fillStyle;
  ctx.fillStyle = color;
  const norm = String(ctx.fillStyle);
  ctx.fillStyle = prev;
  const m = /^#([0-9a-f]{6})$/i.exec(norm);
  if (m) {
    const n = parseInt(m[1] as string, 16);
    return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
  }
  const rgb = /rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(norm);
  return rgb ? [Number(rgb[1]), Number(rgb[2]), Number(rgb[3])] : [88, 166, 255];
}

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

  private seen: Uint8Array = new Uint8Array(0);
  private dotLayer: HTMLCanvasElement | null = null;
  private dotImage: ImageData | null = null;
  private discs = new Map<number, Float32Array>();

  /**
   * GR-014: one dot per captured sample, stamped into a pixel buffer and
   * composited once. Per-sample arcs or image blits cost ~40 µs each in
   * software canvases and dropped a dense live pane to 3 fps; a stamp is a
   * few array writes. One series is one colour, so overlapping dots combine
   * by keeping the highest coverage, which keeps their anti-aliased edges.
   * A dot centred on a pixel already stamped is skipped.
   */
  private drawMarkers(
    ctx: CanvasRenderingContext2D,
    y: ArrayLike<number>,
    mask: ArrayLike<number> | null,
    color: string,
    d: number,
    win: { exactStart: number; exactEnd: number; ox: number; oy: number; sx: number; sy: number },
  ): number {
    const w = this.canvas.width;
    const h = this.canvas.height;
    if (w <= 0 || h <= 0) return 0;
    if (!this.dotLayer) this.dotLayer = document.createElement("canvas");
    const layer = this.dotLayer;
    if (layer.width !== w || layer.height !== h) {
      layer.width = w;
      layer.height = h;
      this.dotImage = null;
    }
    const lctx = layer.getContext("2d");
    if (!lctx) return 0;
    if (!this.dotImage || this.dotImage.width !== w || this.dotImage.height !== h) {
      this.dotImage = lctx.createImageData(w, h);
    }
    const px = this.dotImage.data;
    px.fill(0);
    if (this.seen.length !== w * h) this.seen = new Uint8Array(w * h);
    else this.seen.fill(0);
    const seen = this.seen;
    const [r, g, b] = rgbOf(ctx, color);
    const disc = this.disc(d, markerInnerFraction(d / Math.max(1e-6, this.dpr)));
    const size = Math.round(Math.sqrt(disc.length));
    const off = (size - 1) / 2;
    const { x } = this.data;
    const { xRange, yRange } = this.layout;
    let dots = 0;
    for (let i = win.exactStart; i < win.exactEnd; i++) {
      if (!isSample(y, mask, i)) continue;
      const cx = Math.round(win.ox + ((x[i] as number) - xRange.min) * win.sx);
      const cy = Math.round(win.oy + (yRange.max - (y[i] as number)) * win.sy);
      if (cx < -size || cy < -size || cx >= w + size || cy >= h + size) continue;
      if (cx >= 0 && cy >= 0 && cx < w && cy < h) {
        const k = cy * w + cx;
        if (seen[k] === 1) continue;
        seen[k] = 1;
      }
      dots++;
      const x0 = Math.round(cx - off);
      const y0 = Math.round(cy - off);
      for (let dy = 0; dy < size; dy++) {
        const yy = y0 + dy;
        if (yy < 0 || yy >= h) continue;
        for (let dx = 0; dx < size; dx++) {
          const xx = x0 + dx;
          if (xx < 0 || xx >= w) continue;
          const a = disc[dy * size + dx] as number;
          if (a === 0) continue;
          const o = (yy * w + xx) * 4;
          if (a > (px[o + 3] as number)) {
            px[o] = r;
            px[o + 1] = g;
            px[o + 2] = b;
            px[o + 3] = a;
          }
        }
      }
    }
    if (dots > 0) {
      lctx.putImageData(this.dotImage, 0, 0);
      ctx.drawImage(layer, 0, 0);
    }
    return dots;
  }

  /**
   * Anti-aliased coverage (0–255) of a disc of diameter `d` device px, or of
   * a ring when `inner` (fraction of the radius, GR-018) is above 0.
   */
  private disc(d: number, inner = 0): Float32Array {
    const key = Math.round(d * 4) / 4;
    const cacheKey = key * 1000 + Math.round(inner * 100);
    const hit = this.discs.get(cacheKey);
    if (hit) return hit;
    const innerRad = (key / 2) * inner;
    const size = Math.ceil(key) + 1 + ((Math.ceil(key) + 1) % 2 === 0 ? 1 : 0);
    const c = (size - 1) / 2;
    const rad = key / 2;
    const out = new Float32Array(size * size);
    for (let yy = 0; yy < size; yy++) {
      for (let xx = 0; xx < size; xx++) {
        // 4×4 supersampling per pixel.
        let n = 0;
        for (let sy = 0; sy < 4; sy++) {
          for (let sx = 0; sx < 4; sx++) {
            const fx = xx - c + (sx + 0.5) / 4 - 0.5;
            const fy = yy - c + (sy + 0.5) / 4 - 0.5;
            const r2 = fx * fx + fy * fy;
            if (r2 <= rad * rad && r2 >= innerRad * innerRad) n++;
          }
        }
        out[yy * size + xx] = Math.round((n / 16) * 255);
      }
    }
    this.discs.set(cacheKey, out);
    return out;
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
        if (diameter > 0) dots += this.drawMarkers(ctx, y, marks?.[s] ?? null, style.color, diameter * dpr, {
          exactStart,
          exactEnd,
          ox,
          oy,
          sx,
          sy,
        });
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
