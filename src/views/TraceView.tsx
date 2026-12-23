import {
  Alert,
  Badge,
  Box,
  Button,
  Chip,
  FormControl,
  FormControlLabel,
  FormLabel,
  IconButton,
  MenuItem,
  Popover,
  Radio,
  RadioGroup,
  Stack,
  Switch,
  TextField,
  Tooltip,
  Typography,
} from "@mui/material";
import type { SxProps } from "@mui/material";
import DeleteSweepIcon from "@mui/icons-material/DeleteSweep";
import DownloadIcon from "@mui/icons-material/Download";
import EjectIcon from "@mui/icons-material/Eject";
import FilterAltIcon from "@mui/icons-material/FilterAlt";
import FilterListIcon from "@mui/icons-material/FilterList";
import MenuBookIcon from "@mui/icons-material/MenuBook";
import PauseIcon from "@mui/icons-material/Pause";
import PlayArrowIcon from "@mui/icons-material/PlayArrow";
import StopIcon from "@mui/icons-material/Stop";
import TuneIcon from "@mui/icons-material/Tune";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  CSSProperties,
  KeyboardEvent as ReactKeyboardEvent,
  MouseEvent,
  PointerEvent as ReactPointerEvent,
  ReactNode,
} from "react";
import { TableVirtuoso } from "react-virtuoso";
import { useTailFollow } from "./useTailFollow";
import VerticalAlignBottomIcon from "@mui/icons-material/VerticalAlignBottom";
import type { TableComponents, TableVirtuosoHandle } from "react-virtuoso";
import { EmptyState } from "../components/EmptyState";
import { WelcomePanel } from "../components/WelcomePanel";
import { TraceDetailPanel } from "../components/TraceDetailPanel";
import { TraceFilterBar } from "../components/TraceFilterBar";
import { TraceFilterPopover } from "../components/TraceFilterPopover";
import { useViewActive, useViewLifecycle } from "../shell/viewLifecycle";
import {
  captureButtonLabel,
  closeFileTooltip,
  linkChipColorVar,
  linkChipLabel,
  droppedBreakdownTooltip,
  lossTotal,
  showDegradedLinkChip,
} from "../runtime/captureSource";
import { ackFrames, isDesktop, onFrameBatch } from "../runtime/desktop";
import {
  captureTraceExpansion,
  rowMatchesExpansion,
  type TraceExpansion,
} from "../runtime/frameDetail";
import { CanDatabaseList } from "./CanDatabaseList";
import {
  catalogBadgeGlyph,
  catalogBadgeTone,
  catalogCountsLabel,
  catalogDiagCountLabel,
  catalogLastErrorMessage,
  catalogSeverityGlyph,
  catalogSourceLabel,
  CATALOG_NO_DIAGNOSTICS,
} from "../runtime/catalogDisplay";
import { catalogStore } from "../runtime/catalogStore";
import { recordingChipLabel } from "../runtime/recorderDisplay";
import { recordingStore } from "../runtime/recordingStore";
import { runExportRing } from "../runtime/ringExport";
import { sessionStore } from "../runtime/sessionStore";
import { findFrameIndex, missingFrameNote, planJump, traceJumpStore, type TraceJump } from "../runtime/traceJump";
import {
  fixedDisplayKey,
  DEFAULT_HISTORY_WINDOW,
  HISTORY_WINDOW_OPTIONS,
  IncrementalTraceProjection,
  type DisplayRows,
  type HistoryWindow,
  type TraceDisplayMode,
} from "../runtime/traceDisplay";
import {
  EMPTY_FILTER,
  activeExpr,
  distinctValues,
  isColumnFilterActive,
  isFilterActive,
  type TraceFilter,
  type TraceFilterColumn,
  type TraceFilterDir,
  type TraceFilterOption,
} from "../runtime/traceFilter";
import {
  formatTraceTime,
  wallTimeDisabledReason,
  type TraceTimeMode,
} from "../runtime/traceTime";
import { traceStore } from "../runtime/traceStore";
import { FILE_WINDOW_ROWS, traceFileStore } from "../runtime/traceFileStore";
import { replayStore } from "../runtime/replayStore";
import { traceFileFrame, type FrameDetail } from "../runtime/desktop";
import {
  clampColumnWidth,
  columnVar,
  columnWidthVars,
  resetColumnWidth,
  setColumnWidth,
  TABLE_MIN_WIDTH_VAR,
  traceColumnWidths,
} from "../runtime/traceColumns";
import {
  traceFilterSetting,
  traceHistoryWindowSetting,
  traceModeSetting,
  tracePinnedSetting,
  traceTimeModeSetting,
} from "../runtime/traceSettings";
import { useUiSetting } from "../runtime/useUiSetting";
import { countRender } from "../runtime/perfProbe";
import { shallowEqual, useStoreSelector } from "../runtime/useStoreSelector";
import type { TraceFrame } from "../runtime/frameModel";

// ---------------------------------------------------------------------------
// Columns (SRS_visual_ui.md §5.2). Pin is fixed-mode only.
// ---------------------------------------------------------------------------

interface ColumnDef {
  id: string;
  label: string;
  width: number;
  /** Absorbs the spare width when the window is wider than the columns (TR-018). */
  grow?: boolean;
  /** False for the icon columns; every other header has a resize handle (TR-022). */
  resizable?: boolean;
  align: "left" | "right" | "center";
  filter?: { testId: string; label: string; column: TraceFilterColumn };
}

const BASE_COLUMNS: ColumnDef[] = [
  { id: "expand", label: "", width: 40, align: "center", resizable: false },
  { id: "time", label: "Time", width: 120, align: "right" },
  { id: "channel", label: "Ch", width: 50, align: "right" },
  {
    id: "dir",
    label: "Dir",
    width: 70,
    align: "left",
    filter: { testId: "trace-filter-btn-dir", label: "Filter direction", column: "dir" },
  },
  { id: "source", label: "Source", width: 90, align: "left" },
  {
    id: "protocol",
    label: "Protocol",
    width: 90,
    align: "left",
    filter: {
      testId: "trace-filter-btn-protocol",
      label: "Filter protocol",
      column: "protocol",
    },
  },
  {
    id: "svcmethod",
    label: "Service:Method / ID",
    width: 170,
    align: "right",
    filter: {
      testId: "trace-filter-btn-service",
      label: "Filter services",
      column: "service",
    },
  },
  {
    id: "name",
    label: "Name",
    width: 260,
    align: "left",
    filter: { testId: "trace-filter-btn-name", label: "Filter names", column: "name" },
  },
  { id: "type", label: "Type", width: 100, align: "left" },
  { id: "session", label: "Session", width: 70, align: "right" },
  { id: "length", label: "Length", width: 70, align: "right" },
  { id: "payload", label: "Payload", width: 300, grow: true, align: "left" },
  { id: "dglobal", label: "Δ global", width: 100, align: "right" },
  { id: "dkey", label: "Δ per key", width: 100, align: "right" },
];

const PIN_COLUMN: ColumnDef = { id: "pin", label: "Pin", width: 44, align: "center", resizable: false };

/** TR-025: a listed file numbers its frames from 1, like Wireshark's No. */
const NUMBER_COLUMN: ColumnDef = { id: "no", label: "No.", width: 80, align: "right" };
const FILE_COLUMNS: ColumnDef[] = [BASE_COLUMNS[0]!, NUMBER_COLUMN, ...BASE_COLUMNS.slice(1)];

export function columnsForMode(mode: TraceDisplayMode, file = false): ColumnDef[] {
  if (file) return FILE_COLUMNS;
  return mode === "fixed" ? [...BASE_COLUMNS, PIN_COLUMN] : BASE_COLUMNS;
}

// ---------------------------------------------------------------------------
// Styles
// ---------------------------------------------------------------------------

// VU-007/VU-013: numeric trace fields use stable tabular, aligned formatting.
const MONO: CSSProperties = {
  fontFamily: "var(--font-mono)",
  fontSize: 13,
  fontVariantNumeric: "tabular-nums",
};

const MONO_RIGHT: CSSProperties = { ...MONO, textAlign: "right" };

const RAIL_SLOT_SX: SxProps = {
  height: 40,
  display: "flex",
  alignItems: "center",
  justifyContent: "center",
};

