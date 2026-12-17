/**
 * The compu scale panel (GR-026): every entry of a signal's compu scale in a
 * popover that stays open while the pointer moves into it, scrolls, wraps long
 * texts and filters by typed words. The rows the signal's live value and the
 * cursor value land on are marked, and the live one is scrolled into view when
 * the panel opens. It replaces the hover list of GR-024, which was cut at 24
 * lines, could not be scrolled and closed as soon as the pointer left the name.
 */
import SearchIcon from "@mui/icons-material/Search";
import { Box, InputAdornment, Popover, TextField, Typography } from "@mui/material";
import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { signalSeries, type PlotSignal } from "../runtime/signalSeries";
import { formatValue } from "./measure";
import { cursorStore } from "./plotState";
import { nearestIndex } from "./viewport";
import { filterValueTableRows, rowKeysFor, valueTableRows, type ValueTable } from "./valueLabels";

/** Rows drawn at once; a longer filtered list says how many more there are. */
export const COMPU_PANEL_MAX_ROWS = 2000;

interface Props {
  anchor: HTMLElement | null;
  onClose: () => void;
  /** The signal, for its name and (when plotted) its live and cursor values. */
  signal: Pick<PlotSignal, "id" | "name" | "unit" | "serviceName" | "eventName">;
  table: ValueTable;
  testId: string;
}

const cell = { px: 1, py: 0.25, verticalAlign: "top" } as const;

