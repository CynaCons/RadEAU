/**
 * The measurement readout (GR-016): the time of both cursors, their
 * difference, and each plotted signal's value at both cursors with the
 * difference, for the signals of one pane; a value with a compu scale
 * text shows it beside the number (GR-024). Re-renders only on a measurement
 * change or the series store's 10 Hz publish, never per frame (MG-003).
 */
import { Box } from "@mui/material";
import { useSyncExternalStore, type ReactNode } from "react";
import { signalSeries, type PlotSignal } from "../runtime/signalSeries";
import { formatDelta, formatTime, formatValue, measureReadout, measureStore } from "./measure";
import { catalogStore } from "../runtime/catalogStore";
import { plotStore } from "./plotState";
import { formatLabelled, valueTableOf } from "./valueLabels";

interface Props {
  signals: readonly PlotSignal[];
  /** Left edge of the plot rectangle in CSS px, so the box sits inside it. */
  left: number;
  top: number;
  testId: string;
}

/**
 * GR-024: the box sizes to its content. A grid gives every value column its
 * full width (`max-content`, wrapping at spaces only when the pane is too
 * narrow) and lets the name column give way first with an ellipsis, so a
 * long name or a compu scale label never pushes values out of sight.
 */
const cell = { px: 0.75, py: 0.1, whiteSpace: "nowrap", textAlign: "right" } as const;
const valueCell = { ...cell, whiteSpace: "normal", overflowWrap: "anywhere" } as const;

/** A compu scale text may also break after `_` (`EIGHTEEN_TRACKS_CONFIRMED`), not only at spaces. */
function breakable(text: string): ReactNode {
  const parts = text.split("_");
  return parts.length === 1 ? text : parts.map((p, i) => (i < parts.length - 1 ? [p, "_", <wbr key={i} />] : p));
}

export function MeasureReadout({ signals, left, top, testId }: Props) {
  const state = useSyncExternalStore(measureStore.subscribe, measureStore.getSnapshot);
  useSyncExternalStore(signalSeries.subscribe, signalSeries.getPublishVersion);
  const plot = useSyncExternalStore(plotStore.subscribe, plotStore.getSnapshot);
  const catalog = useSyncExternalStore(catalogStore.subscribe, catalogStore.getSnapshot);
  const shown = signals.filter((s) => !plot.hidden.has(s.id));
  const r = measureReadout(
    signalSeries.x,
    signalSeries.length,
    shown.map((s) => signalSeries.column(s.id)),
    state,
  );
  if (!r || shown.length === 0) return null;
  const two = r.t2 !== null;
  const withUnit = (text: string, v: number | null | undefined, unit: string) =>
    v != null && unit ? `${text}\u00a0${unit}` : text;
  return (
    <Box
      data-testid={testId}
      data-t1={r.t1}
      data-t2={r.t2 ?? ""}
      data-dt={r.dt ?? ""}
      sx={{
        position: "absolute",
        left: left + 8,
        top: top + 20,
        width: "max-content",
        maxWidth: `calc(100% - ${left + 16}px)`,
        maxHeight: `calc(100% - ${top + 28}px)`,
        overflow: "hidden",
        pointerEvents: "none",
        bgcolor: "var(--surface-raised)",
        border: "1px solid var(--border)",
        borderLeft: "2px solid var(--accent-secondary)",
        fontFamily: "var(--font-mono)",
        fontSize: 11,
        color: "var(--text-primary)",
        opacity: 0.94,
        px: 0.5,
        py: 0.25,
      }}
    >
      <Box
        data-testid={`${testId}-grid`}
        sx={{
          display: "grid",
          gridTemplateColumns: `minmax(8ch, max-content) repeat(${two ? 3 : 1}, minmax(min-content, max-content))`,
          alignItems: "baseline",
        }}
      >
        <Box sx={{ ...cell, textAlign: "left", color: "var(--text-secondary)" }}>t</Box>
        <Box sx={cell} data-testid={`${testId}-t1`}>
          1 · {formatTime(r.t1)}
        </Box>
        {two ? (
          <>
            <Box sx={cell} data-testid={`${testId}-t2`}>
              2 · {formatTime(r.t2)}
            </Box>
            <Box sx={{ ...cell, color: "var(--accent-secondary)" }} data-testid={`${testId}-dt`}>
              Δt {formatDelta(r.dt as number)}
            </Box>
          </>
        ) : null}
        {shown.map((s, k) => {
          const v = r.values[k];
          const vt = valueTableOf(catalog.services, s);
          return (
            <Box key={s.id} sx={{ display: "contents" }} data-testid={`${testId}-row`} data-signal={s.id}>
              <Box
                sx={{ ...cell, textAlign: "left", minWidth: 0, overflow: "hidden", textOverflow: "ellipsis" }}
                title={s.name}
              >
                <Box
                  component="span"
                  sx={{ display: "inline-block", width: 7, height: 7, mr: 0.75, bgcolor: plot.colors.get(s.id) }}
                />
                {s.name}
              </Box>
              <Box sx={valueCell} data-testid={`${testId}-v1`}>
                {breakable(withUnit(formatLabelled(vt, v?.v1 ?? null), v?.v1, s.unit))}
              </Box>
              {two ? (
                <>
                  <Box sx={valueCell} data-testid={`${testId}-v2`}>
                    {breakable(withUnit(formatLabelled(vt, v?.v2 ?? null), v?.v2, s.unit))}
                  </Box>
                  <Box sx={valueCell} data-testid={`${testId}-dv`}>
                    {withUnit(`Δ ${formatValue(v?.dv ?? null, true)}`, v?.dv, s.unit)}
                  </Box>
                </>
              ) : null}
            </Box>
          );
        })}
      </Box>
      <Box sx={{ color: "var(--text-tertiary)", fontSize: 10, px: 0.75, pt: 0.25 }}>
        {two ? "Esc clears" : "Drag to set cursor 2 · Esc clears"}
      </Box>
    </Box>
  );
}
