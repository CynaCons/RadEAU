/**
 * One time-domain chart pane: the plot component and chart host of
 * SRS_graphing §2. It owns the render loop (exactly one rAF loop, reading
 * refs — LM-001/LM-004), resolves and mounts the engine with automatic
 * fallback (GR-003), draws the SVG axis layer and the crosshair canvas, and
 * turns wheel/drag/double-click into viewport changes (ZM-001/002).
 * A left press measures (GR-015: two time cursors and a readout, GR-016);
 * a middle-button or Shift+left drag pans.
 */
import { createFrameGate } from "../runtime/frameLimit";
import { Box, Button, Chip, Stack, Typography } from "@mui/material";
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { EmptyState } from "../components/EmptyState";
import { replayStore } from "../runtime/replayStore";
import { signalSeries, type PlotSignal } from "../runtime/signalSeries";
import { Canvas2DEngine } from "./engine/canvas2d";
import { DEFAULT_MARKER_FILL } from "./engine/pack";
import { DiagnosticsLog, diagnosticsText } from "./engine/diagnostics";
import type { ChartEngine, RendererKind } from "./engine/types";
import { probeWebGL2, WebGL2Engine } from "./engine/webgl2";
import { axesSvg } from "./axes";
import { TICK_FONT_PX, type ChartLayout, type Range } from "./layout";
import { MEASURE_DRAG_PX, measureReadout, measureStore } from "./measure";
import { MeasureReadout } from "./MeasureReadout";
import { PLAYHEAD_WIDTH_PX, playheadTime, playheadX } from "./playhead";
import { HoverThrottle, SnapDedup } from "./hover";
import { cursorStore, plotStore } from "./plotState";
import { lineWidthSetting } from "./signalsSettings";
import { dropEffectFor } from "./signalLists";
import { PaneFeed } from "./feed";
import {
  clampRange,
  lowerBound,
  MIN_X_SPAN,
  MIN_Y_SPAN,
  nearestIndex,
  panRange,
  rangesEqual,
  WindowAutoscaler,
  ZOOM_IN,
  ZOOM_OUT,
  zoomRange,
  upperBound,
  type Viewport,
} from "./viewport";

export type RendererPref = "auto" | "webgl" | "canvas";

export const SIGNAL_DRAG_TYPE = "application/x-radeau-signal";

declare global {
  interface Window {
    /** Global renderer override for tests and support sessions (§2.2). */
    __RADEAU_RENDERER__?: RendererKind;
  }
}

/** Override → preference → GPU default behind a probe. */
export function resolveRenderer(pref: RendererPref): RendererKind {
  const override = typeof window !== "undefined" ? window.__RADEAU_RENDERER__ : undefined;
  if (override === "canvas2d") return "canvas2d";
  if (override !== "webgl2" && pref === "canvas") return "canvas2d";
  return probeWebGL2() ? "webgl2" : "canvas2d";
}

/**
 * The plot area's background as #rrggbb, read from the pane's own
 * --surface-canvas token: the hole colour of a sample marker (GR-014).
 */
function plotBackground(el: HTMLElement): string {
  const v = getComputedStyle(el).getPropertyValue("--surface-canvas").trim();
  return /^#[0-9a-f]{6}$/i.test(v) ? v : DEFAULT_MARKER_FILL;
}

/**
 * GR-008: the log "Copy logs" exports after a failure: the engine's
 * diagnostics (its last 500 entries) ending with the fatal entry and stack,
 * or that entry alone when no engine could be made.
 */
function failureLog(kind: RendererKind, context: string, err: unknown, engine: ChartEngine | null): string {
  const message = err instanceof Error ? err.message : String(err);
  if (engine) {
    engine.note("fatal", context, message, err);
    return diagnosticsText(engine.getDiagnostics());
  }
  const log = new DiagnosticsLog(kind);
  log.log("fatal", context, message, err);
  return diagnosticsText(log.snapshot());
}

/** Frame budget (LM-002): 16 ms, 33 ms at 200k visible points × series. */
export const HEAVY_POINTS = 200_000;
const FRAME_BUDGET_MS = 16;
const HEAVY_BUDGET_MS = 33;

