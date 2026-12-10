/**
 * One thin spectrum mount (SRS_graphing §9, FF-001/FF-005): the same chart
 * stack as the time panes — the engine handle with its fallback, the SVG
 * axis layer and a cursor layer — drawing X in Hz and Y in dB from the one
 * shared result object. It computes nothing: the FFT tab and the
 * picture-in-picture panel both mount this and redraw when the result's
 * sequence number moves.
 */
import { Box, Typography } from "@mui/material";
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { EmptyState } from "../components/EmptyState";
import { axesSvg } from "./axes";
import { resolveRenderer, type RendererPref } from "./ChartPane";
import { Canvas2DEngine } from "./engine/canvas2d";
import type { ChartEngine, RendererKind } from "./engine/types";
import { WebGL2Engine } from "./engine/webgl2";
import { spectrumCursor, spectrumStore, type SpectrumResult } from "./fft";
import { plotStore } from "./plotState";

/** Spectrum strokes are thinner than time series (SRS_visual_ui §5.1). */
const SPECTRUM_LINE_PX = 1.5;

export function formatHz(f: number): string {
  const a = Math.abs(f);
  if (a >= 1000) return f.toFixed(0);
  if (a >= 100) return f.toFixed(1);
  if (a >= 1) return f.toFixed(2);
  return f.toPrecision(3);
}

export function formatDb(v: number): string {
  return v.toFixed(1);
}

/** The series with the highest magnitude at a bin, for the cursor chip. */
export function strongestAt(r: SpectrumResult, bin: number): { id: string; db: number } | null {
  let best: { id: string; db: number } | null = null;
  for (const s of r.series) {
    const v = s.db[bin];
    if (v === undefined) continue;
    if (best === null || v > best.db) best = { id: s.id, db: v };
  }
  return best;
}

function CursorChip(props: { testId: string }) {
  const bin = useSyncExternalStore(spectrumCursor.subscribe, spectrumCursor.getSnapshot);
  const r = useSyncExternalStore(spectrumStore.subscribe, spectrumStore.getSnapshot);
  if (bin === null || r === null) return null;
  const f = r.freqs[bin];
  const hit = strongestAt(r, bin);
  if (f === undefined || hit === null) return null;
  return (
    <Typography
      data-testid={`${props.testId}-chip`}
      sx={{
        position: "absolute",
        top: 8,
        right: 8,
        px: "6px",
        py: "1px",
        fontSize: 11,
        fontFamily: "var(--font-mono)",
        fontVariantNumeric: "tabular-nums",
        color: "var(--text-primary)",
        bgcolor: "var(--surface-raised-2)",
        border: "1px solid var(--border)",
        borderRadius: 1,
        pointerEvents: "none",
      }}
    >
      {`${formatHz(f)} Hz · ${formatDb(hit.db)} dB`}
    </Typography>
  );
}