const TABLE_WRAP_SX: SxProps = {
  height: "100%",
  contain: "strict",
  "& th": {
    position: "relative",
    backgroundColor: "var(--surface-raised-2)",
    fontSize: 14,
    fontWeight: 500,
    padding: "8px",
    borderBottom: "1px solid var(--border)",
    whiteSpace: "nowrap",
    overflow: "hidden",
    textOverflow: "ellipsis",
  },
  "& td": {
    height: 32,
    boxSizing: "border-box",
    padding: "0 8px",
    fontSize: 14,
    borderBottom: "1px solid var(--border)",
    whiteSpace: "nowrap",
    overflow: "hidden",
    textOverflow: "ellipsis",
  },
  // Hover wash only — no zebra, no transition (VU-019).
  "& tbody tr:hover td": { backgroundColor: "var(--fill-subtle)" },
  // TR-022: a column header's right edge is its resize handle; the hairline
  // shows on hover, focus and while dragging.
  "& .trace-col-resize": {
    position: "absolute",
    top: 0,
    right: 0,
    bottom: 0,
    width: 8,
    cursor: "col-resize",
    touchAction: "none",
    zIndex: 1,
    "&::after": {
      content: '""',
      position: "absolute",
      top: 6,
      bottom: 6,
      right: 0,
      width: 2,
      backgroundColor: "transparent",
    },
  },
  "& .trace-col-resize:hover::after, & .trace-col-resize:focus-visible::after, & .trace-col-resize[data-dragging]::after": {
    backgroundColor: "var(--accent-primary)",
  },
  // Expansion detail sits in a second <tr>; unlock height / wrapping.
  "& td.trace-detail-cell": {
    height: "auto",
    whiteSpace: "normal",
    overflow: "visible",
    textOverflow: "clip",
    padding: 0,
    verticalAlign: "top",
    borderBottom: "1px solid var(--border)",
  },
  "& tbody tr:hover td.trace-detail-cell": { backgroundColor: "transparent" },
  // Row action buttons are plain elements: thousands re-render per second
  // under a live trace, and a MUI Tooltip + IconButton per cell dominated the
  // UI thread. Native `title` keeps the hover tooltip.
  "& button.trace-row-btn": {
    display: "inline-flex",
    alignItems: "center",
    justifyContent: "center",
    width: 24,
    height: 24,
    padding: 0,
    margin: 0,
    border: 0,
    borderRadius: "50%",
    background: "transparent",
    color: "var(--text-secondary)",
    cursor: "default",
    "& svg": { fill: "currentColor" },
  },
  "& button.trace-row-btn:hover": { backgroundColor: "var(--fill-subtle)" },
  "& button.trace-row-btn:focus-visible": {
    outline: "2px solid var(--accent-primary)",
    outlineOffset: -2,
  },
  "& button.trace-row-btn[aria-pressed='true']": { color: "var(--accent-primary)" },
};

const TRACE_ROOT_SX: SxProps = {
  flex: 1,
  minHeight: 0,
  minWidth: 0,
  display: "flex",
  overflow: "hidden",
  contain: "layout paint style",
};
// TR-017: live appends are layout/paint-contained to the table region.
const TABLE_REGION_SX: SxProps = {
  flex: 1,
  minWidth: 0,
  position: "relative",
  backgroundColor: "var(--surface-canvas)",
  display: "flex",
  flexDirection: "column",
  contain: "layout paint style",
};
const TABLE_INNER_SX: SxProps = { flex: 1, minHeight: 0, position: "relative" };
const TABLE_HOST_SX: SxProps = { height: "100%", position: "relative", contain: "strict" };
const VIRTUOSO_STYLE: CSSProperties = { height: "100%" };
const ROW_CENTER_STYLE: CSSProperties = { textAlign: "center", padding: 0 };
/** `--trace-view-width` is the table scroller's visible width, kept by a ResizeObserver. */
const DETAIL_STICKY_STYLE: CSSProperties = {
  position: "sticky",
  left: 0,
  width: "var(--trace-view-width, 100%)",
  maxWidth: "100%",
};

// Material "ChevronRight" / "PushPin" glyphs inlined for the hot row cells.
const CHEVRON_RIGHT_PATH = "M10 6 8.59 7.41 13.17 12l-4.58 4.59L10 18l6-6z";
const PUSH_PIN_PATH =
  "M16 9V4h1c.55 0 1-.45 1-1s-.45-1-1-1H7c-.55 0-1 .45-1 1s.45 1 1 1h1v5c0 1.66-1.34 3-3 3v2h5.97v7l1 1 1-1v-7H19v-2c-1.66 0-3-1.34-3-3z";

// ---------------------------------------------------------------------------
// Table pieces
// ---------------------------------------------------------------------------

export interface TraceTableContext {
  columns: ColumnDef[];
  rows: DisplayRows;
  mode: TraceDisplayMode;
  pinned: ReadonlySet<string>;
  onTogglePin: (key: string) => void;
  expansion: TraceExpansion | null;
  onToggleExpand: (frame: TraceFrame) => void;
  timeMode: TraceTimeMode;
  sessionEpochMs: number | null;
  /** TR-025: file mode reads the detail from the file. */
  loadDetail?: (idx: number) => Promise<FrameDetail>;
  /** TR-025: rows are frames of a file (the No. column shows). */
  fileMode?: boolean;
}

/**
 * TR-020: Virtuoso measures only the item's own `<tr data-index>`, so the
 * dissection row that follows it was invisible to the virtualizer. With a
 * detail taller than the viewport the list under-counted its height: the
 * expanded item was unmounted as soon as its 32 px header row scrolled out,
 * taking the open detail with it, and the scroll position jumped. Count the
 * trailing detail row (marked `data-trace-detail`) as part of the item; the
 * table's padding filler rows also lack `data-index`, so the marker matters.
 */
export function traceItemSize(el: HTMLElement, field: "offsetHeight" | "offsetWidth"): number {
  let size = el[field];
  if (field !== "offsetHeight") return size;
  let next = el.nextElementSibling as HTMLElement | null;
  while (next !== null && next.dataset["traceDetail"] !== undefined) {
    size += next.offsetHeight;
    next = next.nextElementSibling as HTMLElement | null;
  }
  return size;
}

/**
 * Virtuoso sizing for the trace table. Never add `fixedItemHeight`: Virtuoso
 * keeps fixed sizing after the prop is removed, which is how an open detail
 * got stuck at 32 px (TR-020).
 */
export const TRACE_ITEM_SIZING = { defaultItemHeight: 32, itemSize: traceItemSize } as const;

/**
 * The table's widths come from custom properties on the wrapper (TR-022), with
 * the nominal widths as fallbacks, so a resize never changes these component
 * identities: Virtuoso keeps every row and open detail mounted (TR-023).
 */
export function makeTableComponents(columns: ColumnDef[]): TableComponents<TraceFrame, TraceTableContext> {
  const minWidth = columns.reduce((sum, c) => sum + c.width, 0);
  const colCount = columns.length;
  return {
    Table: ({ style, children, context: _context, ...rest }) => (
      <table
        {...rest}
        style={{
          ...style,
          tableLayout: "fixed",
          borderCollapse: "separate",
          borderSpacing: 0,
          // TR-018: fill the region at any window size; below minWidth it scrolls.
          width: "100%",
          minWidth: `var(${TABLE_MIN_WIDTH_VAR}, ${minWidth}px)`,
        }}
      >
        <colgroup>
          {columns.map((c) => (
            <col
              key={c.id}
              style={c.grow ? undefined : { width: `var(${columnVar(c.id)}, ${c.width}px)` }}
            />
          ))}
        </colgroup>
        {children}
      </table>
    ),
    // Second <tr> for the dissection panel; traceItemSize adds this row to the
    // item's height (TR-020).
    TableRow: ({ children, style, context, ...rest }) => {
      const itemIndex = Number(rest["data-item-index"]);
      const item = itemIndex >= 0 && itemIndex < context.rows.length ? context.rows.get(itemIndex) : undefined;
      const expanded =
        item !== undefined && context.expansion !== null && rowMatchesExpansion(context.mode, item, context.expansion);
      return (
        <>
          <tr {...rest} style={style}>
            {children}
          </tr>
          {expanded && context.expansion ? (
            <tr data-testid={`trace-detail-row-${context.expansion.idx}`} data-trace-detail="">
              <td colSpan={colCount} className="trace-detail-cell">
                {/* TR-022: when wide columns scroll the table sideways, the
                    detail stays pinned to the visible width. */}
                <div style={DETAIL_STICKY_STYLE}>
                  <TraceDetailPanel
                    idx={context.expansion.idx}
                    showCapturedIdx={context.expansion.showCapturedIdx}
                    {...(context.loadDetail ? { loadDetail: context.loadDetail } : {})}
                  />
                </div>
              </td>
            </tr>
          ) : null}
        </>
      );
    },
  };
}

