/**
 * Canvas2D fallback engine (SRS_graphing §4): the identical handle over a 2D
 * context. Draws every in-window sample — no decimation (GR-001) — and skips
 * a redraw when neither data, viewport nor size changed.
 */
import { lowerBound, upperBound } from "../viewport";
import { EngineBase } from "./base";
import { DEFAULT_MARKER_FILL, isSample, lineKeeps, MARKER_RING_PX, markerDiameter, markerHoleRatio } from "./pack";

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

/**
 * CSS px kept on each side of the plot when segments are cut (ZM-004): far
 * inside the ±8M px a cairo-backed canvas rasterises exactly, far outside any
 * window that still holds both samples of a segment at the old 0.1 s floor.
 */
export const CLIP_BAND_PX = 100_000;

/**
 * Segment (x0, y0)→(x1, y1), x0 <= x1, cut to lo <= x <= hi along its own
 * line (ZM-004); null when it lies wholly outside.
 */
export function clipSegment(
  x0: number,
  y0: number,
  x1: number,
  y1: number,
  lo: number,
  hi: number,
): [number, number, number, number] | null {
  if (x1 < lo || x0 > hi) return null;
  const dx = x1 - x0;
  let ax = x0;
  let ay = y0;
  let bx = x1;
  let by = y1;
  if (x0 < lo) {
    ay = y0 + ((y1 - y0) * (lo - x0)) / dx;
    ax = lo;
  }
  if (x1 > hi) {
    by = y0 + ((y1 - y0) * (hi - x0)) / dx;
    bx = hi;
  }
  return [ax, ay, bx, by];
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
  private discs = new Map<string, { outer: Float32Array; hole: Float32Array }>();

  /**
   * GR-014: one dot per captured sample, stamped into a pixel buffer and
   * composited once. Per-sample arcs or image blits cost ~40 µs each in
   * software canvases and dropped a dense live pane to 3 fps; a stamp is a
   * few array writes. Each dot is a ring in the series colour around a hole
   * of plot background, composited over the earlier dots, so a sample stays
   * its own circle on the line. A dot centred on a pixel already stamped is
   * skipped.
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
    const [fr, fg, fb] = rgbOf(ctx, this.options.markerFill ?? DEFAULT_MARKER_FILL);
    const ring = this.ring(d, MARKER_RING_PX * this.dpr);
    const disc = ring.outer;
    const hole = ring.hole;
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
          const k = dy * size + dx;
          const cov = disc[k] as number;
          if (cov === 0) continue;
          // Source: ring colour, blended to the fill inside the hole.
          const a = cov / 255;
          const t = (hole[k] as number) / Math.max(1, cov);
          const sr = r + (fr - r) * t;
          const sg = g + (fg - g) * t;
          const sb = b + (fb - b) * t;
          const o = (yy * w + xx) * 4;
          // Source-over onto the earlier dots (straight alpha).
          const da = (px[o + 3] as number) / 255;
          const keep = da * (1 - a);
          const out = a + keep;
          px[o] = (sr * a + (px[o] as number) * keep) / out;
          px[o + 1] = (sg * a + (px[o + 1] as number) * keep) / out;
          px[o + 2] = (sb * a + (px[o + 2] as number) * keep) / out;
          px[o + 3] = out * 255;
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
   * Anti-aliased coverage (0–255) of a marker of diameter `d` device px:
   * `outer` for the whole disc, `hole` for the inner disc of plot background
   * left inside a ring `ringPx` wide (GR-014).
   */
  private ring(d: number, ringPx: number): { outer: Float32Array; hole: Float32Array } {
    const dk = Math.round(d * 4) / 4;
    const key = `${dk}/${Math.round(ringPx * 4) / 4}`;
    const hit = this.discs.get(key);
    if (hit) return hit;
    const size = Math.ceil(dk) + 1 + ((Math.ceil(dk) + 1) % 2 === 0 ? 1 : 0);
    const c = (size - 1) / 2;
    const rad = dk / 2;
    const holeRad = rad * markerHoleRatio(dk, ringPx);
    const outer = new Float32Array(size * size);
    const hole = new Float32Array(size * size);
    for (let yy = 0; yy < size; yy++) {
      for (let xx = 0; xx < size; xx++) {
        // 4×4 supersampling per pixel.
        let n = 0;
        let m = 0;
        for (let sy = 0; sy < 4; sy++) {
          for (let sx = 0; sx < 4; sx++) {
            const fx = xx - c + (sx + 0.5) / 4 - 0.5;
            const fy = yy - c + (sy + 0.5) / 4 - 0.5;
            const q = fx * fx + fy * fy;
            if (q <= rad * rad) n++;
            if (q <= holeRad * holeRad) m++;
          }
        }
        outer[yy * size + xx] = Math.round((n / 16) * 255);
        hole[yy * size + xx] = Math.round((m / 16) * 255);
      }
    }
    const out = { outer, hole };
    this.discs.set(key, out);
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
      const step = this.options.interpolation === "step";
      const bandLo = ox - CLIP_BAND_PX * dpr;
      const bandHi = ox + rect.w * dpr + CLIP_BAND_PX * dpr;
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
        let prevPx = NaN;
        let prevPy = NaN;
        // ZM-004: where the path currently ends, to join clipped segments.
        let atX = NaN;
        let atY = NaN;
        // GR-022: the line runs through captured samples only, from the
        // nearest one before the window to the nearest one after it.
        const mask = marks?.[s] ?? null;
        let a = start;
        while (a > 0 && !lineKeeps(y, mask, a, length)) a--;
        let b = end - 1;
        while (b < length - 1 && !lineKeeps(y, mask, b, length)) b++;
        for (let i = a; i <= b; i++) {
          if (!lineKeeps(y, mask, i, length)) continue;
          const v = y[i] as number;
          if (!Number.isFinite(v)) {
            pen = false;
            continue;
          }
          const px = ox + ((x[i] as number) - xRange.min) * sx;
          const py = oy + (yRange.max - v) * sy;
          if (pen) {
            // ZM-004: zoomed to microseconds, the samples either side of the
            // window lie millions of pixels away, past what the 2D canvas
            // rasterises exactly; each segment is cut to a band around the
            // plot first, keeping its slope.
            const seg = clipSegment(prevPx, prevPy, px, step ? prevPy : py, bandLo, bandHi);
            if (seg !== null) {
              if (seg[0] !== atX || seg[1] !== atY) ctx.moveTo(seg[0], seg[1]);
              ctx.lineTo(seg[2], seg[3]);
              atX = seg[2];
              atY = seg[3];
              // GR-023 sample and hold: the held value runs up to this
              // sample's time, then steps vertically.
              if (step && py !== prevPy && px <= bandHi) {
                ctx.lineTo(px, py);
                atY = py;
              }
            }
          }
          pen = true;
          prevPx = px;
          prevPy = py;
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