export function SpectrumChart(props: { rendererPref: RendererPref; testId: string }) {
  const { rendererPref, testId } = props;
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const axesRef = useRef<SVGSVGElement | null>(null);
  const cursorRef = useRef<HTMLCanvasElement | null>(null);
  const engineRef = useRef<ChartEngine | null>(null);
  const [kind, setKind] = useState<RendererKind>(() => resolveRenderer(rendererPref));
  const [failure, setFailure] = useState<string | null>(null);
  const result = useSyncExternalStore(spectrumStore.subscribe, spectrumStore.getSnapshot);
  const plot = useSyncExternalStore(plotStore.subscribe, plotStore.getSnapshot);

  useEffect(() => {
    setKind(resolveRenderer(rendererPref));
    setFailure(null);
  }, [rendererPref]);

  // Draws the cursor layer: a dashed line at the bin and a dot per series.
  const drawCursorRef = useRef<() => void>(() => {});
  drawCursorRef.current = () => {
    const c = cursorRef.current;
    const ctx = c?.getContext("2d");
    if (!c || !ctx) return;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, c.width, c.height);
    const engine = engineRef.current;
    const r = spectrumStore.getSnapshot();
    const bin = spectrumCursor.getSnapshot();
    if (!engine || !r || bin === null) return;
    const f = r.freqs[bin];
    if (f === undefined) return;
    const { rect } = engine.getLayout();
    const dpr = window.devicePixelRatio || 1;
    const css = getComputedStyle(c);
    ctx.scale(dpr, dpr);
    ctx.save();
    ctx.beginPath();
    ctx.rect(rect.x, rect.y, rect.w, rect.h);
    ctx.clip();
    const px = Math.round(rect.x + engine.dataToScreen({ x: f, y: 0 }).x) + 0.5;
    ctx.lineWidth = 1;
    ctx.strokeStyle = css.getPropertyValue("--cursor-primary");
    ctx.setLineDash([4, 3]);
    ctx.beginPath();
    ctx.moveTo(px, rect.y);
    ctx.lineTo(px, rect.y + rect.h);
    ctx.stroke();
    ctx.setLineDash([]);
    const colors = plotStore.getSnapshot().colors;
    for (const s of r.series) {
      const v = s.db[bin];
      if (v === undefined) continue;
      const p = engine.dataToScreen({ x: f, y: v });
      ctx.beginPath();
      ctx.arc(rect.x + p.x, rect.y + p.y, 3.5, 0, Math.PI * 2);
      ctx.fillStyle = colors.get(s.id) ?? css.getPropertyValue("--info");
      ctx.fill();
      ctx.lineWidth = 1.5;
      ctx.strokeStyle = css.getPropertyValue("--text-on-plot");
      ctx.stroke();
    }
    ctx.restore();
  };

  // Uploads the shared result; viewport and layout come from it alone.
  const lastSeq = useRef(-1);
  const drawRef = useRef<(force: boolean) => void>(() => {});
  drawRef.current = (force: boolean) => {
    const engine = engineRef.current;
    if (!engine) return;
    const r = spectrumStore.getSnapshot();
    const colors = plotStore.getSnapshot().colors;
    try {
      engine.setOptions({ lineWidth: SPECTRUM_LINE_PX, markers: false });
      if (r === null) {
        lastSeq.current = -1;
        engine.update({ x: [], ys: [], length: 0, series: [], dirty: true }, null);
        if (axesRef.current) axesRef.current.innerHTML = "";
      } else {
        const fresh = force || r.seq !== lastSeq.current;
        lastSeq.current = r.seq;
        engine.update(
          fresh
            ? {
                x: r.freqs,
                length: r.freqs.length,
                ys: r.series.map((s) => s.db),
                series: r.series.map((s) => ({ color: colors.get(s.id) ?? "", visible: true })),
                dirty: true,
              }
            : null,
          { xRange: { min: 0, max: r.fs / 2 }, yRange: r.yRange, yMode: "manual_locked", isLive: false },
        );
        if (axesRef.current) axesRef.current.innerHTML = axesSvg(engine.getLayout());
      }
      drawCursorRef.current();
    } catch (err) {
      console.error("[graph] spectrum draw failed", err);
      if (engine.kind === "webgl2") setKind("canvas2d");
      else setFailure(err instanceof Error ? err.message : String(err));
    }
  };

  // Engine mount, with the time panes' fallback to Canvas2D (GR-003).
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || failure !== null) return undefined;
    let engine: ChartEngine;
    try {
      engine =
        kind === "webgl2"
          ? new WebGL2Engine(canvas, {
              onUnavailable: (reason) => {
                console.warn(`[graph] spectrum webgl2 unavailable: ${reason}; falling back to canvas2d`);
                setKind("canvas2d");
              },
            })
          : new Canvas2DEngine(canvas);
    } catch (err) {
      if (kind === "webgl2") setKind("canvas2d");
      else setFailure(err instanceof Error ? err.message : String(err));
      return undefined;
    }
    engineRef.current = engine;
    const el = containerRef.current;
    if (el) engine.resize(el.clientWidth, el.clientHeight);
    drawRef.current(true);
    return () => {
      engine.dispose();
      if (engineRef.current === engine) engineRef.current = null;
    };
  }, [kind, failure]);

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
      drawRef.current(true);
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // Redraw on a new result and on a colour change; the timer lives in the store.
  useEffect(() => drawRef.current(false), [result]);
  useEffect(() => drawRef.current(true), [plot.colors]);
  useEffect(() => spectrumCursor.subscribe(() => drawCursorRef.current()), []);

  // Hover: the nearest bin, shared with the other mount and the signal rows.
  useEffect(() => {
    const el = containerRef.current;
    if (!el) return undefined;
    const onMove = (e: PointerEvent) => {
      const engine = engineRef.current;
      const r = spectrumStore.getSnapshot();
      if (!engine || !r) return;
      const b = el.getBoundingClientRect();
      const { rect } = engine.getLayout();
      const px = e.clientX - b.left - rect.x;
      const py = e.clientY - b.top - rect.y;
      if (px < 0 || py < 0 || px > rect.w || py > rect.h) {
        spectrumCursor.set(null);
        return;
      }
      const f = engine.screenToData({ x: px, y: py }).x;
      const bin = Math.min(r.freqs.length - 1, Math.max(0, Math.round(f / r.resolution)));
      spectrumCursor.set(bin);
    };
    const onLeave = () => spectrumCursor.set(null);
    el.addEventListener("pointermove", onMove);
    el.addEventListener("pointerleave", onLeave);
    return () => {
      el.removeEventListener("pointermove", onMove);
      el.removeEventListener("pointerleave", onLeave);
    };
  }, []);

  const enabled = plot.spectrum.size;
  const layer = { position: "absolute", inset: 0, width: "100%", height: "100%" } as const;
  return (
    <Box
      ref={containerRef}
      data-testid={testId}
      data-renderer={kind}
      data-seq={result?.seq ?? 0}
      sx={{
        flex: 1,
        minHeight: 0,
        minWidth: 0,
        position: "relative",
        overflow: "hidden",
        border: "1px solid var(--border)",
        bgcolor: "var(--surface-canvas)",
        userSelect: "none",
      }}
    >
      <canvas key={kind} ref={canvasRef} style={layer} data-testid={`${testId}-canvas`} />
      <svg ref={axesRef} style={{ ...layer, pointerEvents: "none" }} data-testid={`${testId}-axes`} />
      <canvas ref={cursorRef} style={{ ...layer, pointerEvents: "none" }} />
      {enabled === 0 ? (
        <EmptyState inset text="Turn on a signal's spectrum toggle in the legend" testId={`${testId}-empty`} />
      ) : result === null ? (
        <EmptyState
          inset
          text="No spectrum yet — capture or replay traffic that carries these events"
          testId={`${testId}-waiting`}
        />
      ) : null}
      <CursorChip testId={testId} />
      {failure !== null ? (
        <Box
          data-testid={`${testId}-error`}
          sx={{ position: "absolute", inset: 0, display: "flex", alignItems: "center", justifyContent: "center" }}
        >
          <Typography sx={{ fontSize: 13 }}>The chart renderer failed: {failure}</Typography>
        </Box>
      ) : null}
    </Box>
  );
}