export function renderHeader(
  columns: ColumnDef[],
  filter: TraceFilter,
  onOpenFilter: (column: TraceFilterColumn, el: HTMLElement) => void,
): ReactNode {
  return (
    <tr>
      {columns.map((c) => (
        <th key={c.id} style={{ textAlign: c.align }} data-testid={`trace-col-header-${c.id}`}>
          {c.filter ? (
            <Box
              component="span"
              sx={{
                display: "flex",
                alignItems: "center",
                gap: "2px",
                justifyContent: c.align === "right" ? "flex-end" : "flex-start",
              }}
            >
              <Box component="span" sx={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                {c.label}
              </Box>
              <Tooltip title={c.filter.label}>
                <IconButton
                  size="small"
                  aria-label={c.filter.label}
                  aria-pressed={isColumnFilterActive(filter, c.filter.column)}
                  data-testid={c.filter.testId}
                  onClick={(e) => onOpenFilter(c.filter!.column, e.currentTarget)}
                  sx={{
                    p: "2px",
                    color: isColumnFilterActive(filter, c.filter.column)
                      ? "var(--accent-primary)"
                      : "text.secondary",
                  }}
                >
                  {/* VU-023: a filtered column shows a funnel, an unfiltered one the list glyph. */}
                  {isColumnFilterActive(filter, c.filter.column) ? (
                    <FilterAltIcon sx={{ fontSize: 14 }} data-testid={`${c.filter.testId}-active`} />
                  ) : (
                    <FilterListIcon sx={{ fontSize: 14 }} />
                  )}
                </IconButton>
              </Tooltip>
            </Box>
          ) : (
            c.label
          )}
          {c.resizable === false ? null : <ColumnResizeHandle column={c} />}
        </th>
      ))}
    </tr>
  );
}

const RESIZE_KEY_STEP = 10;

/**
 * TR-022: drag a header's right edge to resize its column (double-click
 * restores the default, arrow keys step 10 px). During the drag only the
 * wrapper's custom properties change — no React render — and the width is
 * stored once on release (TR-023).
 */
export function ColumnResizeHandle({ column }: { column: ColumnDef }) {
  const drag = useRef<{
    wrap: HTMLElement;
    startX: number;
    startW: number;
    others: number;
    width: number;
  } | null>(null);

  const begin = (el: HTMLElement): { wrap: HTMLElement; startW: number; others: number } | null => {
    const wrap = el.closest<HTMLElement>("[data-trace-columns]");
    const th = el.closest("th");
    if (!wrap || !th) return null;
    const total = parseFloat(wrap.style.getPropertyValue(TABLE_MIN_WIDTH_VAR)) || 0;
    const current = parseFloat(wrap.style.getPropertyValue(columnVar(column.id))) || column.width;
    // The grow column (Payload) may be wider than its stored width: start
    // from what is on screen so the edge follows the pointer.
    const startW = th.getBoundingClientRect().width || current;
    return { wrap, startW, others: total - current };
  };
  const apply = (wrap: HTMLElement, others: number, width: number): void => {
    wrap.style.setProperty(columnVar(column.id), `${width}px`);
    wrap.style.setProperty(TABLE_MIN_WIDTH_VAR, `${others + width}px`);
  };

  const onPointerDown = (e: ReactPointerEvent<HTMLSpanElement>): void => {
    if (e.button !== 0) return;
    const start = begin(e.currentTarget);
    if (!start) return;
    e.preventDefault();
    e.stopPropagation();
    e.currentTarget.setPointerCapture?.(e.pointerId);
    e.currentTarget.setAttribute("data-dragging", "");
    drag.current = { ...start, startX: e.clientX, width: start.startW };
  };
  const onPointerMove = (e: ReactPointerEvent<HTMLSpanElement>): void => {
    const d = drag.current;
    if (!d) return;
    const width = clampColumnWidth(d.startW + e.clientX - d.startX);
    if (width === d.width) return;
    d.width = width;
    apply(d.wrap, d.others, width);
  };
  const onPointerEnd = (e: ReactPointerEvent<HTMLSpanElement>): void => {
    const d = drag.current;
    if (!d) return;
    drag.current = null;
    e.currentTarget.removeAttribute("data-dragging");
    setColumnWidth(column.id, d.width);
  };
  const onKeyDown = (e: ReactKeyboardEvent<HTMLSpanElement>): void => {
    if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
    const start = begin(e.currentTarget);
    if (!start) return;
    e.preventDefault();
    const width = clampColumnWidth(start.startW + (e.key === "ArrowRight" ? RESIZE_KEY_STEP : -RESIZE_KEY_STEP));
    apply(start.wrap, start.others, width);
    setColumnWidth(column.id, width);
  };

  return (
    <span
      className="trace-col-resize"
      role="separator"
      aria-orientation="vertical"
      aria-label={`Resize ${column.label} column`}
      tabIndex={0}
      title="Drag to resize · double-click for the default width"
      data-testid={`trace-col-resize-${column.id}`}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerEnd}
      onPointerCancel={onPointerEnd}
      onLostPointerCapture={onPointerEnd}
      onDoubleClick={() => resetColumnWidth(column.id)}
      onKeyDown={onKeyDown}
      onClick={(e) => e.stopPropagation()}
    />
  );
}

/** Committed popover draft keys for one column (string form). */
function committedKeys(
  filter: TraceFilter,
  column: TraceFilterColumn,
): ReadonlySet<string> | null {
  switch (column) {
    case "service":
      return filter.services;
    case "name":
      return filter.names;
    case "protocol":
      return filter.protocols === null
        ? null
        : new Set(Array.from(filter.protocols, String));
    case "dir":
      return filter.dirs;
  }
}