interface Props {
  paneId: string;
  signals: readonly PlotSignal[];
  rendererPref: RendererPref;
  resetToken: number;
  active: boolean;
  onRenderer: (paneId: string, kind: RendererKind) => void;
  emptyTestId: string;
  testId: string;
}

export function ChartPane(props: Props) {
  const { paneId, signals, rendererPref, resetToken, active, onRenderer, emptyTestId, testId } = props;
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const axesRef = useRef<SVGSVGElement | null>(null);
  const cursorRef = useRef<HTMLCanvasElement | null>(null);
  const engineRef = useRef<ChartEngine | null>(null);
  const signalsRef = useRef(signals);
  signalsRef.current = signals;
  const activeRef = useRef(active);
  activeRef.current = active;
  const dirtyRef = useRef(true);
  const manualYRef = useRef<Range | null>(null);
  const pointerRef = useRef<{ x: number; y: number } | null>(null);
  /** GR-008: the failed engine's log (its last 500 entries and the fatal stack), kept for "Copy logs". */
  const failedLogRef = useRef<string | null>(null);

  const [kind, setKind] = useState<RendererKind>(() => resolveRenderer(rendererPref));
  const [failure, setFailure] = useState<string | null>(null);
  const [dragOver, setDragOver] = useState(false);
  const [samples, setSamples] = useState(0);
  const [hint, setHint] = useState<string | null>(null);
  const [plotOrigin, setPlotOrigin] = useState({ left: 0, top: 0 });
  // VU-015: the paused state shows inside the pane, not only on its button.
  const paused = useSyncExternalStore(plotStore.subscribe, () => plotStore.getSnapshot().paused);

  // Preference change, reset request: re-resolve the renderer.
  useEffect(() => {
    setKind(resolveRenderer(rendererPref));
    setFailure(null);
  }, [rendererPref, resetToken]);

  useEffect(() => onRenderer(paneId, kind), [onRenderer, paneId, kind]);

  // Sample count and missing-signal hint at the store's 10 Hz cadence.
  useEffect(() => {
    const update = () => {
      setSamples(signalSeries.length);
      const unknown = signalsRef.current.filter((s) => signalSeries.isUnknown(s.id));
      setHint(
        unknown.length > 0
          ? `Not in the loaded catalog: ${unknown.map((s) => s.name).join(", ")}`
          : null,
      );
    };
    update();
    return signalSeries.subscribe(update);
  }, []);

  // ── Engine mount: one engine per canvas; swapping kind remounts the canvas.
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || failure !== null) return undefined;
    let engine: ChartEngine;
    try {
      engine =
        kind === "webgl2"
          ? new WebGL2Engine(canvas, {
              onUnavailable: (reason) => {
                console.warn(`[graph] webgl2 unavailable: ${reason}; falling back to canvas2d`);
                setKind("canvas2d");
              },
              // GR-006 recovery: the loop repaints on its next frame (LM-001).
              onRecovered: () => {
                dirtyRef.current = true;
              },
            })
          : new Canvas2DEngine(canvas);
    } catch (err) {
      if (kind === "webgl2") {
        console.warn("[graph] webgl2 init failed; falling back to canvas2d", err);
        setKind("canvas2d");
      } else {
        failedLogRef.current = failureLog(kind, "init", err, null);
        setFailure(err instanceof Error ? err.message : String(err));
      }
      return undefined;
    }
    engineRef.current = engine;
    const el = containerRef.current;
    if (el) engine.resize(el.clientWidth, el.clientHeight);
    dirtyRef.current = true;
    return () => {
      engine.dispose();
      if (engineRef.current === engine) engineRef.current = null;
    };
    // resetToken remounts the canvas (its key), so the engine must follow it:
    // an engine left on the detached canvas would draw into nothing.
  }, [kind, failure, resetToken]);

  // ── Size: CSS px; hidden keep-alive panes report zero and are skipped.
  useEffect(() => {
    const el = containerRef.current;
    if (!el) return undefined;
    const ro = new ResizeObserver(() => {
      const w = el.clientWidth;
      const h = el.clientHeight;
      engineRef.current?.resize(w, h);
      const c = cursorRef.current;
      if (c) {
        const dpr = window.devicePixelRatio || 1;
        c.width = Math.max(1, Math.round(w * dpr));
        c.height = Math.max(1, Math.round(h * dpr));
      }
      dirtyRef.current = true;
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // ── Crosshair layer: redrawn from the shared cursor and the measurement
  // cursors, never the series.
  const drawCursorRef = useRef<() => void>(() => {});
  drawCursorRef.current = () => {
    const c = cursorRef.current;
    const engine = engineRef.current;
    if (!c) return;
    const ctx = c.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, c.width, c.height);
    if (!engine) return;
    const layout = engine.getLayout();
    const { rect } = layout;
    if (rect.w <= 0) return;
    const len = signalSeries.length;
    const x = signalSeries.x;
    const dpr = window.devicePixelRatio || 1;
    const css = getComputedStyle(c);
    ctx.scale(dpr, dpr);
    ctx.save();
    ctx.beginPath();
    ctx.rect(rect.x, rect.y, rect.w, rect.h);
    ctx.clip();
    // GR-021: the replay playhead, under the measurement and hover cursors.
    const head = playheadX(playheadTime(signalSeries.sourceFile, replayStore.getSnapshot()), layout.xRange, rect);
    if (head !== null) {
      ctx.lineWidth = PLAYHEAD_WIDTH_PX;
      ctx.strokeStyle = css.getPropertyValue("--accent-primary");
      ctx.beginPath();
      ctx.moveTo(head, rect.y);
      ctx.lineTo(head, rect.y + rect.h);
      ctx.stroke();
    }
    drawMeasure(ctx, engine, layout, css);
    const { t, origin } = cursorStore.getSnapshot();
    const snap = plotStore.getSnapshot();
    const idx = t === null ? -1 : nearestIndex(x, len, t);
    const tx = idx < 0 ? NaN : (x[idx] as number);
    if (
      t === null ||
      (origin !== paneId && !snap.sharedCursor) ||
      idx < 0 ||
      tx < layout.xRange.min ||
      tx > layout.xRange.max
    ) {
      ctx.restore();
      return;
    }
    const px = rect.x + engine.dataToScreen({ x: tx, y: 0 }).x;
    ctx.lineWidth = 1;
    ctx.strokeStyle = css.getPropertyValue("--cursor-primary");
    ctx.setLineDash([4, 3]);
    ctx.beginPath();
    ctx.moveTo(Math.round(px) + 0.5, rect.y);
    ctx.lineTo(Math.round(px) + 0.5, rect.y + rect.h);
    ctx.stroke();
    ctx.setLineDash([]);
    const pointer = pointerRef.current;
    if (origin === paneId && pointer) {
      const py = Math.min(Math.max(pointer.y, rect.y), rect.y + rect.h);
      ctx.strokeStyle = css.getPropertyValue("--cursor-secondary");
      ctx.beginPath();
      ctx.moveTo(rect.x, Math.round(py) + 0.5);
      ctx.lineTo(rect.x + rect.w, Math.round(py) + 0.5);
      ctx.stroke();
    }
    const { colors, hidden } = snap;
    for (const s of signalsRef.current) {
      if (hidden.has(s.id)) continue;
      const v = signalSeries.column(s.id)?.[idx];
      if (v === undefined || !Number.isFinite(v)) continue;
      const p = engine.dataToScreen({ x: tx, y: v });
      ctx.beginPath();
      ctx.arc(rect.x + p.x, rect.y + p.y, 4, 0, Math.PI * 2);
      ctx.fillStyle = colors.get(s.id) ?? css.getPropertyValue("--info");
      ctx.fill();
      ctx.lineWidth = 1.5;
      ctx.strokeStyle = css.getPropertyValue("--text-on-plot");
      ctx.stroke();
    }
    ctx.restore();
  };

  /**
   * GR-015: the two measurement cursors as solid lines numbered 1 and 2, the
   * span between them shaded, and a ring on each visible signal at each
   * cursor. Drawn in every pane: the panes share one time axis (MG-001).
   */
  const drawMeasure = (
    ctx: CanvasRenderingContext2D,
    engine: ChartEngine,
    layout: ChartLayout,
    css: CSSStyleDeclaration,
  ): void => {
    const sigs = signalsRef.current;
    const readout = measureReadout(
      signalSeries.x,
      signalSeries.length,
      sigs.map((s) => signalSeries.column(s.id)),
      measureStore.getSnapshot(),
    );
    if (!readout) return;
    const { rect, xRange } = layout;
    const color = css.getPropertyValue("--accent-secondary");
    const toPx = (t: number) => rect.x + engine.dataToScreen({ x: t, y: 0 }).x;
    const cursors: [number, number | null, string][] = [[readout.t1, readout.i1, "1"]];
    if (readout.t2 !== null) cursors.push([readout.t2, readout.i2, "2"]);
    if (readout.t2 !== null) {
      const a = Math.max(rect.x, Math.min(toPx(readout.t1), toPx(readout.t2)));
      const b = Math.min(rect.x + rect.w, Math.max(toPx(readout.t1), toPx(readout.t2)));
      if (b > a) {
        ctx.globalAlpha = 0.12;
        ctx.fillStyle = color;
        ctx.fillRect(a, rect.y, b - a, rect.h);
        ctx.globalAlpha = 1;
      }
    }
    const { colors, hidden } = plotStore.getSnapshot();
    ctx.font = `600 ${TICK_FONT_PX}px var(--font-mono, monospace)`;
    for (const [t, , label] of cursors) {
      if (t < xRange.min || t > xRange.max) continue;
      const px = Math.round(toPx(t)) + 0.5;
      ctx.lineWidth = 1;
      ctx.strokeStyle = color;
      ctx.beginPath();
      ctx.moveTo(px, rect.y);
      ctx.lineTo(px, rect.y + rect.h);
      ctx.stroke();
      ctx.fillStyle = color;
      ctx.fillRect(px - 0.5, rect.y, 14, 14);
      ctx.fillStyle = css.getPropertyValue("--text-on-plot");
      ctx.fillText(label, px + 3.5, rect.y + 11);
      sigs.forEach((s, k) => {
        if (hidden.has(s.id)) return;
        const v = label === "1" ? readout.values[k]?.v1 : readout.values[k]?.v2;
        if (v === null || v === undefined) return;
        const p = engine.dataToScreen({ x: t, y: v });
        ctx.beginPath();
        ctx.arc(rect.x + p.x, rect.y + p.y, 4.5, 0, Math.PI * 2);
        ctx.lineWidth = 2;
        ctx.strokeStyle = colors.get(s.id) ?? color;
        ctx.stroke();
      });
    }
  };
  useEffect(() => cursorStore.subscribe(() => drawCursorRef.current()), []);
  useEffect(() => measureStore.subscribe(() => drawCursorRef.current()), []);
  // GR-021: a replay:position (playing or a seek) redraws the playhead at once.
  useEffect(() => replayStore.subscribe(() => drawCursorRef.current()), []);

  // ── The render loop. Depends on the engine identity only, never on the
  // viewport (LM-004): every input is read from a ref or a store each frame.
  useEffect(() => {
    // No frame callbacks while the pane is hidden (keep-alive view, other tab):
    // an idle loop would still wake the WebView 60 times a second.
    if (!active) return undefined;
    let raf = 0;
    let lastFrame = 0;
    let markerFill: string | null = null;
    let lastRevision = -1;
    let lastFit = -1;
    let lastView: Range | null = null;
    let lastLayout: ChartLayout | null = null;
    let budgetMs = FRAME_BUDGET_MS;
    // LM-005: the user's maximum frame rate caps this loop on fast displays.
    const gate = createFrameGate();
    const autoscaler = new WindowAutoscaler();
    // LM-003: windowed feed with push dedup and recorded skip reasons.
    const feed = new PaneFeed();

    const frame = (now: number) => {
      raf = requestAnimationFrame(frame);
      const engine = engineRef.current;
      if (!engine || !activeRef.current) return;
      if (now - lastFrame < budgetMs - 1) return;
      if (!gate.admit(now)) return;
      const snap = plotStore.getSnapshot();
      const sigs = signalsRef.current;
      const styleKey = `${sigs.length}:` + sigs
        .map((s) => `${s.id}=${snap.colors.get(s.id) ?? ""}${snap.hidden.has(s.id) ? "h" : ""}`)
        .join("|");
      const fitForced = plotStore.fitRequest !== lastFit;
      const step = feed.next(
        signalSeries,
        {
          ids: sigs.map((s) => s.id),
          series: () => sigs.map((s) => ({ color: snap.colors.get(s.id) ?? "", visible: !snap.hidden.has(s.id) })),
          styleKey,
          allHidden: sigs.length > 0 && sigs.every((s) => snap.hidden.has(s.id)),
          paused: snap.paused,
          pausedAt: plotStore.pausedAt,
          live: snap.live,
          windowS: snap.windowS,
          shared: plotStore.xRange,
          now,
        },
        engine,
      );
      const data = step.current;
      if (
        step.data === null &&
        !fitForced &&
        plotStore.revision === lastRevision &&
        !dirtyRef.current &&
        rangesEqual(step.view, lastView)
      ) {
        return; // nothing new to draw (LM-003)
      }
      lastFrame = now;
      lastView = step.view;
      const structural = step.structural;
      try {
        if (data === null) return;
        const len = data.length;
        const x = data.x;
        const xRange = step.view;
        let yRange: Range | null = null;
        if (snap.autoscale) {
          manualYRef.current = null;
          if (xRange !== null) {
            yRange = autoscaler.fit(
              x,
              data.ys,
              len,
              xRange,
              data.series.map((s) => s.visible),
              fitForced || structural,
              data.marks,
              snap.interpolation,
            );
          }
        } else {
          if (manualYRef.current === null) manualYRef.current = engine.getViewport().yRange;
          yRange = manualYRef.current;
        }
        lastFit = plotStore.fitRequest;
        lastRevision = plotStore.revision;
        dirtyRef.current = false;
        const viewport: Viewport = {
          xRange,
          yRange,
          yMode: snap.autoscale ? "window_auto" : "manual_locked",
          isLive: snap.live,
        };
        if (markerFill === null && containerRef.current) markerFill = plotBackground(containerRef.current);
        engine.setOptions({
          lineWidth: lineWidthSetting.getSnapshot(),
          markers: snap.markers,
          markerFill: markerFill ?? DEFAULT_MARKER_FILL,
          interpolation: snap.interpolation,
        });
        engine.update(step.data, viewport);
        const layout = engine.getLayout();
        // LM-002: rows inside the shown window (not the fed guard band) ×
        // the series drawn; the heavy budget halves the rate, never the data.
        const shownRows = xRange === null ? len : upperBound(x, len, xRange.max) - lowerBound(x, len, xRange.min);
        const shownSeries = data.series.reduce((n, st) => n + (st.visible ? 1 : 0), 0);
        budgetMs = shownRows * Math.max(1, shownSeries) >= HEAVY_POINTS ? HEAVY_BUDGET_MS : FRAME_BUDGET_MS;
        if (layout !== lastLayout) {
          // The axis layer redraws only when the viewport or size changed;
          // with nothing to plot it stays empty rather than inventing a 0..1 scale.
          lastLayout = layout;
          const { x: left, y: top } = layout.rect;
          setPlotOrigin((o) => (o.left === left && o.top === top ? o : { left, top }));
          if (axesRef.current) axesRef.current.innerHTML = step.rows > 0 && sigs.length > 0 ? axesSvg(layout) : "";
          drawCursorRef.current();
        }
      } catch (err) {
        console.error("[graph] render loop failed", err);
        if (engine.kind === "webgl2") setKind("canvas2d");
        else {
          // GR-008: the engine is disposed with the panel up; its log is kept.
          failedLogRef.current = failureLog(engine.kind, "render", err, engine);
          setFailure(err instanceof Error ? err.message : String(err));
        }
      }
    };
    raf = requestAnimationFrame(frame);
    return () => cancelAnimationFrame(raf);
  }, [kind, failure, resetToken, active]);

  // ── Interaction, in plot-rectangle coordinates (§6).
  useEffect(() => {
    const el = containerRef.current;
    if (!el) return undefined;
    const local = (e: { clientX: number; clientY: number }) => {
      const engine = engineRef.current;
      if (!engine) return null;
      const b = el.getBoundingClientRect();
      const { rect } = engine.getLayout();
      const px = e.clientX - b.left - rect.x;
      const py = e.clientY - b.top - rect.y;
      return { px, py, rect, engine, inside: px >= 0 && py >= 0 && px <= rect.w && py <= rect.h };
    };
    const dataBounds = (): Range | null => {
      const n = signalSeries.length;
      if (n === 0) return null;
      const x = signalSeries.x;
      const first = x[0] as number;
      return { min: first, max: Math.max(x[n - 1] as number, first + MIN_X_SPAN) };
    };
    const onWheel = (e: WheelEvent) => {
      const p = local(e);
      if (!p || !p.inside || p.rect.w <= 0 || p.rect.h <= 0) return;
      e.preventDefault();
      const k = e.deltaY < 0 ? ZOOM_IN : ZOOM_OUT;
      const vp = p.engine.getViewport();
      const mode = plotStore.getSnapshot().zoomMode;
      // ZM-002: zoom-in halts at the minimum span. There a notch is a no-op:
      // re-centring the clamped span would creep the window toward the pointer.
      // At 1 µs (ZM-004) the clamped span carries float error of ~1e-9 of itself.
      const atMin = (r: Range, min: number) => k < 1 && r.max - r.min <= min * (1 + 1e-6);
      if ((mode === "x" || mode === "xy") && vp.xRange && !atMin(vp.xRange, MIN_X_SPAN)) {
        const next = clampRange(zoomRange(vp.xRange, p.px / p.rect.w, k), dataBounds(), MIN_X_SPAN);
        // A no-op gesture applies nothing and keeps live follow (ZM-002).
        if (!rangesEqual(next, vp.xRange)) plotStore.setXRange(next);
      }
      if ((mode === "y" || mode === "xy") && vp.yRange && !atMin(vp.yRange, MIN_Y_SPAN)) {
        const next = clampRange(zoomRange(vp.yRange, 1 - p.py / p.rect.h, k), null, MIN_Y_SPAN);
        if (!rangesEqual(next, vp.yRange)) {
          // A Y zoom takes manual control of this pane's axis (AS-001).
          manualYRef.current = next;
          plotStore.setAutoscale(false);
          dirtyRef.current = true;
        }
      }
    };
    let drag: { startX: number; range: Range; w: number } | null = null;
    const onMove = (e: PointerEvent) => {
      if (!drag) return;
      const next = clampRange(
        panRange(drag.range, (e.clientX - drag.startX) / drag.w),
        dataBounds(),
        MIN_X_SPAN,
      );
      const cur = engineRef.current?.getViewport().xRange ?? null;
      if (!rangesEqual(next, cur)) plotStore.setXRange(next);
    };
    const onUp = () => {
      drag = null;
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
    };
    // GR-015: a left press sets cursor 1 where it lands; moving past a few
    // pixels sets cursor 2 at the pointer, kept where the button is released.
    // Times snap to the nearest row of the shared axis, like the hover cursor.
    let measure: { startX: number; t1: number; moved: boolean } | null = null;
    const snapAt = (e: PointerEvent): number | null => {
      const p = local(e);
      if (!p || signalSeries.length === 0) return null;
      const px = Math.min(Math.max(p.px, 0), p.rect.w);
      const t = p.engine.screenToData({ x: px, y: 0 }).x;
      const idx = nearestIndex(signalSeries.x, signalSeries.length, t);
      return idx < 0 ? null : (signalSeries.x[idx] as number);
    };
    const onMeasureMove = (e: PointerEvent) => {
      if (!measure) return;
      if (!measure.moved && Math.abs(e.clientX - measure.startX) < MEASURE_DRAG_PX) return;
      measure.moved = true;
      const t2 = snapAt(e);
      if (t2 !== null) measureStore.set(measure.t1, t2);
    };
    const stopMeasure = () => {
      measure = null;
      window.removeEventListener("pointermove", onMeasureMove);
      window.removeEventListener("pointerup", onMeasureUp);
    };
    const onMeasureUp = (e: PointerEvent) => {
      if (measure?.moved) onMeasureMove(e);
      stopMeasure();
    };
    const onDown = (e: PointerEvent) => {
      const pan = e.button === 1 || (e.button === 0 && e.shiftKey);
      if (!pan && e.button !== 0) return;
      const p = local(e);
      if (!p || !p.inside) return;
      if (pan) {
        // Middle-button or Shift+left drag pans (ZM-001); the middle button
        // must not start the browser's autoscroll.
        e.preventDefault();
        const range = p.engine.getViewport().xRange;
        if (!range) return;
        drag = { startX: e.clientX, range, w: Math.max(1, p.rect.w) };
        window.addEventListener("pointermove", onMove);
        window.addEventListener("pointerup", onUp);
        return;
      }
      const t1 = snapAt(e);
      if (t1 === null) return;
      measure = { startX: e.clientX, t1, moved: false };
      measureStore.set(t1, null);
      window.addEventListener("pointermove", onMeasureMove);
      window.addEventListener("pointerup", onMeasureUp);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || measureStore.getSnapshot().t1 === null) return;
      const target = e.target as HTMLElement | null;
      // Escape in a text field belongs to that field (e.g. clearing a search).
      if (target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.isContentEditable)) {
        return;
      }
      measureStore.clear();
    };
    // Hover (ZM-003): ~60 Hz throttle, per-frame coalescing, snapped-index dedup.
    const dedup = new SnapDedup();
    const hover = new HoverThrottle<PointerEvent>((ev) => {
      const p = local(ev);
      if (!p) return;
      pointerRef.current = { x: p.px + p.rect.x, y: p.py + p.rect.y };
      if (!p.inside) {
        dedup.reset();
        cursorStore.set(null, paneId);
        return;
      }
      const t = p.engine.screenToData({ x: p.px, y: p.py }).x;
      const idx = nearestIndex(signalSeries.x, signalSeries.length, t);
      if (!dedup.changed(idx, paneId)) {
        drawCursorRef.current(); // horizontal line follows the pointer
        return;
      }
      cursorStore.set(idx >= 0 ? (signalSeries.x[idx] as number) : null, paneId);
    });
    const onHover = (e: PointerEvent) => hover.push(e);
    const onLeave = () => {
      hover.cancel();
      dedup.reset();
      pointerRef.current = null;
      cursorStore.set(null, paneId);
    };
    const onDbl = () => {
      // The two presses of a double-click each set a lone cursor 1: drop it.
      if (measureStore.getSnapshot().t2 === null) measureStore.clear();
      plotStore.fitAll();
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    el.addEventListener("pointerdown", onDown);
    el.addEventListener("pointermove", onHover);
    el.addEventListener("pointerleave", onLeave);
    el.addEventListener("dblclick", onDbl);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onKey);
      stopMeasure();
      el.removeEventListener("wheel", onWheel);
      el.removeEventListener("pointerdown", onDown);
      el.removeEventListener("pointermove", onHover);
      el.removeEventListener("pointerleave", onLeave);
      el.removeEventListener("dblclick", onDbl);
      onUp();
      hover.cancel();
    };
  }, [paneId]);

  const copyLogs = () => {
    const engine = engineRef.current;
    const text = failedLogRef.current ?? (engine ? diagnosticsText(engine.getDiagnostics()) : `renderer failed: ${failure ?? ""}`);
    void navigator.clipboard?.writeText(text).catch(() => {});
  };

  const layer = { position: "absolute", inset: 0, width: "100%", height: "100%" } as const;
  return (
    <Box
      ref={containerRef}
      data-testid={testId}
      data-renderer={kind}
      data-samples={samples}
      onDragOver={(e) => {
        if (!e.dataTransfer.types.includes(SIGNAL_DRAG_TYPE)) return;
        e.preventDefault();
        // MG-005: a plotted-list row moves its signal here; a catalog row copies.
        e.dataTransfer.dropEffect = dropEffectFor(e.dataTransfer.effectAllowed);
        setDragOver(true);
      }}
      onDragLeave={() => setDragOver(false)}
      onDrop={(e) => {
        setDragOver(false);
        const raw = e.dataTransfer.getData(SIGNAL_DRAG_TYPE);
        if (!raw) return;
        e.preventDefault();
        try {
          plotStore.assign(paneId, JSON.parse(raw) as PlotSignal);
        } catch {
          // Not a signal payload: ignore the drop.
        }
      }}
      sx={{
        flex: 1,
        minHeight: 0,
        position: "relative",
        overflow: "hidden",
        border: "1px solid var(--border)",
        bgcolor: dragOver ? "var(--fill-subtle)" : "var(--surface-canvas)",
        touchAction: "none",
        userSelect: "none",
      }}
    >
      <canvas key={`${kind}-${resetToken}`} ref={canvasRef} style={layer} data-testid={`${testId}-canvas`} />
      <svg ref={axesRef} style={{ ...layer, pointerEvents: "none" }} data-testid={`${testId}-axes`} />
      <canvas ref={cursorRef} style={{ ...layer, pointerEvents: "none" }} />
      {signals.length === 0 ? (
        <EmptyState inset text="Drag signals here to plot" testId={emptyTestId} />
      ) : samples === 0 ? (
        <EmptyState
          inset
          text="No samples yet — capture or replay traffic that carries these events"
          testId={`${testId}-waiting`}
        />
      ) : null}
      {signals.length > 0 && samples > 0 ? (
        <MeasureReadout signals={signals} left={plotOrigin.left} top={plotOrigin.top} testId={`${testId}-measure`} />
      ) : null}
      {paused ? (
        <Box
          data-testid={`${testId}-paused-rule`}
          sx={{
            position: "absolute",
            top: 0,
            left: 0,
            right: 0,
            height: "2px",
            backgroundColor: "var(--warning)",
            pointerEvents: "none",
          }}
        />
      ) : null}
      {paused && signals.length > 0 && samples > 0 ? (
        <Chip
          size="small"
          variant="outlined"
          label="Paused"
          data-testid={`${testId}-paused-tag`}
          sx={{
            position: "absolute",
            left: plotOrigin.left + 8,
            top: plotOrigin.top + 2,
            height: 16,
            fontSize: 11,
            pointerEvents: "none",
            color: "var(--warning)",
            borderColor: "var(--warning)",
            backgroundColor: "var(--surface-raised-2)",
            "& .MuiChip-label": { px: "6px" },
          }}
        />
      ) : null}
      {hint !== null ? (
        <Typography
          data-testid={`${testId}-hint`}
          sx={{ position: "absolute", right: 12, top: 8, fontSize: 12, color: "var(--warning)" }}
        >
          {hint}
        </Typography>
      ) : null}
      {/* GR-008: the recovery panel — retry, switch engine, copy logs. */}
      {failure !== null ? (
        <Stack
          data-testid={`${testId}-error`}
          spacing={1}
          alignItems="center"
          justifyContent="center"
          sx={{ position: "absolute", inset: 0, bgcolor: "var(--surface-canvas)" }}
        >
          <Typography sx={{ fontSize: 13 }}>The chart renderer failed: {failure}</Typography>
          <Stack direction="row" spacing={1}>
            <Button
              size="small"
              variant="outlined"
              data-testid={`${testId}-retry`}
              onClick={() => {
                failedLogRef.current = null;
                setFailure(null);
              }}
            >
              Retry
            </Button>
            <Button
              size="small"
              variant="outlined"
              data-testid={`${testId}-switch`}
              onClick={() => {
                failedLogRef.current = null;
                setFailure(null);
                setKind(kind === "webgl2" ? "canvas2d" : "webgl2");
              }}
            >
              Switch engine
            </Button>
            <Button size="small" variant="outlined" data-testid={`${testId}-copy-logs`} onClick={copyLogs}>
              Copy logs
            </Button>
          </Stack>
        </Stack>
      ) : null}
    </Box>
  );
}