export function CompuScalePanel({ anchor, onClose, signal, table, testId }: Props) {
  const open = anchor !== null;
  const [query, setQuery] = useState("");
  useSyncExternalStore(signalSeries.subscribe, signalSeries.getPublishVersion);
  const { t } = useSyncExternalStore(cursorStore.subscribe, cursorStore.getSnapshot);
  const rows = useMemo(() => valueTableRows(table), [table]);
  const shown = useMemo(() => filterValueTableRows(rows, query), [rows, query]);
  const live = signalSeries.lastValue(signal.id);
  const idx = t === null ? -1 : nearestIndex(signalSeries.x, signalSeries.length, t);
  const cursor = idx >= 0 ? (signalSeries.column(signal.id)?.[idx] ?? null) : null;
  const liveKeys = rowKeysFor(table, live);
  const cursorKeys = rowKeysFor(table, cursor);
  const listRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) setQuery("");
  }, [open]);
  // Opening scrolls the live value's row into view, once.
  const firstLive = [...liveKeys][0] ?? null;
  useEffect(() => {
    if (!open || firstLive === null) return;
    const id = requestAnimationFrame(() => {
      listRef.current
        ?.querySelector<HTMLElement>(`[data-row="${firstLive}"]`)
        ?.scrollIntoView?.({ block: "center" });
    });
    return () => cancelAnimationFrame(id);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- only on open
  }, [open]);

  return (
    <Popover
      open={open}
      anchorEl={anchor}
      onClose={onClose}
      anchorOrigin={{ vertical: "bottom", horizontal: "left" }}
      transformOrigin={{ vertical: "top", horizontal: "left" }}
      slotProps={{
        paper: {
          "data-testid": testId,
          sx: {
            width: "min(640px, 90vw)",
            maxHeight: "70vh",
            display: "flex",
            flexDirection: "column",
            border: "1px solid var(--border)",
          },
        } as object,
      }}
    >
      <Box sx={{ px: 1.5, pt: 1, pb: 0.75, borderBottom: "1px solid var(--border)" }}>
        <Typography sx={{ fontSize: 13, fontWeight: 700, overflowWrap: "anywhere" }}>
          Compu scale · {signal.name}
        </Typography>
        <Typography sx={{ fontSize: 11, color: "text.secondary", overflowWrap: "anywhere" }}>
          {signal.serviceName} · {signal.eventName} · {rows.length} {rows.length === 1 ? "entry" : "entries"}
          {table.factor !== 1 || table.offset !== 0
            ? ` · physical = raw × ${formatValue(table.factor)} ${table.offset < 0 ? "−" : "+"} ${formatValue(Math.abs(table.offset))}`
            : ""}
        </Typography>
        <TextField
          size="small"
          fullWidth
          autoFocus
          placeholder="Filter by text or value"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            // Escape empties the filter first, then closes the panel.
            if (e.key === "Escape" && query !== "") {
              e.stopPropagation();
              setQuery("");
            }
          }}
          inputProps={{ "aria-label": `Filter the compu scale of ${signal.name}`, "data-testid": `${testId}-filter` }}
          InputProps={{
            startAdornment: (
              <InputAdornment position="start">
                <SearchIcon sx={{ fontSize: 16 }} />
              </InputAdornment>
            ),
          }}
          sx={{ mt: 0.75, "& input": { fontSize: 12, py: "4px" } }}
        />
        <Typography sx={{ mt: 0.5, fontSize: 11, color: "text.secondary" }} data-testid={`${testId}-count`}>
          {query === "" ? `${rows.length} shown` : `${shown.length} of ${rows.length}`}
          {liveKeys.size > 0 ? " · ▸ live value" : ""}
          {cursorKeys.size > 0 ? " · ◆ cursor" : ""}
        </Typography>
      </Box>
      <Box ref={listRef} sx={{ overflowY: "auto", minHeight: 0, flex: 1 }} data-testid={`${testId}-list`}>
        <Box component="table" sx={{ width: "100%", borderCollapse: "collapse", fontSize: 12 }}>
          <thead>
            <tr>
              <Box component="th" sx={{ ...cell, textAlign: "right", color: "text.secondary", fontWeight: 400, width: "1%" }}>
                {table.factor !== 1 || table.offset !== 0 ? "physical" : "value"}
              </Box>
              <Box component="th" sx={{ ...cell, textAlign: "left", color: "text.secondary", fontWeight: 400 }}>
                text
              </Box>
            </tr>
          </thead>
          <tbody>
            {shown.slice(0, COMPU_PANEL_MAX_ROWS).map((r) => {
              const isLive = liveKeys.has(r.key);
              const isCursor = cursorKeys.has(r.key);
              return (
                <Box
                  component="tr"
                  key={r.key}
                  data-row={r.key}
                  data-live={isLive || undefined}
                  data-cursor={isCursor || undefined}
                  sx={{
                    bgcolor: isLive ? "var(--surface-raised-2)" : undefined,
                    fontWeight: isLive ? 700 : undefined,
                    boxShadow: isCursor ? "inset 2px 0 0 var(--accent-primary)" : undefined,
                    "&:hover": { bgcolor: "var(--fill-subtle)" },
                  }}
                >
                  <Box
                    component="td"
                    sx={{ ...cell, textAlign: "right", fontFamily: "var(--font-mono)", whiteSpace: "nowrap" }}
                    title={r.physical === null ? `mask/value ${r.raw}` : `raw ${r.raw}`}
                  >
                    {isLive ? "▸ " : ""}
                    {isCursor ? "◆ " : ""}
                    {r.physical === null ? r.raw : formatValue(r.physical)}
                  </Box>
                  <Box
                    component="td"
                    sx={{ ...cell, fontFamily: "var(--font-mono)", overflowWrap: "anywhere", userSelect: "text" }}
                  >
                    {r.text}
                  </Box>
                </Box>
              );
            })}
          </tbody>
        </Box>
        {shown.length > COMPU_PANEL_MAX_ROWS ? (
          <Typography sx={{ px: 1.5, py: 0.5, fontSize: 11, color: "text.secondary" }}>
            {shown.length - COMPU_PANEL_MAX_ROWS} more: type to narrow the list
          </Typography>
        ) : null}
        {shown.length === 0 ? (
          <Typography sx={{ px: 1.5, py: 1, fontSize: 12, color: "text.secondary" }}>No entry matches</Typography>
        ) : null}
      </Box>
    </Popover>
  );
}