function TraceRowCells({ f, context }: { f: TraceFrame; context: TraceTableContext }) {
  // VU-022: interactive row controls have stable IDs and matching accessible labels.
  // VU-014/VU-023: direction and malformed state retain explicit text tokens.
  countRender("trace-row");
  const key = fixedDisplayKey(f);
  const pinned = context?.pinned.has(key) ?? false;
  const expanded =
    context?.expansion != null &&
    rowMatchesExpansion(context.mode, f, context.expansion);
  const expandLabel = expanded ? "Collapse row" : "Expand row";
  return (
    <>
      <td style={ROW_CENTER_STYLE}>
        <button
          type="button"
          className="trace-row-btn"
          title={expandLabel}
          aria-label={expandLabel}
          aria-expanded={expanded}
          data-testid={`trace-expand-btn-${f.id}`}
          onClick={() => context?.onToggleExpand(f)}
        >
          <svg
            viewBox="0 0 24 24"
            width={16}
            height={16}
            aria-hidden="true"
            style={{ transform: expanded ? "rotate(90deg)" : "none" }}
          >
            <path d={CHEVRON_RIGHT_PATH} />
          </svg>
        </button>
      </td>
      {context?.fileMode ? (
        <td style={MONO_RIGHT} data-testid={`trace-no-cell-${f.id}`}>
          {f.id > 0 ? f.id : ""}
        </td>
      ) : null}
      <td style={MONO_RIGHT} data-testid={`trace-time-cell-${f.id}`}>
        {context
          ? formatTraceTime(f.tS, context.timeMode, context.sessionEpochMs)
          : f.time}
      </td>
      <td style={MONO_RIGHT}>{f.channel}</td>
      <td
        style={{
          color:
            f.dir === "rx"
              ? "var(--info)"
              : f.dir === "tx"
                ? "var(--accent-secondary)"
                : "var(--text-secondary)",
        }}
      >
        {f.dir === "rx" ? "Rx" : f.dir === "tx" ? "Tx" : "—"}
      </td>
      <td title={f.sourceTitle}>{f.source}</td>
      <td style={f.protocol === "Malformed" ? { color: "var(--error)" } : undefined}>
        {f.protocol}
      </td>
      <td style={MONO_RIGHT}>{f.serviceMethod}</td>
      <td title={f.more ? [f, ...f.more].map((m) => `${m.name} · ${m.type}`).join("\n") : undefined}>
        {f.name}
        {f.more ? ` +${f.more.length} more` : ""}
      </td>
      <td>{f.type}</td>
      <td style={MONO_RIGHT}>{f.session}</td>
      <td style={MONO_RIGHT}>{f.length}</td>
      <td style={MONO}>{f.payload}</td>
      <td style={MONO_RIGHT}>{f.deltaGlobal}</td>
      <td style={MONO_RIGHT}>{f.deltaKey}</td>
      {context?.mode === "fixed" ? (
        <td style={ROW_CENTER_STYLE}>
          <button
            type="button"
            className="trace-row-btn"
            title={pinned ? "Unpin row" : "Pin row"}
            aria-label={pinned ? "Unpin row" : "Pin row"}
            aria-pressed={pinned}
            data-testid={`trace-pin-btn-${key}`}
            onClick={() => context.onTogglePin(key)}
          >
            <svg
              viewBox="0 0 24 24"
              width={16}
              height={16}
              aria-hidden="true"
              style={{ transform: pinned ? "none" : "rotate(45deg)" }}
            >
              <path d={PUSH_PIN_PATH} />
            </svg>
          </button>
        </td>
      ) : null}
    </>
  );
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

const TRACE_LIFECYCLE = {};

function TracePipeline() {
  // TR-002: one core credit per animation frame while capture is active.
  const capturing = useStoreSelector(sessionStore, (snapshot) => snapshot.running);
  useEffect(() => {
    if (!capturing) return;
    const unsubscribe = onFrameBatch((batch) => {
      if (sessionStore.getSnapshot().running) traceStore.ingest(batch);
    });
    let raf = 0;
    if (isDesktop()) {
      const loop = (): void => {
        ackFrames(1);
        raf = requestAnimationFrame(loop);
      };
      raf = requestAnimationFrame(loop);
    }
    return () => {
      unsubscribe();
      cancelAnimationFrame(raf);
    };
  }, [capturing]);
  return null;
}

function DroppedChip({ capturing, active }: { capturing: boolean; active: boolean }) {
  const stats = useStoreSelector(sessionStore, (snapshot) => snapshot.stats, Object.is, active);
  const dropped = stats && capturing ? lossTotal(stats) : 0;
  if (dropped <= 0 || !stats) return null;
  return (
    <Tooltip title={droppedBreakdownTooltip(stats)}>
      <Chip
        size="small"
        variant="outlined"
        label={`Dropped · ${dropped.toLocaleString("en-US")}`}
        data-testid="trace-dropped-chip"
        sx={{ height: 22, fontSize: 12, color: "var(--warning)", borderColor: "var(--warning)", backgroundColor: "var(--surface-raised-2)" }}
      />
    </Tooltip>
  );
}

export const MemoTraceRowCells = memo(TraceRowCells, (prev, next) =>
  prev.f === next.f &&
  prev.context.mode === next.context.mode &&
  prev.context.fileMode === next.context.fileMode &&
  prev.context.pinned === next.context.pinned &&
  prev.context.expansion === next.context.expansion &&
  prev.context.timeMode === next.context.timeMode &&
  prev.context.sessionEpochMs === next.context.sessionEpochMs &&
  prev.context.onTogglePin === next.context.onTogglePin &&
  prev.context.onToggleExpand === next.context.onToggleExpand
);

function rowContent(
  index: number,
  _item: TraceFrame,
  context: TraceTableContext | undefined,
): ReactNode {
  if (!context) return null;
  if (index < 0 || index >= context.rows.length) return null;
  return <MemoTraceRowCells f={context.rows.get(index)} context={context} />;
}

const FILTERED_EMPTY_SX = {
  position: "absolute",
  inset: 0,
  zIndex: 2,
  display: "flex",
  alignItems: "center",
  justifyContent: "center",
  pointerEvents: "none",
  pt: "40px",
} as const;

// TR-008: active filters expose shown/total and a distinct filtered-empty state.
const FILTERED_CHIP_SX = {
  height: 22,
  fontSize: 12,
  color: "var(--info)",
  borderColor: "var(--info)",
  backgroundColor: "var(--surface-raised-2)",
} as const;

interface ProjectionProps {
  active: boolean;
  projection: IncrementalTraceProjection;
  mode: TraceDisplayMode;
  pinned: ReadonlySet<string>;
  historyWindow: number;
  filter: TraceFilter;
}

/** Follows the ring; projecting twice per flush is cheap (the second call visits no new rows). */
function useProjectedRows(p: ProjectionProps): { rows: DisplayRows; total: number } {
  const snap = useStoreSelector(traceStore, (snapshot) => snapshot, Object.is, p.active);
  const rows = useMemo(
    () => p.projection.project(snap.rows, p.mode, p.pinned, p.historyWindow, p.filter),
    [p.projection, snap.rows, p.mode, p.pinned, p.historyWindow, p.filter],
  );
  return { rows, total: snap.rows.length };
}

function FilteredChip(props: ProjectionProps) {
  const { rows, total } = useProjectedRows(props);
  return (
    <Chip
      size="small"
      variant="outlined"
      label={`Filtered · ${rows.length.toLocaleString("en-US")} / ${total.toLocaleString("en-US")}`}
      data-testid="trace-filtered-chip"
      sx={FILTERED_CHIP_SX}
    />
  );
}

const FOLLOW_BUTTON_SX = { position: "absolute", right: 24, bottom: 16, zIndex: 3 } as const;

/** TR-024: how long after a jump the rows may still move under it. */
const JUMP_SETTLE_MS = 1_000;
/** TR-024: scroll attempts after the first, ms after the jump. */
const JUMP_RETRY_MS = [50, 150, 400, 800] as const;

/** The only part of the Trace view that re-renders per flush (TR-015). */
function TraceTableRegion(
  props: ProjectionProps & {
    filterActive: boolean;
    tableBase: Omit<TraceTableContext, "rows">;
    tableComponents: TableComponents<TraceFrame, TraceTableContext>;
    fixedHeaderContent: () => ReactNode;
    /** TR-024: the frame to scroll to once the rows show it. */
    scrollTarget: TraceJump | null;
  },
) {
  const { rows: displayRows } = useProjectedRows(props);
  const virtuosoRef = useRef<TableVirtuosoHandle | null>(null);
  const { scrollTarget } = props;
  // TR-024: the jump switches mode, filter and history window and, on the
  // Trace's first showing, the rows catch up from empty, so the rows change
  // several times right after it. The scroll is retried against the latest
  // rows for a short settle window: a single attempt (or a retry cancelled
  // by the next rows change) left the first jump of a session at the top.
  const rowsRef = useRef(displayRows);
  const settle = useRef<{ idx: number; until: number } | null>(null);
  useEffect(() => {
    rowsRef.current = displayRows;
    const s = settle.current;
    if (s === null || performance.now() > s.until) return;
    const index = findFrameIndex(displayRows, s.idx);
    if (index >= 0) virtuosoRef.current?.scrollToIndex({ index, align: "center" });
  }, [displayRows]);
  useEffect(() => {
    if (!scrollTarget) return undefined;
    const idx = scrollTarget.idx;
    settle.current = { idx, until: performance.now() + JUMP_SETTLE_MS };
    const attempt = (): void => {
      const index = findFrameIndex(rowsRef.current, idx);
      if (index >= 0) virtuosoRef.current?.scrollToIndex({ index, align: "center" });
    };
    attempt();
    // Again once the rows around it are measured (an open detail is tall).
    const timers = JUMP_RETRY_MS.map((ms) => setTimeout(attempt, ms));
    return () => {
      for (const t of timers) clearTimeout(t);
    };
  }, [scrollTarget]);
  const { filterActive, mode, tableBase, tableComponents, fixedHeaderContent } = props;
  // TR-022: stored widths reach the table as custom properties; a commit
  // here changes only this wrapper's style, never the row components.
  const widths = useStoreSelector(traceColumnWidths, (v) => v);
  const widthVars = useMemo(
    () => columnWidthVars(tableBase.columns, widths) as CSSProperties,
    [tableBase.columns, widths],
  );
  const wrapRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    const el = wrapRef.current;
    if (!el || typeof ResizeObserver !== "function") return undefined;
    // The scroller's client width excludes its vertical scrollbar, so the
    // pinned detail ends at the visible edge instead of under the bar.
    const ro = new ResizeObserver(() => {
      const scroller = el.querySelector<HTMLElement>("[data-virtuoso-scroller]");
      el.style.setProperty("--trace-view-width", `${scroller?.clientWidth ?? el.clientWidth}px`);
    });
    ro.observe(el);
    const scroller = el.querySelector<HTMLElement>("[data-virtuoso-scroller]");
    if (scroller) ro.observe(scroller);
    return () => ro.disconnect();
  }, []);
  const tableContext = useMemo<TraceTableContext>(
    () => ({ ...tableBase, rows: displayRows }),
    [tableBase, displayRows],
  );
  const sequential = mode === "sequential";
  const { following, follow } = useTailFollow(
    sequential,
    virtuosoRef,
    wrapRef,
    displayRows,
    tableBase.expansion ?? scrollTarget,
  );
  return (
            <Box sx={TABLE_HOST_SX}>
              {/* Keep the header (and filter glyphs) mounted when filters match
                  nothing so the operator can clear them; overlay the empty copy. */}
              {filterActive && displayRows.length === 0 ? (
                <Box sx={FILTERED_EMPTY_SX}>
                  <EmptyState
                    text="No rows match the active filters"
                    testId="trace-empty-filtered"
                  />
                </Box>
              ) : null}
              <Box
                ref={wrapRef}
                sx={TABLE_WRAP_SX}
                style={widthVars}
                data-trace-columns=""
                data-testid="trace-table"
                data-trace-mode={mode}
                data-row-total={displayRows.length}
              >
                <TableVirtuoso
                  ref={virtuosoRef}
                  totalCount={displayRows.length}
                  context={tableContext}
                  // Rows are 32 px (VU-012) but stay measured: Virtuoso ignores
                  // fixedItemHeight being dropped after mount, so toggling it on
                  // expansion left an open detail at 32 px and the list jumped
                  // (TR-020). traceItemSize adds the detail row to its item.
                  {...TRACE_ITEM_SIZING}
                  components={tableComponents}
                  fixedHeaderContent={fixedHeaderContent}
                  itemContent={rowContent}
                  // Sequential follows the tail through useTailFollow (TR-004);
                  // Fixed rewrites in place.
                  style={VIRTUOSO_STYLE}
                />
              </Box>
              {sequential && !following && displayRows.length > 0 ? (
                <Button
                  size="small"
                  variant="contained"
                  startIcon={<VerticalAlignBottomIcon />}
                  onClick={follow}
                  data-testid="trace-follow-btn"
                  sx={FOLLOW_BUTTON_SX}
                >
                  Jump to newest
                </Button>
              ) : null}
            </Box>
  );
}

const FILE_STRIP_SX: SxProps = {
  display: "flex",
  alignItems: "center",
  gap: 1.5,
  px: 2,
  minHeight: 36,
  flexShrink: 0,
  borderBottom: "1px solid var(--border)",
  backgroundColor: "var(--surface-raised)",
  fontSize: 12,
};

