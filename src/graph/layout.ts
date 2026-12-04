/**
 * Renderer-neutral axis and layout mathematics (SRS_graphing §5, GR-002).
 * Pure functions shared by both engines: same input, same plot rectangle,
 * same ticks — switching renderers never shifts the plot.
 */

export interface Range {
  readonly min: number;
  readonly max: number;
}

export interface Rect {
  readonly x: number;
  readonly y: number;
  readonly w: number;
  readonly h: number;
}

export interface Tick {
  readonly value: number;
  readonly label: string;
}

export interface ChartLayout {
  readonly width: number;
  readonly height: number;
  /** Plot rectangle in CSS px, relative to the chart's top-left. */
  readonly rect: Rect;
  readonly xTicks: readonly Tick[];
  readonly yTicks: readonly Tick[];
  readonly xRange: Range;
  readonly yRange: Range;
}

export const TICK_FONT_PX = 11;
export const TITLE_FONT_PX = 12;
/** Below this in either dimension no axis overlay is drawn (VU §6.2). */
export const MIN_OVERLAY_PX = 32;
const MIN_PX_PER_TICK = 60;
const MAX_TICKS = 20;
const SHORT_PANE_PX = 140;

/** Arithmetic label width: average advance of a digit-heavy UI string. */
export function labelWidth(label: string, fontPx = TICK_FONT_PX): number {
  return label.length * fontPx * 0.58;
}

/** 1/2/5/10 step for a span and a target tick count. */
export function niceStep(span: number, target: number): number {
  if (!(span > 0) || !Number.isFinite(span)) return 1;
  const rough = span / Math.max(1, target);
  const magnitude = 10 ** Math.floor(Math.log10(rough));
  const residual = rough / magnitude;
  const mult = residual <= 1.5 ? 1 : residual <= 3.5 ? 2 : residual <= 7.5 ? 5 : 10;
  return magnitude * mult;
}

/** Fixed decimals from the step; exponential outside 1e-3..1e6. */
export function formatTick(value: number, step: number): string {
  const abs = Math.abs(value);
  if (abs >= 1e6 || (abs > 0 && abs < 1e-3)) return value.toExponential(2);
  const decimals = Math.min(6, Math.max(0, Math.ceil(-Math.log10(step)) + 1));
  let s = value.toFixed(decimals);
  if (s.includes(".")) s = s.replace(/0+$/, "").replace(/\.$/, "");
  return s === "-0" ? "0" : s;
}

/** Ticks over a range for the pixels available along that axis. */
export function computeTicks(range: Range, availablePx: number): Tick[] {
  const { min, max } = range;
  if (!Number.isFinite(min) || !Number.isFinite(max)) return [];
  const span = max - min;
  if (!(span > 0)) {
    const v = (min + max) / 2;
    return [{ value: v, label: formatTick(v, Math.max(Math.abs(v), 1)) }];
  }
  const target = Math.min(8, Math.max(2, Math.floor(availablePx / MIN_PX_PER_TICK)));
  const step = niceStep(span, target);
  const out: Tick[] = [];
  const eps = step * 1e-9;
  const first = Math.ceil(min / step) * step;
  for (let n = 0; n < MAX_TICKS; n++) {
    const v = first + n * step;
    if (v > max + eps) break;
    // Snap accumulated float error so labels stay clean.
    const snapped = Math.round(v / step) * step;
    out.push({ value: snapped, label: formatTick(snapped, step) });
  }
  return out;
}

function widest(ticks: readonly Tick[]): number {
  let w = 0;
  for (const t of ticks) w = Math.max(w, labelWidth(t.label));
  return w;
}

function paddings(
  width: number,
  height: number,
  xTicks: readonly Tick[],
  yTicks: readonly Tick[],
  titles: { x?: string | undefined; y?: string | undefined },
): { left: number; right: number; top: number; bottom: number } {
  const short = height < SHORT_PANE_PX;
  const leftMin = short ? 44 : 60;
  const bottomMin = short ? 24 : 32;
  const right = Math.min(24, Math.max(12, Math.ceil(widest(xTicks) * 0.2)));
  let left = Math.max(
    leftMin,
    Math.ceil(20 + widest(yTicks) + (titles.y ? TITLE_FONT_PX + 14 : 10)),
  );
  // Never let the label column collapse the plot.
  left = Math.min(left, Math.max(leftMin, width - right - MIN_OVERLAY_PX));
  const bottom = Math.max(
    bottomMin,
    Math.ceil(14 + TICK_FONT_PX + (titles.x ? TITLE_FONT_PX + 8 : 0)),
  );
  return { left, right, top: 8, bottom };
}

/**
 * Plot rectangle and ticks. One provisional pass with nominal paddings breaks
 * the rect → ticks → label width → rect circularity.
 */
export function computeLayout(
  width: number,
  height: number,
  xRange: Range,
  yRange: Range,
  titles: { x?: string | undefined; y?: string | undefined } = {},
): ChartLayout {
  const w = Math.max(0, width);
  const h = Math.max(0, height);
  const provX = computeTicks(xRange, Math.max(0, w - 88));
  const provY = computeTicks(yRange, Math.max(0, h - 48));
  const p0 = paddings(w, h, provX, provY, titles);
  const xTicks = computeTicks(xRange, Math.max(0, w - p0.left - p0.right));
  const yTicks = computeTicks(yRange, Math.max(0, h - p0.top - p0.bottom));
  const p = paddings(w, h, xTicks, yTicks, titles);
  const rect: Rect = {
    x: p.left,
    y: p.top,
    w: Math.max(0, w - p.left - p.right),
    h: Math.max(0, h - p.top - p.bottom),
  };
  return { width: w, height: h, rect, xTicks, yTicks, xRange, yRange };
}

/**
 * Plot rectangle in device pixels for gl.viewport / scissor. The bottom edge
 * rounds up (VU / GR-004): rounding down leaves a sub-pixel band into which
 * antialiased fragments bleed over the X labels at fractional DPR.
 */
export function deviceRect(rect: Rect, height: number, dpr: number): Rect {
  const x = Math.floor(rect.x * dpr);
  const right = Math.floor((rect.x + rect.w) * dpr);
  const top = Math.floor(rect.y * dpr);
  const bottomPad = Math.ceil((height - rect.y - rect.h) * dpr);
  const total = Math.round(height * dpr);
  // GL origin is bottom-left.
  return { x, y: bottomPad, w: Math.max(0, right - x), h: Math.max(0, total - bottomPad - top) };
}
