/**
 * NV-003: one PTP history chart (offset to the grandmaster, or rate ratio)
 * on the standard chart stack: the same engine handle with its Canvas2D
 * fallback (GR-003) and the same SVG axis layer as the time panes, fed one
 * aligned block per poll. Markers sit on each clock's own measurements.
 */
import { Box, Stack, Typography } from "@mui/material";
import { useEffect, useRef, useState } from "react";
import { EmptyState } from "../components/EmptyState";
import { axesSvg } from "../graph/axes";
import { resolveRenderer, type RendererPref } from "../graph/ChartPane";
import { Canvas2DEngine } from "../graph/engine/canvas2d";
import type { ChartEngine, RendererKind } from "../graph/engine/types";
import { WebGL2Engine } from "../graph/engine/webgl2";
import { SERIES_PALETTE } from "../graph/plotState";
import type { PtpChartBlock } from "../runtime/ptpStateStore";

/** History strokes are thinner than signal plots (SRS_visual_ui §5.1). */
const LINE_PX = 1.5;

export function ptpSeriesColor(index: number): string {
  return SERIES_PALETTE[index % SERIES_PALETTE.length] ?? "";
}

export function PtpChart(props: {
  readonly block: PtpChartBlock;
  readonly labels: readonly string[];
  readonly title: string;
  readonly emptyText: string;
  readonly testId: string;
  readonly rendererPref?: RendererPref;
}) {
  const { block, labels, title, emptyText, testId } = props;
  const rendererPref = props.rendererPref ?? "auto";
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const axesRef = useRef<SVGSVGElement | null>(null);
  const engineRef = useRef<ChartEngine | null>(null);
  const blockRef = useRef(block);
  blockRef.current = block;
  const [kind, setKind] = useState<RendererKind>(() => resolveRenderer(rendererPref));
  const [failure, setFailure] = useState<string | null>(null);

  const drawRef = useRef<() => void>(() => {});
  drawRef.current = () => {
    const engine = engineRef.current;
    if (!engine) return;
    const b = blockRef.current;
    try {
      engine.setOptions({ lineWidth: LINE_PX, markers: true });
      engine.update(
        {
          x: b.x,
          ys: b.ys,
          marks: b.marks,
          length: b.length,
          series: b.ys.map((_, i) => ({ color: ptpSeriesColor(i), visible: true })),
          dirty: true,
        },
        { xRange: b.xRange, yRange: null, yMode: "window_auto", isLive: false },
      );
      if (axesRef.current) axesRef.current.innerHTML = b.length > 0 ? axesSvg(engine.getLayout()) : "";
    } catch (err) {
      console.error("[graph] PTP chart draw failed", err);
      if (engine.kind === "webgl2") setKind("canvas2d");
      else setFailure(err instanceof Error ? err.message : String(err));
    }
  };

  // Engine mount with the time panes' fallback to Canvas2D (GR-003).
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || failure !== null) return undefined;
    let engine: ChartEngine;
    try {
      engine =
        kind === "webgl2"
          ? new WebGL2Engine(canvas, {
              onUnavailable: (reason) => {
                console.warn(`[graph] PTP chart webgl2 unavailable: ${reason}; falling back to canvas2d`);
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
    drawRef.current();
    return () => {
      engine.dispose();
      if (engineRef.current === engine) engineRef.current = null;
    };
  }, [kind, failure]);

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return undefined;
    const ro = new ResizeObserver(() => {
      engineRef.current?.resize(el.clientWidth, el.clientHeight);
      drawRef.current();
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  useEffect(() => drawRef.current(), [block]);

  const layer = { position: "absolute", inset: 0, width: "100%", height: "100%" } as const;
  return (
    <Stack spacing={0.75} sx={{ flex: 1, minWidth: 280 }} data-testid={testId}>
      <Stack direction="row" spacing={1.5} alignItems="center" flexWrap="wrap" useFlexGap>
        <Typography sx={{ fontSize: 13, fontWeight: 500 }}>{title}</Typography>
        {labels.map((label, i) => (
          <Stack key={label} direction="row" spacing={0.5} alignItems="center" data-testid={`${testId}-legend-${label}`}>
            <Box component="span" sx={{ width: 10, height: 2, bgcolor: ptpSeriesColor(i) }} />
            <Typography sx={{ fontSize: 12, color: "text.secondary" }}>{label}</Typography>
          </Stack>
        ))}
      </Stack>
      <Box
        ref={containerRef}
        data-renderer={kind}
        data-points={block.length}
        sx={{
          height: 300,
          position: "relative",
          overflow: "hidden",
          border: "1px solid var(--border)",
          bgcolor: "var(--surface-canvas)",
          userSelect: "none",
        }}
      >
        <canvas key={kind} ref={canvasRef} style={layer} data-testid={`${testId}-canvas`} />
        <svg ref={axesRef} style={{ ...layer, pointerEvents: "none" }} data-testid={`${testId}-axes`} />
        {block.length === 0 ? <EmptyState inset text={emptyText} testId={`${testId}-empty`} /> : null}
        {failure !== null ? (
          <Box
            data-testid={`${testId}-error`}
            sx={{ position: "absolute", inset: 0, display: "flex", alignItems: "center", justifyContent: "center" }}
          >
            <Typography sx={{ fontSize: 13 }}>The chart renderer failed: {failure}</Typography>
          </Box>
        ) : null}
      </Box>
    </Stack>
  );
}
