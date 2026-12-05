/**
 * The measurement readout (GR-016): the time of both cursors, their
 * difference, and each plotted signal's value at both cursors with the
 * difference, for the signals of one pane. Re-renders only on a measurement
 * change or the series store's 10 Hz publish, never per frame (MG-003).
 */
import { Box } from "@mui/material";
import { useSyncExternalStore } from "react";
import { signalSeries, type PlotSignal } from "../runtime/signalSeries";
import { formatDelta, formatTime, formatValue, measureReadout, measureStore } from "./measure";
import { plotStore } from "./plotState";

interface Props {
  signals: readonly PlotSignal[];
  /** Left edge of the plot rectangle in CSS px, so the box sits inside it. */
  left: number;
  top: number;
  testId: string;
}

const cell = { px: 0.75, py: 0.1, whiteSpace: "nowrap", textAlign: "right" } as const;

export function MeasureReadout({ signals, left, top, testId }: Props) {
  const state = useSyncExternalStore(measureStore.subscribe, measureStore.getSnapshot);
  useSyncExternalStore(signalSeries.subscribe, signalSeries.getPublishVersion);
  const plot = useSyncExternalStore(plotStore.subscribe, plotStore.getSnapshot);
  const shown = signals.filter((s) => !plot.hidden.has(s.id));
  const r = measureReadout(
    signalSeries.x,
    signalSeries.length,
    shown.map((s) => signalSeries.column(s.id)),
    state,
  );
  if (!r || shown.length === 0) return null;
  const two = r.t2 !== null;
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
        maxWidth: `calc(100% - ${left + 24}px)`,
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
      <Box component="table" sx={{ borderCollapse: "collapse" }}>
        <thead>
          <tr>
            <Box component="th" sx={{ ...cell, textAlign: "left", color: "var(--text-secondary)" }}>
              t
            </Box>
            <Box component="th" sx={cell} data-testid={`${testId}-t1`}>
              1 · {formatTime(r.t1)}
            </Box>
            {two ? (
              <>
                <Box component="th" sx={cell} data-testid={`${testId}-t2`}>
                  2 · {formatTime(r.t2)}
                </Box>
                <Box component="th" sx={{ ...cell, color: "var(--accent-secondary)" }} data-testid={`${testId}-dt`}>
                  Δt {formatDelta(r.dt as number)}
                </Box>
              </>
            ) : null}
          </tr>
        </thead>
        <tbody>
          {shown.map((s, k) => {
            const v = r.values[k];
            const unit = s.unit ? ` ${s.unit}` : "";
            return (
              <tr key={s.id} data-testid={`${testId}-row`} data-signal={s.id}>
                <Box
                  component="td"
                  sx={{ ...cell, textAlign: "left", maxWidth: 200, overflow: "hidden", textOverflow: "ellipsis" }}
                  title={s.name}
                >
                  <Box
                    component="span"
                    sx={{ display: "inline-block", width: 7, height: 7, mr: 0.75, bgcolor: plot.colors.get(s.id) }}
                  />
                  {s.name}
                </Box>
                <Box component="td" sx={cell} data-testid={`${testId}-v1`}>
                  {formatValue(v?.v1 ?? null)}
                  {v?.v1 != null ? unit : ""}
                </Box>
                {two ? (
                  <>
                    <Box component="td" sx={cell} data-testid={`${testId}-v2`}>
                      {formatValue(v?.v2 ?? null)}
                      {v?.v2 != null ? unit : ""}
                    </Box>
                    <Box component="td" sx={cell} data-testid={`${testId}-dv`}>
                      Δ {formatValue(v?.dv ?? null, true)}
                      {v?.dv != null ? unit : ""}
                    </Box>
                  </>
                ) : null}
              </tr>
            );
          })}
        </tbody>
      </Box>
      <Box sx={{ color: "var(--text-tertiary)", fontSize: 10, px: 0.75, pt: 0.25 }}>
        {two ? "Esc clears" : "Drag to set cursor 2 · Esc clears"}
      </Box>
    </Box>
  );
}
