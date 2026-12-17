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

/**
 * Fixed decimals from the step; exponential outside 1e-3..1e6. Time (the X
 * axis, seconds) stays fixed-point down to nanosecond steps (ZM-004), so a
 * microsecond window reads `12.3456785`, not `1.23e+1`.
 */
export function formatTick(value: number, step: number, time = false): string {
  const abs = Math.abs(value);
  if (!time && (abs >= 1e6 || (abs > 0 && abs < 1e-3))) return value.toExponential(2);
  const decimals = Math.min(time ? 10 : 6, Math.max(0, Math.ceil(-Math.log10(step)) + 1));
  let s = value.toFixed(decimals);
  if (s.includes(".")) s = s.replace(/0+$/, "").replace(/\.$/, "");
  return s === "-0" ? "0" : s;
}

/** The next step up the 1/2/5/10 ladder. */
function stepUp(step: number): number {
  const magnitude = 10 ** Math.floor(Math.log10(step) + 1e-9);
  const m = Math.round(step / magnitude);
  return magnitude * (m < 2 ? 2 : m < 5 ? 5 : 10);
}

/** Gap kept between neighbouring X labels, in CSS px (VU-016). */
export const LABEL_GAP_PX = 8;

/**
 * Least X tick spacing that keeps labels of this width apart: the label
 * width and the gap, plus how far the edge rule can push the last label
 * inward (its half-width beyond the right padding of §6.2).
 */
function labelPitch(widestPx: number): number {
  const right = Math.min(24, Math.max(12, Math.ceil(widestPx * 0.2)));
  return widestPx + LABEL_GAP_PX + Math.max(0, widestPx / 2 + 2 - right);
}

/**
 * Ticks over a range for the pixels available along that axis (VU-016).
 * At least 60 px per tick and never more than `min(8, max(2, floor(px / 60)))`
 * ticks: when the nice step of the target count would emit more (the 1/2/5
 * rounding can step down), the step climbs the ladder until it fits. On the
 * X axis (`horizontal`) labels sit side by side, so the step also climbs
 * until neighbouring labels keep `LABEL_GAP_PX` between them.
 */
export function computeTicks(range: Range, availablePx: number, horizontal = false): Tick[] {
  const { min, max } = range;
  if (!Number.isFinite(min) || !Number.isFinite(max)) return [];
  const span = max - min;
  if (!(span > 0)) {
    const v = (min + max) / 2;
    return [{ value: v, label: formatTick(v, Math.max(Math.abs(v), 1), horizontal) }];
  }
  const target = Math.min(8, Math.max(2, Math.floor(availablePx / MIN_PX_PER_TICK)));
  let step = niceStep(span, target);
  let out = ticksAt(min, max, step, horizontal);
  for (let guard = 0; guard < MAX_TICKS && out.length > 1; guard++) {
    const spacing = (step / span) * availablePx;
    const crowded = horizontal && spacing < labelPitch(widest(out));
    // 60 px per tick wherever the axis has room for two such ticks.
    const dense = availablePx >= 2 * MIN_PX_PER_TICK && spacing < MIN_PX_PER_TICK - 1e-9;
    if (out.length <= target && !crowded && !dense) break;
    const prev = out;
    step = stepUp(step);
    out = ticksAt(min, max, step, horizontal);
    if (out.length === 0) {
      // The next step leaves the range: keep the tick nearest its centre.
      const c = (min + max) / 2;
      const near = prev.reduce((a, b) => (Math.abs(b.value - c) < Math.abs(a.value - c) ? b : a));
      return [near];
    }
  }
  return out;
}

function ticksAt(min: number, max: number, step: number, time: boolean): Tick[] {
  const out: Tick[] = [];
  const eps = step * 1e-9;
  const first = Math.ceil(min / step - 1e-9) * step;
  for (let n = 0; n < MAX_TICKS; n++) {
    const v = first + n * step;
    if (v > max + eps) break;
    // Snap accumulated float error so labels stay clean.
    const snapped = Math.round(v / step) * step;
    out.push({ value: snapped, label: formatTick(snapped, step, time) });
  }
  return out;
}

/**
 * Centre of an X tick label: under its tick, but never within 2 px of the
 * pane edge (VU §6.2).
 */
export function xLabelCenter(tickX: number, label: string, width: number): number {
  const half = labelWidth(label) / 2;
  return Math.min(Math.max(tickX, 2 + half), width - 2 - half);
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
  const provX = computeTicks(xRange, Math.max(0, w - 88), true);
  const provY = computeTicks(yRange, Math.max(0, h - 48));
  const p0 = paddings(w, h, provX, provY, titles);
  const xTicks = computeTicks(xRange, Math.max(0, w - p0.left - p0.right), true);
  const yTicks = computeTicks(yRange, Math.max(0, h - p0.top - p0.bottom));
  const p = paddings(w, h, xTicks, yTicks, titles);
  const rect: Rect = {
    x: p.left,
    y: p.top,
    w: Math.max(0, w - p.left - p.right),
    h: Math.max(0, h - p.top - p.bottom),
  };
  // The final rect can be narrower than the pass above assumed (wider Y
  // labels): X labels are spaced against the width they are drawn in (VU-016).
  const finalX = rect.w === Math.max(0, w - p0.left - p0.right) ? xTicks : computeTicks(xRange, rect.w, true);
  return { width: w, height: h, rect, xTicks: finalX, yTicks, xRange, yRange };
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