function fileName(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

/**
 * TR-025: the strip that says the Trace lists a file, not the live ring,
 * and goes back (or forth) between the two.
 */
function TraceFileStrip({ active }: { active: boolean }) {
  const file = useStoreSelector(traceFileStore, (s) => s, Object.is, active);
  const session = useStoreSelector(
    sessionStore,
    ({ running, sourceKind, fileReturnKind }) => ({ running, sourceKind, fileReturnKind }),
    shallowEqual,
    active,
  );
  if (file.path === null) {
    if (file.lastPath === null) return null;
    return (
      <Box sx={FILE_STRIP_SX} data-testid="trace-file-strip-ring">
        <Typography sx={{ fontSize: 12, color: "text.secondary" }}>
          Showing the live frame ring.
        </Typography>
        <Button
          size="small"
          variant="text"
          onClick={() => traceFileStore.reopen()}
          data-testid="trace-file-reopen"
        >
          List {fileName(file.lastPath)}
        </Button>
      </Box>
    );
  }
  const summary = file.info?.summary;
  const links = summary
    ? Array.from(new Set(summary.links.filter((l) => l.read).map((l) => l.linkName))).join(", ")
    : "";
  const skipped =
    (summary?.skipped.reduce((n, s) => n + s.frames, 0) ?? 0) +
    (summary?.log?.skipped.reduce((n, s) => n + s.count, 0) ?? 0);
  // CP-047: a capture cut off inside a frame says so, like a damaged log.
  const stopped =
    summary?.log?.stopped ?? (file.info?.cut ? "the last frame, which is incomplete" : null);
  const frames = file.info?.frames ?? 0;
  // CP-043: a rotated recording is listed as one file across its parts.
  const set = file.info?.set;
  return (
    <Box sx={FILE_STRIP_SX} data-testid="trace-file-strip">
      <Chip
        size="small"
        variant="outlined"
        label="File"
        sx={{ height: 20, fontSize: 11, color: "var(--info)", borderColor: "var(--info)" }}
      />
      <Tooltip title={set ? set.parts.map((p) => p.path).join("\n") : file.path}>
        <Typography
          sx={{ fontSize: 12, fontFamily: "var(--font-mono)", maxWidth: 360 }}
          noWrap
          data-testid="trace-file-name"
        >
          {fileName(file.path)}
        </Typography>
      </Tooltip>
      <Typography sx={{ fontSize: 12, color: "text.secondary" }} noWrap data-testid="trace-file-count">
        {file.filtered && !file.filtering
          ? `${file.total.toLocaleString("en-US")} of ${frames.toLocaleString("en-US")} frames match`
          : `${frames.toLocaleString("en-US")} frames`}
        {set ? ` · ${set.parts.length} ${set.parts.length === 1 ? "part" : "parts"}` : ""}
        {links ? ` · ${links}` : ""}
        {summary?.compressed ? " · gzip" : ""}
        {skipped > 0 ? ` · ${skipped.toLocaleString("en-US")} skipped` : ""}
        {file.filtering
          ? ` · filtering the whole file…${file.filterProgress === null ? "" : ` ${Math.floor(file.filterProgress * 100)} %`}`
          : ""}
      </Typography>
      {stopped ? (
        <Tooltip title={`Reading stopped at ${stopped}`}>
          <Typography
            sx={{ fontSize: 12, color: "var(--warning)" }}
            noWrap
            data-testid="trace-file-damaged"
          >
            Damaged file
          </Typography>
        </Tooltip>
      ) : null}
      {set && set.gaps.length > 0 ? (
        <Tooltip title={set.gaps.join("\n")}>
          <Typography
            sx={{ fontSize: 12, color: "var(--warning)", maxWidth: 360 }}
            noWrap
            data-testid="trace-file-set-gap"
          >
            set stops at {set.gaps[0]}
          </Typography>
        </Tooltip>
      ) : null}
      {file.error ? (
        <Typography sx={{ fontSize: 12, color: "var(--error)" }} noWrap>
          {file.error}
        </Typography>
      ) : null}
      <Box sx={{ flex: 1 }} />
      {file.total > FILE_WINDOW_ROWS ? <FileWindowNav total={file.total} start={file.windowStart} /> : null}
      <GoToFrame />
      {/* CP-044: the replay bar has Close file; this one only without the bar. */}
      {session.sourceKind === "pcap" ? null : (
        <Tooltip title={closeFileTooltip(session)}>
          <Button
            size="small"
            variant="text"
            startIcon={<EjectIcon />}
            onClick={() => void replayStore.close()}
            data-testid="trace-file-close"
          >
            Close file
          </Button>
        </Tooltip>
      )}
    </Box>
  );
}

/** TR-026: a list longer than one window steps through windows of rows. */
function FileWindowNav({ total, start }: { total: number; start: number }) {
  const end = Math.min(total, start + FILE_WINDOW_ROWS);
  return (
    <Stack direction="row" alignItems="center" spacing={0.5} data-testid="trace-file-window">
      <Button
        size="small"
        variant="text"
        disabled={start === 0}
        onClick={() => traceFileStore.setWindow(start - FILE_WINDOW_ROWS)}
        data-testid="trace-file-window-prev"
      >
        Previous
      </Button>
      <Typography sx={{ fontSize: 12, fontFamily: "var(--font-mono)" }} noWrap>
        rows {(start + 1).toLocaleString("en-US")}–{end.toLocaleString("en-US")}
      </Typography>
      <Button
        size="small"
        variant="text"
        disabled={end >= total}
        onClick={() => traceFileStore.setWindow(start + FILE_WINDOW_ROWS)}
        data-testid="trace-file-window-next"
      >
        Next
      </Button>
    </Stack>
  );
}

/** TR-025: Wireshark's Go to packet: type a frame number, Enter. */
function GoToFrame() {
  const [value, setValue] = useState("");
  const [missing, setMissing] = useState(false);
  return (
    <TextField
      size="small"
      placeholder="Go to No."
      value={value}
      error={missing}
      onChange={(e) => {
        setValue(e.target.value.replace(/[^0-9]/g, ""));
        setMissing(false);
      }}
      onKeyDown={(e) => {
        if (e.key !== "Enter" || value === "") return;
        setMissing(!traceFileStore.goToFrame(Number(value)));
      }}
      inputProps={{
        "aria-label": "Go to frame number",
        sx: { fontFamily: "var(--font-mono)", fontSize: 12, py: "3px", width: 90 },
      }}
      data-testid="trace-file-goto"
    />
  );
}

/** TR-025: the file's rows, paged from the core; same table as the ring. */
function TraceFileTableRegion(props: {
  active: boolean;
  tableBase: Omit<TraceTableContext, "rows">;
  tableComponents: TableComponents<TraceFrame, TraceTableContext>;
  fixedHeaderContent: () => ReactNode;
  filterActive: boolean;
}) {
  const { active, tableBase, tableComponents, fixedHeaderContent, filterActive } = props;
  const file = useStoreSelector(
    traceFileStore,
    (s) => ({
      version: s.version,
      total: s.total,
      path: s.path,
      filtering: s.filtering,
      windowStart: s.windowStart,
      jump: s.jump,
    }),
    shallowEqual,
    active,
  );
  const widths = useStoreSelector(traceColumnWidths, (v) => v);
  const widthVars = useMemo(
    () => columnWidthVars(tableBase.columns, widths) as CSSProperties,
    [tableBase.columns, widths],
  );
  const rows = useMemo(
    () => traceFileStore.rows(),
    // eslint-disable-next-line react-hooks/exhaustive-deps -- a landed page bumps `version`
    [file.version, file.total, file.path, file.windowStart],
  );
  const loadDetail = useMemo(() => {
    const path = file.path;
    return (idx: number) =>
      path === null ? Promise.reject(new Error("no file listed")) : traceFileFrame(path, idx);
  }, [file.path]);
  const tableContext = useMemo<TraceTableContext>(
    () => ({ ...tableBase, rows, loadDetail }),
    [tableBase, rows, loadDetail],
  );
  // TR-025: while the file plays, the list follows the playhead (frame
  // numbers are file positions); with a filter, rows are not positions.
  const virtuosoRef = useRef<TableVirtuosoHandle | null>(null);
  const playhead = useStoreSelector(
    replayStore,
    (s) => (s.position?.state === "playing" && s.info?.path === file.path ? s.position.frame : -1),
    Object.is,
    active,
  );
  useEffect(() => {
    if (playhead < 0 || filterActive) return;
    traceFileStore.setWindow(playhead);
    const index = playhead - traceFileStore.getSnapshot().windowStart;
    virtuosoRef.current?.scrollToIndex({ index, align: "center" });
  }, [playhead, filterActive]);
  useEffect(() => {
    if (file.jump === null) return;
    virtuosoRef.current?.scrollToIndex({ index: file.jump.index, align: "center" });
  }, [file.jump]);
  return (
    <Box sx={TABLE_HOST_SX}>
      {filterActive && !file.filtering && rows.length === 0 ? (
        <Box sx={FILTERED_EMPTY_SX}>
          <EmptyState text="No frame of the file matches the filters" testId="trace-empty-filtered" />
        </Box>
      ) : null}
      <Box
        sx={TABLE_WRAP_SX}
        style={widthVars}
        data-trace-columns=""
        data-testid="trace-table"
        data-trace-mode="file"
        data-row-total={rows.length}
      >
        <TableVirtuoso
          ref={virtuosoRef}
          key={`${file.path ?? ""}:${file.windowStart}`}
          initialTopMostItemIndex={file.jump?.index ?? 0}
          totalCount={rows.length}
          context={tableContext}
          {...TRACE_ITEM_SIZING}
          components={tableComponents}
          fixedHeaderContent={fixedHeaderContent}
          itemContent={rowContent}
          followOutput={false}
          style={VIRTUOSO_STYLE}
        />
      </Box>
    </Box>
  );
}

export function TraceView() {
  useViewLifecycle("trace", TRACE_LIFECYCLE);
  const active = useViewActive("trace");
  // Stays mounted while hidden (keep-alive, D4: mode, filters, pins, expansion
  // and scroll survive navigation); its subscriptions freeze so a hidden Trace
  // performs zero commits (TR-016) and catches up in one render on return.
  return <><TracePipeline /><ActiveTraceView active={active} /></>;
}

function ActiveTraceView({ active }: { active: boolean }) {
  const session = useStoreSelector(sessionStore, (snapshot) => ({
    running: snapshot.running,
    sourceKind: snapshot.sourceKind,
    linkStatus: snapshot.linkStatus,
    sessionInfo: snapshot.sessionInfo,
  }), shallowEqual, active);
  const recording = useStoreSelector(recordingStore, (snapshot) => ({
    active: snapshot.active,
    path: snapshot.path,
    frames: snapshot.frames,
  }), shallowEqual, active);
  const catalog = useStoreSelector(catalogStore, (snapshot) => snapshot, Object.is, active);
  const fileView = useStoreSelector(
    traceFileStore,
    (s) => ({ path: s.path, firstTsNs: s.info?.firstTsNs ?? null }),
    shallowEqual,
    active,
  );
  const fileMode = fileView.path !== null;
  const capturing = session.running;
  const sourceKind = session.sourceKind;
  const linkStatus = session.linkStatus;
  const catalogLoaded = catalog.loaded;

  const [paused, setPaused] = useState(false);
  // VU-039: the view's choices come back at start (traceSettings.ts).
  const [mode, setMode] = useUiSetting(traceModeSetting);
  const [timeMode, setTimeMode] = useUiSetting(traceTimeModeSetting);
  const [historyWindow, setHistoryWindow] = useUiSetting(traceHistoryWindowSetting);
  const [pinned, setPinned] = useUiSetting(tracePinnedSetting);
  const [filter, setFilter] = useUiSetting(traceFilterSetting);
  const [settingsAnchor, setSettingsAnchor] = useState<HTMLElement | null>(null);
  const [catalogAnchor, setCatalogAnchor] = useState<HTMLElement | null>(null);
  const [expansion, setExpansion] = useState<TraceExpansion | null>(null);
  const [filterAnchor, setFilterAnchor] = useState<HTMLElement | null>(null);
  const [filterColumn, setFilterColumn] = useState<TraceFilterColumn | null>(null);
  const [filterOptions, setFilterOptions] = useState<readonly TraceFilterOption[]>([]);
  const [exportBusy, setExportBusy] = useState(false);
  // TR-024: jump to a frame asked for by another view.
  const jump = useStoreSelector(traceJumpStore, (j) => j, Object.is, active);
  const [jumpNote, setJumpNote] = useState<string | null>(null);
  const [scrollTarget, setScrollTarget] = useState<TraceJump | null>(null);
  const handledJump = useRef(0);
  const [exportResult, setExportResult] = useState<{
    ok: boolean;
    message: string;
  } | null>(null);

  // Coarse trace slice: the view chrome re-renders only when emptiness or the
  // paused count changes; the table region alone follows the ring (TR-015).
  const traceSummary = useStoreSelector(
    traceStore,
    (snapshot) => ({ empty: snapshot.rows.length === 0, pausedBuffered: snapshot.pausedBuffered }),
    shallowEqual,
    active,
  );
  const projectionRef = useRef<IncrementalTraceProjection | null>(null);
  if (projectionRef.current === null) projectionRef.current = new IncrementalTraceProjection();
  const projection = projectionRef.current;
  const filterActive = isFilterActive(filter);
  // TR-025: a file is listed frame by frame: the sequential columns.
  const viewMode: TraceDisplayMode = fileMode ? "sequential" : mode;
  const columns = useMemo(() => columnsForMode(viewMode, fileMode), [viewMode, fileMode]);
  const tableComponents = useMemo(() => makeTableComponents(columns), [columns]);
  const sessionEpochMs = fileMode
    ? fileView.firstTsNs === null
      ? null
      : Math.floor(fileView.firstTsNs / 1e6)
    : (session.sessionInfo?.sessionEpochMs ?? null);
  // TR-025: the column filters of file mode run in the core over the file;
  // switching between the file and the ring closes an open detail.
  useEffect(() => {
    if (fileMode) traceFileStore.setFilter(filter);
  }, [fileMode, filter, fileView.path]);
  useEffect(() => {
    setExpansion(null);
  }, [fileMode, fileView.path]);
  const wallDisabledReason = wallTimeDisabledReason(sessionEpochMs);

  const togglePin = useCallback((key: string) => {
    setPinned((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }, [setPinned]);
  const toggleExpand = useCallback((frame: TraceFrame) => {
    setExpansion((prev) => {
      const next = captureTraceExpansion(viewMode, frame);
      if (prev && prev.slotKey === next.slotKey) return null;
      return next;
    });
  }, [viewMode]);

  const tableBase = useMemo<Omit<TraceTableContext, "rows">>(
    () => ({
      columns,
      mode: viewMode,
      fileMode,
      pinned,
      expansion,
      timeMode,
      sessionEpochMs,
      onTogglePin: togglePin,
      onToggleExpand: toggleExpand,
    }),
    [columns, viewMode, fileMode, pinned, expansion, timeMode, sessionEpochMs, togglePin, toggleExpand],
  );

  useEffect(() => {
    if (!active || !jump || handledJump.current === jump.nonce) return;
    handledJump.current = jump.nonce;
    // TR-025: while a file is listed, a frame of that file is shown there.
    const plan = planJump(jump, traceFileStore.getSnapshot().path);
    if (plan.kind === "note") {
      setJumpNote(plan.note);
      return;
    }
    if (plan.kind === "file") {
      setFilter(EMPTY_FILTER);
      traceFileStore.setFilter(EMPTY_FILTER);
      setJumpNote(
        traceFileStore.goToFrame(plan.frame) ? null : `Frame No. ${plan.frame} is not in the listed file.`,
      );
      return;
    }
    const ring = traceStore.getSnapshot().rows;
    const at = findFrameIndex(ring, jump.idx);
    if (at < 0) {
      setJumpNote(missingFrameNote(jump.idx, ring));
      return;
    }
    // One row per frame, every frame shown: Sequential, no filter, a
    // window that reaches back to it.
    // Paused, so new frames do not scroll it away (Resume follows again).
    setJumpNote(null);
    setPaused(true);
    traceStore.setPaused(true);
    setMode("sequential");
    setFilter(EMPTY_FILTER);
    const back = ring.length - at;
    setHistoryWindow((w) => (w >= back ? w : (HISTORY_WINDOW_OPTIONS.find((n) => n >= back) ?? DEFAULT_HISTORY_WINDOW)));
    setExpansion(captureTraceExpansion("sequential", ring.get(at)));
    setScrollTarget(jump);
  }, [active, jump, setFilter, setHistoryWindow, setMode]);

  useEffect(() => {
    if (!jumpNote) return;
    const t = setTimeout(() => setJumpNote(null), 10_000);
    return () => clearTimeout(t);
  }, [jumpNote]);

  // Auto-dismiss the export result chip.
  useEffect(() => {
    if (!exportResult) return;
    const t = setTimeout(() => setExportResult(null), 6_000);
    return () => clearTimeout(t);
  }, [exportResult]);

  const togglePause = (): void => {
    setPaused((v) => {
      traceStore.setPaused(!v);
      return !v;
    });
  };

  const openSettings = (e: MouseEvent<HTMLElement>): void => {
    setSettingsAnchor(e.currentTarget);
  };

  const openFilter = useCallback((column: TraceFilterColumn, el: HTMLElement): void => {
    if (traceFileStore.getSnapshot().path !== null) {
      // TR-025: the options of a listed file come from the whole file.
      setFilterOptions([]);
      void traceFileStore.distinct(column).then(setFilterOptions, () => setFilterOptions([]));
    } else {
      // Option list from the ring snapshot at open — not live-updating under the popover.
      setFilterOptions(distinctValues(traceStore.getSnapshot().rows, column));
    }
    setFilterColumn(column);
    setFilterAnchor(el);
  }, []);
  const fixedHeaderContent = useMemo(
    () => () => renderHeader(columns, filter, openFilter),
    [columns, filter, openFilter],
  );

  const closeFilter = (): void => {
    setFilterAnchor(null);
    setFilterColumn(null);
  };

  const applyColumnFilter = (next: ReadonlySet<string> | null): void => {
    if (filterColumn === null) return;
    const column = filterColumn;
    setFilter((prev) => {
      switch (column) {
        case "service":
          return { ...prev, services: next };
        case "name":
          return { ...prev, names: next };
        case "protocol": {
          const protocols =
            next === null ? null : new Set(Array.from(next, (k) => Number(k)));
          return { ...prev, protocols };
        }
        case "dir": {
          const dirs =
            next === null ? null : (new Set(next) as Set<TraceFilterDir>);
          return { ...prev, dirs };
        }
      }
    });
    // Applying a filter clears expansion the way a mode change does (§5.2).
    setExpansion(null);
    closeFilter();
  };

  // TR-027: the filter bar's expression, ANDed with the column filters.
  const applyExpr = useCallback(
    (expr: string | null): void => {
      setFilter((prev) => (activeExpr(prev) === expr ? prev : { ...prev, expr }));
      setExpansion(null);
    },
    [setFilter],
  );
  const appliedExpr = activeExpr(filter);

  const captureLabel = captureButtonLabel(capturing, sourceKind);
  const pauseLabel = paused ? "Resume" : "Pause";
  const catalogActionLabel = catalogStore.railActionLabel();
  const catalogTooltip = catalogStore.railTooltip();
  const badgeTone = catalogBadgeTone({
    loaded: catalog.loaded,
    errors: catalog.errors,
    warnings: catalog.warnings,
    lastError: catalog.lastError,
  });
  const badgeColorVar =
    badgeTone === "error"
      ? "var(--error)"
      : badgeTone === "warning"
        ? "var(--warning)"
        : "var(--success)";
  const badgeGlyph = catalogBadgeGlyph(badgeTone);
  const clearLabel =
    !traceSummary.empty ? "Clear trace" : "Trace is already empty";
  const exportLabel =
    traceSummary.empty
      ? "no frames buffered"
      : "Export buffered frames as pcap";
  const showLinkChip = showDegradedLinkChip(capturing, sourceKind, linkStatus?.state);
  const chipColor = linkStatus ? linkChipColorVar(linkStatus.state) : "var(--text-secondary)";
  const showRecordingChip = recording.active;
  const showChipStack =
    paused ||
    showLinkChip ||
    showRecordingChip ||
    capturing ||
    filterActive ||
    exportResult !== null ||
    jumpNote !== null;

  const onExport = (): void => {
    if (exportBusy || traceSummary.empty) return;
    setExportBusy(true);
    void runExportRing().then((outcome) => {
      setExportBusy(false);
      if (outcome.message === "export cancelled") return;
      setExportResult({ ok: outcome.ok, message: outcome.message });
    });
  };

  return (
    <Box sx={TRACE_ROOT_SX}>
      {/* Vertical control rail (§5.2): 50 px, raised, 16 px top pad, 40 px pitch */}
      <Box
        sx={{
          width: 50,
          flexShrink: 0,
          backgroundColor: "var(--surface-raised)",
          borderRight: "1px solid var(--border)",
          pt: "16px",
          display: "flex",
          flexDirection: "column",
          alignItems: "center",
        }}
      >
        <Box sx={RAIL_SLOT_SX}>
          <Tooltip title={captureLabel} placement="right">
            <IconButton
              size="small"
              aria-label={captureLabel}
              aria-pressed={capturing}
              onClick={() => {
                void sessionStore.toggle();
              }}
              data-testid="trace-capture-btn"
              sx={{ color: capturing ? "var(--success)" : "text.secondary" }}
            >
              {capturing ? <StopIcon fontSize="small" /> : <PlayArrowIcon fontSize="small" />}
            </IconButton>
          </Tooltip>
        </Box>
        <Box sx={RAIL_SLOT_SX}>
          <Tooltip title="Display settings" placement="right">
            <IconButton
              size="small"
              aria-label="Display settings"
              aria-expanded={settingsAnchor !== null}
              onClick={openSettings}
              data-testid="trace-display-settings-btn"
              sx={{
                color: settingsAnchor ? "var(--accent-primary)" : "text.secondary",
              }}
            >
              <TuneIcon fontSize="small" />
            </IconButton>
          </Tooltip>
          <Popover
            open={settingsAnchor !== null}
            anchorEl={settingsAnchor}
            onClose={() => setSettingsAnchor(null)}
            anchorOrigin={{ vertical: "center", horizontal: "right" }}
            transformOrigin={{ vertical: "center", horizontal: "left" }}
          >
            <Box sx={{ width: 260, p: "12px" }} data-testid="trace-display-settings-popover">
              <FormControl component="fieldset" sx={{ mb: 1.5, width: "100%" }}>
                <FormLabel component="legend" sx={{ fontSize: 12, mb: 0.5 }}>
                  Mode
                </FormLabel>
                <RadioGroup
                  value={mode}
                  onChange={(_, value) => {
                    setMode(value as TraceDisplayMode);
                    setExpansion(null);
                  }}
                  data-testid="trace-mode-group"
                >
                  <FormControlLabel
                    value="fixed"
                    data-testid="trace-mode-fixed"
                    control={<Radio size="small" inputProps={{ "aria-label": "Fixed mode" }} />}
                    label={<Typography sx={{ fontSize: 13 }}>Fixed</Typography>}
                  />
                  <FormControlLabel
                    value="sequential"
                    data-testid="trace-mode-sequential"
                    control={<Radio size="small" inputProps={{ "aria-label": "Sequential mode" }} />}
                    label={<Typography sx={{ fontSize: 13 }}>Sequential</Typography>}
                  />
                </RadioGroup>
              </FormControl>
              <FormControl component="fieldset" sx={{ mb: 1.5, width: "100%" }}>
                <FormLabel component="legend" sx={{ fontSize: 12, mb: 0.5 }}>
                  Time
                </FormLabel>
                <RadioGroup
                  value={timeMode}
                  onChange={(_, value) => {
                    setTimeMode(value as TraceTimeMode);
                  }}
                  data-testid="trace-time-mode-group"
                >
                  <FormControlLabel
                    value="session"
                    data-testid="trace-time-mode-session"
                    control={
                      <Radio size="small" inputProps={{ "aria-label": "Session time" }} />
                    }
                    label={<Typography sx={{ fontSize: 13 }}>Session (s)</Typography>}
                  />
                  <Tooltip
                    title={wallDisabledReason ?? ""}
                    disableHoverListener={wallDisabledReason === null}
                  >
                    <Box component="span">
                      <FormControlLabel
                        value="wall"
                        data-testid="trace-time-mode-wall"
                        disabled={wallDisabledReason !== null}
                        control={
                          <Radio
                            size="small"
                            inputProps={{ "aria-label": "Wall-clock time" }}
                          />
                        }
                        label={<Typography sx={{ fontSize: 13 }}>Wall clock</Typography>}
                      />
                    </Box>
                  </Tooltip>
                </RadioGroup>
              </FormControl>
              <TextField
                select
                fullWidth
                size="small"
                label="History window"
                value={historyWindow}
                disabled={mode === "fixed"}
                onChange={(e) => setHistoryWindow(Number(e.target.value) as HistoryWindow)}
                helperText={
                  mode === "fixed"
                    ? "Applies in Sequential mode"
                    : "Max rows retained at the tail"
                }
                data-testid="trace-history-window"
                sx={{ "& .MuiInputBase-root": { fontSize: 13 } }}
              >
                {HISTORY_WINDOW_OPTIONS.map((n) => (
                  <MenuItem
                    key={n}
                    value={n}
                    data-testid={`trace-history-window-${n}`}
                  >
                    {n.toLocaleString()} rows
                  </MenuItem>
                ))}
              </TextField>
            </Box>
          </Popover>
        </Box>
        <Box sx={RAIL_SLOT_SX}>
          <Tooltip title={catalogTooltip} placement="right">
            <IconButton
              size="small"
              aria-label={catalogActionLabel}
              aria-pressed={catalogLoaded}
              aria-haspopup="dialog"
              aria-expanded={Boolean(catalogAnchor)}
              onClick={(e) => setCatalogAnchor(e.currentTarget)}
              data-testid="trace-catalog-btn"
              sx={{ color: "text.secondary" }}
            >
              {/* VU-023: a loaded catalog is a plain dot; warnings carry "!" and a
                  failed import "✕" (the diagnostics' own glyphs), not only a colour. */}
              <Badge
                variant={badgeGlyph === "" ? "dot" : "standard"}
                badgeContent={badgeGlyph === "" ? undefined : badgeGlyph}
                overlap="circular"
                invisible={badgeTone === "hidden"}
                data-testid="trace-catalog-badge"
                data-tone={badgeTone}
                sx={{
                  "& .MuiBadge-badge": {
                    backgroundColor: badgeColorVar,
                    color: "var(--surface-canvas)",
                    minWidth: badgeGlyph === "" ? "6px" : "12px",
                    width: badgeGlyph === "" ? "6px" : "12px",
                    height: badgeGlyph === "" ? "6px" : "12px",
                    p: 0,
                    fontSize: 9,
                    fontWeight: 700,
                    lineHeight: 1,
                    borderRadius: "50%",
                  },
                }}
              >
                <MenuBookIcon fontSize="small" />
              </Badge>
            </IconButton>
          </Tooltip>
          <Popover
            open={Boolean(catalogAnchor)}
            anchorEl={catalogAnchor}
            onClose={() => setCatalogAnchor(null)}
            anchorOrigin={{ vertical: "center", horizontal: "right" }}
            transformOrigin={{ vertical: "center", horizontal: "left" }}
          >
            <Box sx={{ width: 300, p: "12px" }} data-testid="trace-catalog-popover">
              <Stack spacing={1.5}>
                <Typography
                  data-testid="trace-catalog-source"
                  sx={{ fontSize: 13, color: "text.primary" }}
                >
                  {catalogSourceLabel(catalog.source, catalog.sourceKind)}
                </Typography>
                <Typography
                  data-testid="trace-catalog-counts"
                  sx={{ fontSize: 12, color: "text.secondary" }}
                >
                  {catalogCountsLabel(catalog.serviceCount, catalog.signalCount)}
                </Typography>
                <Stack direction="row" spacing={1} flexWrap="wrap" useFlexGap>
                  <Button
                    size="small"
                    variant="outlined"
                    onClick={() => {
                      void catalogStore.importArxml();
                    }}
                    data-testid="trace-catalog-import"
                  >
                    Import ARXML or DBC…
                  </Button>
                  <Button
                    size="small"
                    variant="outlined"
                    disabled={catalog.sourceKind === "embedded" || !catalog.source}
                    onClick={() => {
                      void catalogStore.reload();
                    }}
                    data-testid="trace-catalog-reload"
                  >
                    Reload
                  </Button>
                </Stack>
                <FormControlLabel
                  control={
                    <Switch
                      size="small"
                      checked={catalogLoaded}
                      onChange={() => {
                        void catalogStore.toggleDecode();
                      }}
                      inputProps={{ "aria-label": "Decode" }}
                      data-testid="trace-catalog-decode"
                    />
                  }
                  label={<Typography sx={{ fontSize: 14 }}>Decode</Typography>}
                />
                <CanDatabaseList databases={catalog.databases} />
                <Box>
                  <Typography
                    sx={{ fontSize: 12, color: "text.secondary", mb: 0.5 }}
                  >
                    {catalogDiagCountLabel(catalog.errors, catalog.warnings)}
                  </Typography>
                  <Box
                    data-testid="trace-catalog-diagnostics"
                    sx={{
                      maxHeight: 250,
                      overflowY: "auto",
                      border: "1px solid var(--border)",
                      borderRadius: 1,
                      bgcolor: "var(--fill-subtle)",
                      p: "8px",
                    }}
                  >
                    {catalog.diagnostics.length === 0 ? (
                      <Typography sx={{ fontSize: 12, color: "text.secondary" }}>
                        {CATALOG_NO_DIAGNOSTICS}
                      </Typography>
                    ) : (
                      catalog.diagnostics.map((d, i) => (
                        <Stack
                          key={`${d.path}-${i}`}
                          direction="row"
                          spacing={1}
                          alignItems="flex-start"
                          sx={{
                            mb: i < catalog.diagnostics.length - 1 ? 0.75 : 0,
                          }}
                        >
                          <Box
                            component="span"
                            sx={{
                              fontSize: 12,
                              color:
                                d.severity === "error"
                                  ? "var(--error)"
                                  : d.severity === "warn"
                                    ? "var(--warning)"
                                    : "var(--info)",
                              flexShrink: 0,
                              lineHeight: 1.4,
                            }}
                            aria-label={d.severity}
                          >
                            {catalogSeverityGlyph(d.severity)}
                          </Box>
                          <Box sx={{ minWidth: 0, flex: 1 }}>
                            <Typography
                              sx={{
                                fontFamily: "var(--font-mono)",
                                fontSize: 11,
                                color: "text.secondary",
                                wordBreak: "break-all",
                              }}
                            >
                              {d.path}
                            </Typography>
                            <Typography sx={{ fontSize: 12, color: "text.primary" }}>
                              {d.message}
                            </Typography>
                          </Box>
                        </Stack>
                      ))
                    )}
                  </Box>
                </Box>
                {catalog.lastError ? (
                  <Alert severity="error" data-testid="trace-catalog-error">
                    {catalogLastErrorMessage(catalog.lastError)}
                  </Alert>
                ) : null}
              </Stack>
            </Box>
          </Popover>
        </Box>
        <Box sx={RAIL_SLOT_SX}>
          <Tooltip title={pauseLabel} placement="right">
            <IconButton
              size="small"
              aria-label={pauseLabel}
              aria-pressed={paused}
              onClick={togglePause}
              data-testid="trace-pause-btn"
              sx={{ color: paused ? "var(--warning)" : "text.secondary" }}
            >
              {paused ? <PlayArrowIcon fontSize="small" /> : <PauseIcon fontSize="small" />}
            </IconButton>
          </Tooltip>
        </Box>
        <Box sx={RAIL_SLOT_SX}>
          <Tooltip title={clearLabel} placement="right">
            <span>
              <IconButton
                size="small"
                aria-label={clearLabel}
                disabled={traceSummary.empty}
                onClick={() => {
                  // Clear keeps the session-scoped filter (like pins surviving
                  // filter round-trips — filter itself is not cleared here).
                  traceStore.clear();
                  setPinned(new Set());
                  setExpansion(null);
                }}
                data-testid="trace-clear-btn"
                sx={{ color: "text.secondary" }}
              >
                <DeleteSweepIcon fontSize="small" />
              </IconButton>
            </span>
          </Tooltip>
        </Box>
        <Box sx={RAIL_SLOT_SX}>
          <Tooltip title={exportLabel} placement="right">
            <span>
              <IconButton
                size="small"
                aria-label="Export buffered frames as pcap"
                disabled={traceSummary.empty || exportBusy}
                onClick={onExport}
                data-testid="trace-export-btn"
                sx={{ color: "text.secondary" }}
              >
                <DownloadIcon fontSize="small" />
              </IconButton>
            </span>
          </Tooltip>
        </Box>
      </Box>

      {/* Table region — interface *choice* lives in Settings (§4.3 / §5.7). */}
      <Box sx={TABLE_REGION_SX}>
        <TraceFilterBar applied={appliedExpr} onApply={applyExpr} />
        <TraceFileStrip active={active} />
        <Box sx={TABLE_INNER_SX}>
          {paused ? (
            <Box
              data-testid="trace-paused-rule"
              sx={{
                position: "absolute",
                top: 0,
                left: 0,
                right: 0,
                height: "2px",
                backgroundColor: "var(--warning)",
                zIndex: 3,
                pointerEvents: "none",
              }}
            />
          ) : null}
          {/* Top-right status chips: Filtered + Paused + Dropped + degraded link (§4.3 / §5.2). */}
          {showChipStack ? (
            <Stack
              spacing={1}
              alignItems="flex-end"
              sx={{ position: "absolute", top: 10, right: 20, zIndex: 3 }}
            >
              {filterActive && !fileMode ? (
                <FilteredChip
                  active={active}
                  projection={projection}
                  mode={mode}
                  pinned={pinned}
                  historyWindow={historyWindow}
                  filter={filter}
                />
              ) : null}
              {paused ? (
                <Chip
                  size="small"
                  variant="outlined"
                  label={`Paused · ${traceSummary.pausedBuffered} buffered`}
                  data-testid="trace-paused-chip"
                  sx={{
                    height: 22,
                    fontSize: 12,
                    color: "var(--warning)",
                    borderColor: "var(--warning)",
                    backgroundColor: "var(--surface-raised-2)",
                  }}
                />
              ) : null}
              <DroppedChip capturing={capturing} active={active} />
              {showRecordingChip ? (
                <Tooltip title={recording.path ?? "Recording"}>
                  <Chip
                    size="small"
                    variant="outlined"
                    label={recordingChipLabel(recording.frames)}
                    data-testid="trace-recording-chip"
                    sx={{
                      height: 22,
                      fontSize: 12,
                      color: "var(--error)",
                      borderColor: "var(--error)",
                      backgroundColor: "var(--surface-raised-2)",
                    }}
                  />
                </Tooltip>
              ) : null}
              {showLinkChip && linkStatus ? (
                <Tooltip title={linkStatus.detail ?? linkChipLabel(linkStatus.state)}>
                  <Chip
                    size="small"
                    variant="outlined"
                    label={linkChipLabel(linkStatus.state)}
                    data-testid="trace-link-chip"
                    sx={{
                      height: 22,
                      fontSize: 12,
                      color: chipColor,
                      borderColor: chipColor,
                      backgroundColor: "var(--surface-raised-2)",
                    }}
                  />
                </Tooltip>
              ) : null}
              {jumpNote ? (
                <Chip
                  size="small"
                  variant="outlined"
                  label={jumpNote}
                  title={jumpNote}
                  onDelete={() => setJumpNote(null)}
                  data-testid="trace-jump-note"
                  sx={{
                    height: 22,
                    fontSize: 12,
                    color: "var(--warning)",
                    borderColor: "var(--warning)",
                    backgroundColor: "var(--surface-raised-2)",
                    maxWidth: 520,
                    "& .MuiChip-label": { overflow: "hidden", textOverflow: "ellipsis" },
                  }}
                />
              ) : null}
              {exportResult ? (
                <Chip
                  size="small"
                  variant="outlined"
                  label={exportResult.message}
                  data-testid="trace-export-result"
                  sx={{
                    height: 22,
                    fontSize: 12,
                    color: exportResult.ok ? "var(--success)" : "var(--error)",
                    borderColor: exportResult.ok ? "var(--success)" : "var(--error)",
                    backgroundColor: "var(--surface-raised-2)",
                    maxWidth: 360,
                    "& .MuiChip-label": {
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                    },
                  }}
                />
              ) : null}
            </Stack>
          ) : null}
          {fileMode ? (
            <TraceFileTableRegion
              active={active}
              tableBase={tableBase}
              tableComponents={tableComponents}
              fixedHeaderContent={fixedHeaderContent}
              filterActive={filterActive}
            />
          ) : traceSummary.empty && !capturing ? (
            // DM-003: the first screen offers the demo and names droppable files.
            <WelcomePanel />
          ) : traceSummary.empty ? (
            <EmptyState
              text="No frames captured — start the capture or resume the trace"
              testId="trace-empty"
            />
          ) : (
            <TraceTableRegion
              active={active}
              projection={projection}
              mode={mode}
              pinned={pinned}
              historyWindow={historyWindow}
              filter={filter}
              filterActive={filterActive}
              tableBase={tableBase}
              tableComponents={tableComponents}
              fixedHeaderContent={fixedHeaderContent}
              scrollTarget={scrollTarget}
            />
          )}
          {filterColumn !== null ? (
            <TraceFilterPopover
              open={filterAnchor !== null}
              anchorEl={filterAnchor}
              column={filterColumn}
              options={filterOptions}
              committed={committedKeys(filter, filterColumn)}
              onApply={applyColumnFilter}
              onCancel={closeFilter}
            />
          ) : null}
        </Box>
      </Box>
    </Box>
  );
}
