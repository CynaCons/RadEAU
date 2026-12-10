/**
 * The SVG axis layer of a time pane (VU §6.2): grid, ticks, labels and the
 * two axis rules, in CSS px. The SVG has no viewBox, so nothing in it is
 * ever scaled with the pane; below 32 px in either dimension it draws
 * nothing at all (VU-018), so a pane being revealed from zero size never
 * shows a frame of stretched or crowded labels.
 */
import { MIN_OVERLAY_PX, TICK_FONT_PX, xLabelCenter, type ChartLayout } from "./layout";

export function axesSvg(layout: ChartLayout): string {
  const { rect, xTicks, yTicks, width, height } = layout;
  if (width < MIN_OVERLAY_PX || height < MIN_OVERLAY_PX || rect.w <= 0 || rect.h <= 0) return "";
  const { xRange, yRange } = layout;
  const sx = (v: number) => rect.x + ((v - xRange.min) / (xRange.max - xRange.min || 1)) * rect.w;
  const sy = (v: number) => rect.y + ((yRange.max - v) / (yRange.max - yRange.min || 1)) * rect.h;
  const bottom = rect.y + rect.h;
  const parts: string[] = [];
  const font = `font-family="var(--font-mono, monospace)" font-size="${TICK_FONT_PX}" fill="var(--text-on-plot)"`;
  for (const t of xTicks) {
    const x = Math.round(sx(t.value)) + 0.5;
    parts.push(`<line x1="${x}" y1="${rect.y}" x2="${x}" y2="${bottom}" stroke="var(--plot-grid)"/>`);
    parts.push(`<line x1="${x}" y1="${bottom}" x2="${x}" y2="${bottom + 5}" stroke="var(--plot-tick)"/>`);
    const lx = xLabelCenter(x, t.label, width);
    parts.push(`<text x="${lx}" y="${bottom + 12 + TICK_FONT_PX * 0.7}" text-anchor="middle" ${font}>${t.label}</text>`);
  }
  for (const t of yTicks) {
    const y = Math.round(sy(t.value)) + 0.5;
    parts.push(`<line x1="${rect.x}" y1="${y}" x2="${rect.x + rect.w}" y2="${y}" stroke="var(--plot-grid)"/>`);
    parts.push(`<line x1="${rect.x - 5}" y1="${y}" x2="${rect.x}" y2="${y}" stroke="var(--plot-tick)"/>`);
    parts.push(
      `<text x="${rect.x - 8}" y="${y + TICK_FONT_PX * 0.35}" text-anchor="end" ${font}>${t.label}</text>`,
    );
  }
  const ax = rect.x + 0.5;
  const ay = bottom - 0.5;
  parts.push(`<line x1="${ax}" y1="${rect.y}" x2="${ax}" y2="${bottom}" stroke="var(--text-on-plot)"/>`);
  parts.push(`<line x1="${rect.x}" y1="${ay}" x2="${rect.x + rect.w}" y2="${ay}" stroke="var(--text-on-plot)"/>`);
  return parts.join("");
}
