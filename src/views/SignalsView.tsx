import {
  Alert,
  Box,
  ButtonBase,
  Chip,
  IconButton,
  Menu,
  MenuItem,
  Popover,
  Stack,
  Switch,
  Tab,
  Tabs,
  TextField,
  ToggleButton,
  ToggleButtonGroup,
  Tooltip,
  Typography,
} from "@mui/material";
import AutorenewIcon from "@mui/icons-material/Autorenew";
import ChevronLeftIcon from "@mui/icons-material/ChevronLeft";
import ChevronRightIcon from "@mui/icons-material/ChevronRight";
import CloseIcon from "@mui/icons-material/Close";
import CropFreeIcon from "@mui/icons-material/CropFree";
import DeleteSweepIcon from "@mui/icons-material/DeleteSweep";
import DownloadIcon from "@mui/icons-material/Download";
import DragIndicatorIcon from "@mui/icons-material/DragIndicator";
import ExpandMoreIcon from "@mui/icons-material/ExpandMore";
import FitScreenIcon from "@mui/icons-material/FitScreen";
import ListAltIcon from "@mui/icons-material/ListAlt";
import GraphicEqIcon from "@mui/icons-material/GraphicEq";
import LinkIcon from "@mui/icons-material/Link";
import MyLocationIcon from "@mui/icons-material/MyLocation";
import OpenWithIcon from "@mui/icons-material/OpenWith";
import PauseIcon from "@mui/icons-material/Pause";
import PlayArrowIcon from "@mui/icons-material/PlayArrow";
import RestartAltIcon from "@mui/icons-material/RestartAlt";
import ScatterPlotIcon from "@mui/icons-material/ScatterPlot";
import StairsIcon from "@mui/icons-material/Stairs";
import SearchIcon from "@mui/icons-material/Search";
import SettingsIcon from "@mui/icons-material/Settings";
import SplitscreenIcon from "@mui/icons-material/Splitscreen";
import SwapHorizIcon from "@mui/icons-material/SwapHoriz";
import SwapVertIcon from "@mui/icons-material/SwapVert";
import ViewSidebarIcon from "@mui/icons-material/ViewSidebar";
import { Fragment, memo, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import type { DragEvent, KeyboardEvent, MouseEvent, PointerEvent, ReactNode } from "react";
import { EmptyState } from "../components/EmptyState";
import { ChartPane, SIGNAL_DRAG_TYPE, type RendererPref } from "../graph/ChartPane";
import {
  clampSplit,
  cursorValuesSetting,
  explorerCollapsedSetting,
  idFormatSetting,
  legendVisibleSetting,
  panelWidthsSetting,
  paneSplitSetting,
  rendererSetting,
  signalsTabSetting,
  spectrumConfigSetting,
  SPLIT_DEFAULT,
  SPLIT_MAX,
  SPLIT_MIN,
  splitKeyStep,
  stepSplit,
} from "../graph/signalsSettings";
import { exportPaneCsv, visibleCount } from "../graph/plotExport";
import { spectrumStore } from "../graph/fft";
import { SpectrumPanel, SpectrumPip } from "../graph/SpectrumView";
import { useUiSetting } from "../runtime/useUiSetting";
import type { RendererKind } from "../graph/engine/types";
import { cursorStore, plotStore, plottedPaths } from "../graph/plotState";
import {
  PANEL_LIMITS,
  PLOTTED_DRAG_TYPE,
  SEARCH_RENDER_CAP,
  capSignals,
  clampWidth,
  filterServices,
  queryWords,
  type PanelKey,
  type PanelWidths,
} from "../graph/signalLists";
import { nearestIndex } from "../graph/viewport";
import { CompuScalePanel } from "../graph/CompuScalePanel";
import { valueLabel, valueTableOf, type ValueTable } from "../graph/valueLabels";
import { CAN_SOURCE_BASE } from "../runtime/canServices";
import { catalogStore } from "../runtime/catalogStore";
import type { CatalogService, SignalKey } from "../runtime/desktop";
import { isDesktop, settingsGet } from "../runtime/desktop";
import { openRestoreNotes } from "../runtime/savedSettings";
import { signalId, signalSeries, type PlotSignal } from "../runtime/signalSeries";
import { useViewActive, useViewLifecycle } from "../shell/viewLifecycle";
import { pressedBarSx } from "../theme/stateCues";

const hex4 = (v: number) => `0x${v.toString(16).toUpperCase().padStart(4, "0")}`;
const hexKey = (v: number) => v.toString(16).padStart(4, "0");
/** CN-030: a CAN identifier as written: 3 hex digits, or 8 for a 29-bit one. */
function canIdLabel(frame: number, format: "hex" | "dec"): string {
  const id = frame % 0x8000_0000;
  if (format === "dec") return String(id);
  return `0x${id.toString(16).toUpperCase().padStart(frame >= 0x8000_0000 ? 8 : 3, "0")}`;
}
const kebab = (s: string) => s.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`);

/** VU-040: "Not restored, not in the network description any more:" and one path per line. */
function plotNoteText(notes: readonly string[]): string {
  const paths = notes.flatMap((n) => (n.split(": ")[1] ?? n).split(", "));
  return ["Not restored, no longer in the network description:", ...paths].join("\n");
}

function formatValue(v: number | null): string {
  if (v === null || !Number.isFinite(v)) return "--";
  const a = Math.abs(v);
  if (a !== 0 && (a >= 1e6 || a < 1e-3)) return v.toExponential(2);
  return Number(v.toFixed(a >= 100 ? 1 : 3)).toString();
}

// ── Shared styles ────────────────────────────────────────────────────────────

const smallToggleSx = {
  height: 22,
  px: "8px",
  py: 0,
  fontSize: 11,
  textTransform: "none",
  color: "text.secondary",
  "&.Mui-selected": { color: "var(--accent-primary)", bgcolor: "var(--fill-subtle)" },
} as const;

const monoSx = {
  fontFamily: "var(--font-mono)",
  fontVariantNumeric: "tabular-nums",
} as const;

const ellipsisSx = { overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" } as const;

/** Name cell: takes the room left and shortens with an ellipsis (GR-013). */
const nameCellSx = { ...ellipsisSx, minWidth: 0, flex: "0 1 auto" } as const;

/** Id, count and unit cells never wrap and never shrink (GR-013). */
const fixedCellSx = { whiteSpace: "nowrap", flexShrink: 0 } as const;

const iconFixedSx = { flexShrink: 0 } as const;

// ── Small building blocks ────────────────────────────────────────────────────

/** Icon-only toolbar control (§5.1): tooltip = aria-label; active toggles take
 * an accent-primary glyph over a fill-subtle fill; disabled keeps a tooltip
 * naming the precondition (§7.3). */
function ToolIconButton(props: {
  title: string;
  testId: string;
  onClick?: (e: MouseEvent<HTMLButtonElement>) => void;
  disabled?: boolean;
  disabledReason?: string;
  pressed?: boolean;
  glyphColor?: string;
  iconSize?: number;
  children: ReactNode;
}) {
  const { title, testId, onClick, disabled, disabledReason, pressed, glyphColor, iconSize, children } = props;
  const tooltip = disabled && disabledReason ? disabledReason : title;
  return (
    <Tooltip title={tooltip}>
      <span style={{ display: "inline-flex" }}>
        <IconButton
          size="small"
          onClick={onClick}
          disabled={disabled}
          aria-label={title}
          {...(pressed !== undefined ? { "aria-pressed": pressed } : {})}
          data-testid={testId}
          sx={{
            borderRadius: 1,
            p: "4px",
            color: glyphColor ?? (pressed ? "var(--accent-primary)" : "var(--text-secondary)"),
            bgcolor: pressed ? "var(--fill-subtle)" : "transparent",
            // VU-023: pressed also differs in shape: a 2 px bar along the foot.
            ...pressedBarSx(pressed === true),
            "& svg": { fontSize: iconSize ?? 18 },
          }}
        >
          {children}
        </IconButton>
      </span>
    </Tooltip>
  );
}

/** Full-height 1 px divider between toolbar clusters (§5.1). */
function ClusterDivider() {
  return <Box sx={{ width: "1px", alignSelf: "stretch", bgcolor: "var(--border)", flexShrink: 0 }} />;
}

/**
 * Drag handle on a side panel's right edge (GR-010): pointer drag within the
 * panel's limits, arrow keys step 16 px, double-click restores the default.
 * The width is saved when the gesture ends.
 */
function PanelResizeHandle(props: {
  panel: PanelKey;
  width: number;
  onWidth: (w: number) => void;
  /** Saves the panel's final width (passed, since state may not have settled). */
  onCommit: (panel: PanelKey, w: number) => void;
  label: string;
}) {
  const { panel, width, onWidth, onCommit, label } = props;
  const set = (w: number, commit: boolean) => {
    onWidth(w);
    if (commit) onCommit(panel, w);
  };
  const { min, max, def } = PANEL_LIMITS[panel];
  // A zero-width flex sibling between two panels with its 6 px grip centred
  // on the border: inside a panel it would sit under that panel's native
  // scrollbar, which takes the press in WebKitGTK.
  return (
    <Box sx={{ position: "relative", width: 0, flexShrink: 0, zIndex: 3 }}>
      <Box
        role="separator"
        aria-orientation="vertical"
        aria-label={label}
        aria-valuemin={min}
        aria-valuemax={max}
        aria-valuenow={width}
        tabIndex={0}
        title={`${label} — drag to resize, double-click to reset`}
        data-testid={`signals-${panel}-resize`}
        // Without this the press starts a text selection or drags the current
        // one, and the browser cancels the pointer stream.
        onMouseDown={(e: MouseEvent<HTMLDivElement>) => e.preventDefault()}
        onDragStart={(e: DragEvent<HTMLDivElement>) => e.preventDefault()}
        onPointerDown={(e: PointerEvent<HTMLDivElement>) => {
          if (e.button !== 0) return;
          e.preventDefault();
          const d = { x: e.clientX, w: width, last: width };
          // Window listeners, as the chart pan does: the pointer leaves the
          // 6 px grip at once.
          const onMove = (ev: globalThis.PointerEvent) => {
            d.last = clampWidth(panel, d.w + ev.clientX - d.x);
            set(d.last, false);
          };
          const onEnd = () => {
            window.removeEventListener("pointermove", onMove);
            window.removeEventListener("pointerup", onEnd);
            window.removeEventListener("pointercancel", onEnd);
            onCommit(panel, d.last);
          };
          window.addEventListener("pointermove", onMove);
          window.addEventListener("pointerup", onEnd);
          window.addEventListener("pointercancel", onEnd);
        }}
        onDoubleClick={() => set(def, true)}
        onKeyDown={(e: KeyboardEvent<HTMLDivElement>) => {
          const step = e.key === "ArrowLeft" ? -16 : e.key === "ArrowRight" ? 16 : 0;
          if (step === 0) return;
          e.preventDefault();
          set(clampWidth(panel, width + step), true);
        }}
        sx={{
          position: "absolute",
          top: 0,
          bottom: 0,
          left: -3,
          width: 6,
          zIndex: 2,
          cursor: "col-resize",
          touchAction: "none",
          userSelect: "none",
          "&:hover, &:focus-visible, &:active": { bgcolor: "var(--accent-primary)", opacity: 0.5 },
        }}
      />
    </Box>
  );
}

/** Height of the split grip's hit area, CSS px; its rule is 2 px. */
const SPLIT_GRIP_PX = 4;

/**
 * MG-006: the rule between the two panes is a resize grip. The drag shows
 * live and is saved on release; double-click goes back to 50/50; arrow keys
 * step 5 % while it has focus.
 */
function PaneSplitGrip(props: {
  share: number;
  /** The two panes' height, the grip excluded (0 before the first layout). */
  heightPx: number;
  /** Top of pane 1, viewport px (read at the press). */
  paneTop: () => number;
  onLive: (share: number | null) => void;
  onCommit: (share: number) => void;
}) {
  const { share, heightPx, paneTop, onLive, onCommit } = props;
  const h = heightPx > 0 ? heightPx : undefined;
  const pct = Math.round(share * 100);
  return (
    <Box
      role="separator"
      aria-orientation="horizontal"
      aria-label="Pane divider"
      aria-valuemin={Math.round(SPLIT_MIN * 100)}
      aria-valuemax={Math.round(SPLIT_MAX * 100)}
      aria-valuenow={pct}
      tabIndex={0}
      title={`Pane 1 ${pct} % — drag to resize, double-click for 50/50`}
      data-testid="signals-pane-splitter"
      data-share={share.toFixed(3)}
      // As the side panel handles: no text selection, no native drag.
      onMouseDown={(e: MouseEvent<HTMLDivElement>) => e.preventDefault()}
      onDragStart={(e: DragEvent<HTMLDivElement>) => e.preventDefault()}
      onPointerDown={(e: PointerEvent<HTMLDivElement>) => {
        if (e.button !== 0) return;
        e.preventDefault();
        e.currentTarget.focus();
        const top = paneTop();
        let last = share;
        // Window listeners: the pointer leaves the 4 px grip at once.
        const onMove = (ev: globalThis.PointerEvent) => {
          if (!h) return;
          last = clampSplit((ev.clientY - top - SPLIT_GRIP_PX / 2) / h, h);
          onLive(last);
        };
        const onEnd = () => {
          window.removeEventListener("pointermove", onMove);
          window.removeEventListener("pointerup", onEnd);
          window.removeEventListener("pointercancel", onEnd);
          onLive(null);
          onCommit(last);
        };
        window.addEventListener("pointermove", onMove);
        window.addEventListener("pointerup", onEnd);
        window.addEventListener("pointercancel", onEnd);
      }}
      onDoubleClick={() => onCommit(SPLIT_DEFAULT)}
      onKeyDown={(e: KeyboardEvent<HTMLDivElement>) => {
        const step = splitKeyStep(e.key);
        if (step === 0) return;
        e.preventDefault();
        onCommit(stepSplit(share, step, h));
      }}
      sx={{
        height: SPLIT_GRIP_PX,
        flexShrink: 0,
        cursor: "row-resize",
        touchAction: "none",
        userSelect: "none",
        display: "flex",
        alignItems: "center",
        "&::before": { content: '""', flex: 1, height: "2px", bgcolor: "var(--border)" },
        "&:hover::before, &:focus-visible::before, &:active::before": { bgcolor: "var(--accent-primary)" },
      }}
    />
  );
}

// ── Explorer ─────────────────────────────────────────────────────────────────

function toPlotSignal(
  svc: CatalogService,
  ev: CatalogService["events"][number],
  sig: CatalogService["events"][number]["signals"][number],
): PlotSignal {
  return {
    id: signalId(svc.serviceId, ev.eventId, sig.name),
    service: svc.serviceId,
    event: ev.eventId,
    signal: sig.name,
    name: sig.name,
    unit: sig.unit,
    eventName: ev.name,
    serviceName: svc.name,
  };
}

function SignalExplorer(props: {
  services: readonly CatalogService[];
  format: "hex" | "dec";
  plotted: ReadonlySet<string>;
  /** While a search is active every matching service and event is open. */
  searching: boolean;
}) {
  const { services, format, plotted, searching } = props;
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(() => new Set());
  const [draggingKey, setDraggingKey] = useState<string | null>(null);
  // GR-026: one compu scale panel for the list, opened from a signal row's button.
  const [compu, setCompu] = useState<{ anchor: HTMLElement; plot: PlotSignal; table: ValueTable } | null>(null);
  const allServices = useSyncExternalStore(catalogStore.subscribe, catalogStore.getSnapshot).services;
  const fmtId = (v: number) => (format === "hex" ? hex4(v) : String(v));
  const toggle = (key: string) =>
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  // Open the first service with signals so the tree is never a wall of rows.
  useEffect(() => {
    const first = services.find((s) => s.events.some((e) => e.signals.length > 0));
    if (!first) return;
    const svcKey = `svc-${hexKey(first.serviceId)}`;
    const ev = first.events.find((e) => e.signals.length > 0);
    setExpanded((prev) =>
      prev.size > 0 ? prev : new Set([svcKey, ...(ev ? [`${svcKey}/ev-${hexKey(ev.eventId)}`] : [])]),
    );
  }, [services]);

  return (
    <Box
      sx={{ flex: 1, minHeight: 0, overflowY: "auto", py: "4px", userSelect: "none" }}
      data-testid="signals-explorer-tree"
    >
      {compu !== null ? (
        <CompuScalePanel
          anchor={compu.anchor}
          onClose={() => setCompu(null)}
          signal={compu.plot}
          table={compu.table}
          testId="signals-compu-panel-explorer"
        />
      ) : null}
      {services.map((svc) => {
        const svcHex = hexKey(svc.serviceId);
        const svcKey = `svc-${svcHex}`;
        const svcOpen = searching || expanded.has(svcKey);
        const events = svc.events.filter((e) => e.signals.length > 0);
        return (
          <Box key={svcKey}>
            <ButtonBase
              onClick={() => toggle(svcKey)}
              aria-expanded={svcOpen}
              data-testid={`signals-explorer-service-${svcHex}`}
              sx={{
                width: "100%",
                justifyContent: "flex-start",
                gap: "6px",
                height: 28,
                px: "8px",
                "&:hover": { bgcolor: "var(--fill-subtle)" },
              }}
            >
              {svcOpen ? (
                <ExpandMoreIcon sx={{ fontSize: 16, color: "var(--text-secondary)", ...iconFixedSx }} />
              ) : (
                <ChevronRightIcon sx={{ fontSize: 16, color: "var(--text-secondary)", ...iconFixedSx }} />
              )}
              <Typography sx={{ fontSize: 13, fontWeight: 500, ...nameCellSx }} title={svc.name}>
                {svc.name}
              </Typography>
              <Typography sx={{ ml: "auto", ...monoSx, fontSize: 12, color: "text.secondary", ...fixedCellSx }}>
                {svc.serviceId >= CAN_SOURCE_BASE ? "CAN" : fmtId(svc.serviceId)}
              </Typography>
              <Typography
                data-testid={`signals-explorer-service-count-${svcHex}`}
                sx={{ ...monoSx, fontSize: 11, color: "var(--text-tertiary)", ...fixedCellSx }}
              >
                {events.length} {svc.serviceId >= CAN_SOURCE_BASE ? "msg" : "ev"}
              </Typography>
            </ButtonBase>
            {svcOpen
              ? events.map((ev) => {
                  const evHex = hexKey(ev.eventId);
                  const evKey = `${svcKey}/ev-${evHex}`;
                  const evOpen = searching || expanded.has(evKey);
                  return (
                    <Box key={evKey}>
                      <ButtonBase
                        onClick={() => toggle(evKey)}
                        aria-expanded={evOpen}
                        data-testid={`signals-explorer-event-${svcHex}-${evHex}`}
                        sx={{
                          width: "100%",
                          justifyContent: "flex-start",
                          gap: "6px",
                          height: 26,
                          pl: "28px",
                          pr: "8px",
                          "&:hover": { bgcolor: "var(--fill-subtle)" },
                        }}
                      >
                        {evOpen ? (
                          <ExpandMoreIcon sx={{ fontSize: 16, color: "var(--text-secondary)", ...iconFixedSx }} />
                        ) : (
                          <ChevronRightIcon sx={{ fontSize: 16, color: "var(--text-secondary)", ...iconFixedSx }} />
                        )}
                        <Typography sx={{ fontSize: 13, ...nameCellSx }} title={ev.name}>
                          {ev.name}
                        </Typography>
                        <Typography
                          sx={{ ml: "auto", ...monoSx, fontSize: 12, color: "text.secondary", ...fixedCellSx }}
                        >
                          {svc.serviceId >= CAN_SOURCE_BASE
                            ? canIdLabel(ev.eventId, format)
                            : fmtId(ev.eventId)}
                        </Typography>
                      </ButtonBase>
                      {evOpen
                        ? ev.signals.map((sig) => {
                            const plot = toPlotSignal(svc, ev, sig);
                            const isPlotted = plotted.has(plot.id);
                            const table = valueTableOf(allServices, plot);
                            return (
                              <Box
                                key={plot.id}
                                draggable
                                title={`Drag onto a graph pane · double-click to plot in pane 1`}
                                onDragStart={(e) => {
                                  e.dataTransfer.setData(SIGNAL_DRAG_TYPE, JSON.stringify(plot));
                                  e.dataTransfer.setData("text/plain", `${svc.name}.${ev.name}.${sig.name}`);
                                  e.dataTransfer.effectAllowed = "copy";
                                  setDraggingKey(plot.id);
                                }}
                                onDragEnd={() => setDraggingKey(null)}
                                onDoubleClick={() => plotStore.assign("pane-1", plot)}
                                data-testid={`signals-explorer-signal-${svcHex}-${evHex}-${kebab(sig.name)}`}
                                data-plotted={isPlotted}
                                sx={{
                                  display: "flex",
                                  alignItems: "center",
                                  gap: "6px",
                                  height: 26,
                                  pl: "48px",
                                  pr: "8px",
                                  cursor: "grab",
                                  opacity: draggingKey === plot.id ? 0.4 : 1,
                                  "&:hover": { bgcolor: "var(--fill-subtle)" },
                                }}
                              >
                                <DragIndicatorIcon
                                  sx={{ fontSize: 14, color: "var(--text-tertiary)", ...iconFixedSx }}
                                />
                                <Typography
                                  title={sig.name}
                                  sx={{
                                    fontSize: 13,
                                    ...nameCellSx,
                                    color: isPlotted ? plotStore.getSnapshot().colors.get(plot.id) : undefined,
                                    fontWeight: isPlotted ? 700 : 400,
                                  }}
                                >
                                  {sig.name}
                                </Typography>
                                {table !== null ? (
                                  <Box sx={{ ml: "auto", display: "flex", ...fixedCellSx }}>
                                    <CompuScaleButton
                                      name={sig.name}
                                      testId={`signals-explorer-compu-${svcHex}-${evHex}-${kebab(sig.name)}`}
                                      onOpen={(anchor) => setCompu({ anchor, plot, table })}
                                    />
                                  </Box>
                                ) : null}
                                {sig.unit !== "" ? (
                                  <Typography
                                    sx={{
                                      ml: table !== null ? 0 : "auto",
                                      fontSize: 9.6,
                                      fontStyle: "italic",
                                      color: "text.secondary",
                                      ...fixedCellSx,
                                    }}
                                  >
                                    {sig.unit}
                                  </Typography>
                                ) : null}
                              </Box>
                            );
                          })
                        : null}
                    </Box>
                  );
                })
              : null}
          </Box>
        );
      })}
    </Box>
  );
}

// ── Source: a recording read whole, or the capture (GR-017) ────────────────

export function signalSourceLabel(file: string | null, reading: boolean): string {
  if (file === null) return "Capture";
  const name = file.split(/[\\/]/).pop() ?? file;
  return reading ? `Reading ${name}…` : `Recording ${name} · whole file`;
}

const SignalSource = memo(function SignalSource() {
  useSyncExternalStore(signalSeries.subscribe, signalSeries.getPublishVersion);
  const file = signalSeries.sourceFile;
  return (
    <Typography
      data-testid="signals-source"
      title={file ?? "Signals decoded from the frames the capture retains"}
      sx={{
        ml: "auto",
        pl: 1,
        fontSize: 12,
        color: "text.secondary",
        whiteSpace: "nowrap",
        overflow: "hidden",
        textOverflow: "ellipsis",
        minWidth: 0,
      }}
    >
      {signalSourceLabel(file, signalSeries.reading)}
    </Typography>
  );
});

// ── Legend: only the readout cells subscribe to the cursor (MG-003) ──────────

function useCursorIndex(): number {
  const { t } = useSyncExternalStore(cursorStore.subscribe, cursorStore.getSnapshot);
  return t === null ? -1 : nearestIndex(signalSeries.x, signalSeries.length, t);
}

const CursorReadout = memo(function CursorReadout() {
  const { t } = useSyncExternalStore(cursorStore.subscribe, cursorStore.getSnapshot);
  return (
    <Typography
      data-testid="signals-cursor-readout"
      sx={{ fontSize: 11.2, fontWeight: 700, color: "var(--accent-primary)", fontVariantNumeric: "tabular-nums" }}
    >
      {t === null ? "--" : `@${t.toFixed(3)}s`}
    </Typography>
  );
});

/** A legend number cell: one line, never cut (GR-026 moved compu texts to their own line). */
const legendValueSx = {
  fontSize: 11.2,
  fontWeight: 700,
  fontVariantNumeric: "tabular-nums",
  whiteSpace: "nowrap",
  flexShrink: 0,
} as const;

const LiveValue = memo(function LiveValue(props: { signal: PlotSignal }) {
  // Re-renders at the store's 10 Hz publish cadence, never per frame.
  useSyncExternalStore(signalSeries.subscribe, signalSeries.getPublishVersion);
  return (
    <Typography
      component="span"
      data-testid={`signals-legend-live-${kebab(props.signal.name)}`}
      sx={{ ...legendValueSx, color: "var(--text-primary)" }}
    >
      {formatValue(signalSeries.lastValue(props.signal.id))}
    </Typography>
  );
});

function useCursorValue(id: string): number | null {
  const idx = useCursorIndex();
  return idx >= 0 ? (signalSeries.column(id)?.[idx] ?? null) : null;
}

const CursorValue = memo(function CursorValue(props: { signal: PlotSignal }) {
  const v = useCursorValue(props.signal.id);
  return (
    <Typography
      component="span"
      data-testid={`signals-legend-cursor-${kebab(props.signal.name)}`}
      sx={{ ...legendValueSx, color: "var(--accent-primary)" }}
    >
      {formatValue(v)}
    </Typography>
  );
});

/**
 * GR-026: the compu scale texts of a legend row, on their own line under the
 * numbers: the live value's text, then the cursor's, each wrapping over the
 * whole row width instead of being cut. A click opens the compu scale panel.
 */
const CompuTexts = memo(function CompuTexts(props: {
  signal: PlotSignal;
  table: ValueTable;
  showCursor: boolean;
  onOpen: (el: HTMLElement) => void;
}) {
  const { signal, table, showCursor, onOpen } = props;
  useSyncExternalStore(signalSeries.subscribe, signalSeries.getPublishVersion);
  const cursor = useCursorValue(signal.id);
  const live = valueLabel(table, signalSeries.lastValue(signal.id));
  const atCursor = showCursor ? valueLabel(table, cursor) : null;
  const textSx = { fontSize: 11, fontFamily: "var(--font-mono)", overflowWrap: "anywhere", lineHeight: 1.35 } as const;
  return (
    <ButtonBase
      data-testid={`signals-legend-compu-${kebab(signal.name)}`}
      onClick={(e) => onOpen(e.currentTarget)}
      aria-label={`Compu scale of ${signal.name}`}
      sx={{
        display: "block",
        textAlign: "left",
        width: "100%",
        pl: "36px",
        pr: "4px",
        py: "1px",
        borderRadius: 1,
        "&:hover": { bgcolor: "var(--fill-subtle)" },
      }}
    >
      <Typography component="div" sx={{ ...textSx, color: "var(--text-primary)" }} data-testid={`signals-legend-compu-live-${kebab(signal.name)}`}>
        {live ?? "—"}
      </Typography>
      {atCursor !== null ? (
        <Typography component="div" sx={{ ...textSx, color: "var(--accent-primary)" }} data-testid={`signals-legend-compu-cursor-${kebab(signal.name)}`}>
          {atCursor}
        </Typography>
      ) : null}
    </ButtonBase>
  );
});

/** GR-024: the plotted signal's compu scale from the loaded catalog, or null. */
function useValueTable(signal: SignalKey): ValueTable | null {
  const { services } = useSyncExternalStore(catalogStore.subscribe, catalogStore.getSnapshot);
  return valueTableOf(services, signal);
}

/** The legend name's tooltip: where the signal comes from, and how to see its compu scale. */
export function legendNameTitle(signal: PlotSignal, pane: number, table: ValueTable | null): string {
  const head = `${signal.name} · ${signal.serviceName} · ${signal.eventName} · pane ${pane}`;
  if (table === null) return head;
  const n = table.entries.length + table.bitfield.length;
  return `${head} · compu scale of ${n} ${n === 1 ? "entry" : "entries"}: click the list button or the text to open it`;
}

/** GR-026: the button that opens a signal's compu scale panel (legend and signal list rows). */
function CompuScaleButton(props: { name: string; testId: string; onOpen: (el: HTMLElement) => void }) {
  return (
    <Tooltip title={`Compu scale of ${props.name}`}>
      <IconButton
        size="small"
        aria-label={`Compu scale of ${props.name}`}
        data-testid={props.testId}
        onClick={(e) => {
          e.stopPropagation();
          props.onOpen(e.currentTarget);
        }}
        onDoubleClick={(e) => e.stopPropagation()}
        sx={{ p: "2px", color: "var(--text-secondary)", borderRadius: 1, "& svg": { fontSize: 14 }, ...iconFixedSx }}
      >
        <ListAltIcon />
      </IconButton>
    </Tooltip>
  );
}

const LegendRow = memo(function LegendRow(props: {
  signal: PlotSignal;
  color: string;
  hidden: boolean;
  pane: number;
  showCursor: boolean;
  spectrum: boolean;
  /** Another plotted signal has the same name: the row says where this one is from. */
  namesake: boolean;
}) {
  const { signal, color, hidden, pane, showCursor, spectrum, namesake } = props;
  const table = useValueTable(signal);
  const [compuAnchor, setCompuAnchor] = useState<HTMLElement | null>(null);
  return (
    <Box
      data-testid={`signals-legend-row-${kebab(signal.name)}`}
      data-pane={pane}
      draggable
      onDragStart={(e) => {
        // MG-005: a plotted row moves its signal to the pane it is dropped on;
        // the extra type lets the plotted list ignore its own rows (GR-012).
        // A drag that starts in the compu scale panel (a portal) is a text selection, not this row.
        if (!(e.target instanceof Node) || !e.currentTarget.contains(e.target)) return;
        e.dataTransfer.setData(SIGNAL_DRAG_TYPE, JSON.stringify(signal));
        e.dataTransfer.setData(PLOTTED_DRAG_TYPE, signal.id);
        e.dataTransfer.effectAllowed = "move";
      }}
      sx={{
        minHeight: 48,
        py: table === null ? 0 : "4px",
        px: "8px",
        display: "flex",
        flexDirection: "column",
        justifyContent: "center",
        cursor: "grab",
        userSelect: "none",
      }}
    >
      <Stack direction="row" alignItems="center" spacing={0.5}>
        <Switch
          size="small"
          checked={!hidden}
          onChange={() => plotStore.toggleVisible(signal.id)}
          inputProps={{ "aria-label": `Show ${signal.name}` }}
          sx={{ ml: "-8px" }}
        />
        {/* FF-001: the spectrum toggle feeds the FFT tab's signal list. */}
        <Tooltip title={spectrum ? `Hide ${signal.name}'s spectrum` : `Show ${signal.name}'s spectrum`}>
          <IconButton
            size="small"
            aria-label={`Spectrum of ${signal.name}`}
            aria-pressed={spectrum}
            data-testid={`signals-legend-spectrum-${kebab(signal.name)}`}
            onClick={() => plotStore.setSpectrum(signal.id, !spectrum)}
            sx={{
              p: "2px",
              color: spectrum ? "var(--accent-primary)" : "var(--text-tertiary)",
              borderRadius: 1,
              ...pressedBarSx(spectrum),
              "& svg": { fontSize: 14 },
            }}
          >
            <GraphicEqIcon />
          </IconButton>
        </Tooltip>
        <Tooltip title={legendNameTitle(signal, pane, table)}>
          <Typography sx={{ fontSize: 11.2, fontWeight: 700, color, flex: 1, minWidth: 0, ...ellipsisSx }}>
            {signal.name}
          </Typography>
        </Tooltip>
        {table !== null ? (
          <CompuScaleButton
            name={signal.name}
            testId={`signals-legend-compu-button-${kebab(signal.name)}`}
            onOpen={setCompuAnchor}
          />
        ) : null}
        <IconButton
          size="small"
          aria-label={`Remove ${signal.name}`}
          onClick={() => plotStore.remove(signal.id)}
          sx={{ p: "2px", color: "var(--text-secondary)", "& svg": { fontSize: 14 }, "&:hover": { color: "var(--error)" } }}
        >
          <CloseIcon />
        </IconButton>
      </Stack>
      {namesake ? (
        <Typography
          sx={{ pl: "36px", fontSize: 9.6, color: "text.secondary", ...ellipsisSx }}
          data-testid={`signals-legend-origin-${kebab(signal.name)}`}
        >
          {signal.service >= CAN_SOURCE_BASE ? "CAN" : "SOME/IP"} · {signal.eventName}
        </Typography>
      ) : null}
      <Stack direction="row" alignItems="baseline" spacing={0.5} sx={{ pl: "36px", minWidth: 0 }}>
        <LiveValue signal={signal} />
        {showCursor ? (
          <>
            <Typography component="span" sx={{ fontSize: 11.2, color: "var(--text-tertiary)" }}>
              |
            </Typography>
            <CursorValue signal={signal} />
          </>
        ) : null}
        <Typography
          sx={{ ml: "auto !important", pl: 0.5, flexShrink: 0, fontSize: 9.6, fontStyle: "italic", color: "text.secondary" }}
        >
          {signal.unit}
        </Typography>
      </Stack>
      {table !== null ? (
        <>
          <CompuTexts signal={signal} table={table} showCursor={showCursor} onOpen={setCompuAnchor} />
          <CompuScalePanel
            anchor={compuAnchor}
            onClose={() => setCompuAnchor(null)}
            signal={signal}
            table={table}
            testId={`signals-compu-panel-${kebab(signal.name)}`}
          />
        </>
      ) : null}
    </Box>
  );
});

// ── View ─────────────────────────────────────────────────────────────────────

/** The detached spectrum keeps the samples coming while another view shows (FF-005). */
let pipShown = false;

const LIFECYCLE = {
  onSuspend: () => signalSeries.setActive(pipShown),
  onResume: () => signalSeries.setActive(true),
};

export function SignalsView() {
  useViewLifecycle("signals", LIFECYCLE);
  const viewActive = useViewActive("signals");
  const catalog = useSyncExternalStore(catalogStore.subscribe, catalogStore.getSnapshot);
  const plot = useSyncExternalStore(plotStore.subscribe, plotStore.getSnapshot);

  // VU-039: the view's choices come back at start (signalsSettings.ts).
  const [explorerCollapsed, setExplorerCollapsed] = useUiSetting(explorerCollapsedSetting);
  const [format, setFormat] = useUiSetting(idFormatSetting);
  const [legendVisible, setLegendVisible] = useUiSetting(legendVisibleSetting);
  const [cursorValues, setCursorValues] = useUiSetting(cursorValuesSetting);
  const [tab, setTab] = useUiSetting(signalsTabSetting);
  const [configAnchor, setConfigAnchor] = useState<HTMLElement | null>(null);
  // VU-040: plotted signals that did not come back at start, said once.
  const [plotNotes, setPlotNotes] = useState<string[]>([]);
  const openPlotNotes = useMemo(() => openRestoreNotes(plotNotes, plottedPaths(plot.panes)), [plotNotes, plot.panes]);
  const notesRead = useRef(false);
  useEffect(() => {
    if (!viewActive || !isDesktop() || notesRead.current) return;
    // The core restores the plot after the network description: ask at
    // once and again a little later.
    const read = () =>
      void settingsGet()
        .then((s) => {
          const notes = (s?.restoreNotes ?? []).filter((n) => n.startsWith("Plotted signals"));
          if (notes.length > 0) {
            notesRead.current = true;
            setPlotNotes(notes);
          }
        })
        .catch(() => undefined);
    read();
    const timers = [3_000, 10_000].map((ms) => window.setTimeout(read, ms));
    return () => timers.forEach((t) => window.clearTimeout(t));
  }, [viewActive]);
  const [rendererPref, setRendererPref] = useUiSetting(rendererSetting);
  const [resetToken, setResetToken] = useState(0);
  const [renderers, setRenderers] = useState<Record<string, RendererKind>>({});
  const [windowText, setWindowText] = useState(String(plot.windowS));
  const [query, setQuery] = useState("");
  const [legendDragOver, setLegendDragOver] = useState(false);
  // GR-010: side panel widths, restored from the last start.
  const [widths, setWidths] = useState<PanelWidths>(() => panelWidthsSetting.getSnapshot());
  useEffect(() => panelWidthsSetting.subscribe(() => setWidths(panelWidthsSetting.getSnapshot())), []);
  const widthsRef = useRef(widths);
  widthsRef.current = widths;
  const setPanelWidth = useCallback(
    (panel: PanelKey) => (w: number) => setWidths((prev) => (prev[panel] === w ? prev : { ...prev, [panel]: w })),
    [],
  );
  const commitWidths = useCallback(
    (panel: PanelKey, w: number) => panelWidthsSetting.set({ ...widthsRef.current, [panel]: w }),
    [],
  );

  const split = plot.panes.length > 1;
  const panes = plot.panes;
  // CN: a CAN and a SOME/IP signal can share a name; the legend then says which is which.
  const namesakes = useMemo(() => {
    const names = plot.panes.flatMap((p) => p.signals.map((sig) => sig.name));
    return new Set(names.filter((name, i) => names.indexOf(name) !== i));
  }, [plot.panes]);

  // MG-006: pane 1's share of the split, saved; a drag shows live.
  const [savedSplit, setSavedSplit] = useUiSetting(paneSplitSetting);
  const [liveSplit, setLiveSplit] = useState<number | null>(null);
  const paneAreaRef = useRef<HTMLDivElement | null>(null);
  const [paneAreaH, setPaneAreaH] = useState(0);
  useEffect(() => {
    const el = paneAreaRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => setPaneAreaH(el.clientHeight));
    ro.observe(el);
    setPaneAreaH(el.clientHeight);
    return () => ro.disconnect();
  }, []);
  // The panes' height: the area less its 8 px padding top and bottom and the grip.
  const splitH = Math.max(0, paneAreaH - 16 - SPLIT_GRIP_PX);
  const splitShare = clampSplit(liveSplit ?? savedSplit, splitH > 0 ? splitH : undefined);

  // MG-004: CSV of a pane's visible window.
  const [exportAnchor, setExportAnchor] = useState<HTMLElement | null>(null);
  const [exportNote, setExportNote] = useState<{ ok: boolean; text: string } | null>(null);
  useEffect(() => {
    if (!exportNote) return;
    const t = window.setTimeout(() => setExportNote(null), 8_000);
    return () => window.clearTimeout(t);
  }, [exportNote]);
  // A pane picked in the menu is exported once the menu has closed, so the
  // native save dialog never opens over a menu still on screen.
  const exportPending = useRef<number | null>(null);
  const runExport = useCallback((pane: number) => {
    void exportPaneCsv(pane).then((o) => {
      if (o.message === "export cancelled") return;
      setExportNote({ ok: o.ok, text: o.ok ? `Pane ${pane}: ${o.message}` : o.message });
    });
  }, []);
  const allSignals = useMemo(() => {
    const seen = new Set<string>();
    return panes.flatMap((p) => p.signals).filter((s) => !seen.has(s.id) && Boolean(seen.add(s.id)));
  }, [panes]);
  const plotted = useMemo(() => new Set(allSignals.map((s) => s.id)), [allSignals]);

  // Feed the shared series store with the union of every pane's signals.
  useEffect(() => signalSeries.setSignals(allSignals), [allSignals]);
  const [pipOpen, setPipOpen] = useState(false);
  useEffect(() => {
    pipShown = pipOpen;
    signalSeries.setActive(viewActive || pipOpen);
  }, [viewActive, pipOpen]);

  // FF-001..FF-005: the spectrum store computes only while a mount shows.
  const [spectrumConfig] = useUiSetting(spectrumConfigSetting);
  const spectrumIds = useMemo(
    () => allSignals.filter((s) => plot.spectrum.has(s.id)).map((s) => s.id),
    [allSignals, plot.spectrum],
  );
  useEffect(() => spectrumStore.setConfig(spectrumConfig), [spectrumConfig]);
  useEffect(() => spectrumStore.setSignals(spectrumIds), [spectrumIds]);
  useEffect(() => spectrumStore.setPaused(plot.paused), [plot.paused]);
  useEffect(() => spectrumStore.setActive((viewActive && tab === "fft") || pipOpen), [viewActive, tab, pipOpen]);

  const onRenderer = useCallback((paneId: string, kind: RendererKind) => {
    setRenderers((prev) => (prev[paneId] === kind ? prev : { ...prev, [paneId]: kind }));
    window.dispatchEvent(new CustomEvent("radeau:renderer", { detail: { paneId, kind } }));
  }, []);
  const activeKinds = plot.panes.map((p) => renderers[p.id]).filter((k): k is RendererKind => k !== undefined);
  const accelerated = activeKinds.length > 0 && activeKinds.every((k) => k === "webgl2");

  const hasSignals = allSignals.length > 0;
  const desktop = isDesktop();
  const servicesWithSignals = useMemo(
    () => catalog.services.filter((s) => s.events.some((e) => e.signals.length > 0)),
    [catalog.services],
  );
  // GR-011: a signal matches when its name contains every typed word.
  const words = useMemo(() => queryWords(query), [query]);
  const searching = words.length > 0;
  const search = useMemo(() => filterServices(servicesWithSignals, words), [servicesWithSignals, words]);
  const signalTotal = useMemo(
    () => (searching ? filterServices(servicesWithSignals, []).matches : search.matches),
    [searching, servicesWithSignals, search.matches],
  );
  const shownServices = useMemo(
    () => (searching && search.matches > SEARCH_RENDER_CAP ? capSignals(search.services, SEARCH_RENDER_CAP) : search.services),
    [searching, search],
  );

  // GR-012: the plotted list accepts catalog drags, not its own rows.
  const legendAccepts = (e: DragEvent<HTMLElement>) =>
    e.dataTransfer.types.includes(SIGNAL_DRAG_TYPE) && !e.dataTransfer.types.includes(PLOTTED_DRAG_TYPE);
  const onLegendDrop = (e: DragEvent<HTMLElement>) => {
    setLegendDragOver(false);
    if (!legendAccepts(e)) return;
    const raw = e.dataTransfer.getData(SIGNAL_DRAG_TYPE);
    if (!raw) return;
    e.preventDefault();
    try {
      const sig = JSON.parse(raw) as PlotSignal;
      // Already plotted: stays in its pane. New: the first pane.
      if (!plotted.has(sig.id)) plotStore.assign(plot.panes[0]?.id ?? "pane-1", sig);
    } catch {
      // Not a signal payload: ignore the drop.
    }
  };

  return (
    <Box sx={{ flex: 1, minHeight: 0, display: "flex", overflow: "hidden" }}>
      {/* ── Source explorer ─────────────────────────────────────────────── */}
      <Box
        data-testid="signals-explorer"
        sx={{
          width: explorerCollapsed ? 50 : widths.explorer,
          flexShrink: 0,
          position: "relative",
          borderRight: "1px solid var(--border)",
          bgcolor: "var(--surface-raised)",
          display: "flex",
          flexDirection: "column",
          minHeight: 0,
          overflow: "hidden",
        }}
      >
        {explorerCollapsed ? (
          <Stack alignItems="center" spacing={0.5} sx={{ pt: "8px" }}>
            <ToolIconButton
              title="Expand explorer"
              testId="signals-explorer-collapse-btn"
              onClick={() => setExplorerCollapsed(false)}
            >
              <ChevronRightIcon />
            </ToolIconButton>
            <ToolIconButton
              title={split ? "Merge plot panes" : "Split plot panes"}
              testId="signals-split-toggle"
              pressed={split}
              onClick={() => plotStore.setSplit(!split)}
            >
              <SplitscreenIcon />
            </ToolIconButton>
          </Stack>
        ) : (
          <>
            <Stack
              direction="row"
              alignItems="center"
              spacing={1}
              sx={{ p: "8px", borderBottom: "1px solid var(--border)", flexShrink: 0 }}
            >
              <ToggleButtonGroup
                size="small"
                exclusive
                value={format}
                onChange={(_, v: "hex" | "dec" | null) => {
                  if (v) setFormat(v);
                }}
                aria-label="Identifier format"
              >
                <ToggleButton value="hex" sx={smallToggleSx} data-testid="signals-format-hex">
                  Hex
                </ToggleButton>
                <ToggleButton value="dec" sx={smallToggleSx} data-testid="signals-format-dec">
                  Dec
                </ToggleButton>
              </ToggleButtonGroup>
              <Typography
                data-testid="signals-explorer-source"
                sx={{ fontSize: 11, color: "var(--text-tertiary)", flex: 1, minWidth: 0, ...ellipsisSx }}
                title={catalog.source}
              >
                {!catalog.loaded ? "" : searching ? `${search.matches} of ${signalTotal}` : `${signalTotal} signals`}
              </Typography>
              <ToolIconButton
                title={split ? "Merge plot panes" : "Split plot panes"}
                testId="signals-split-toggle"
                pressed={split}
                onClick={() => plotStore.setSplit(!split)}
              >
                <SplitscreenIcon />
              </ToolIconButton>
              <ToolIconButton
                title="Collapse explorer"
                testId="signals-explorer-collapse-btn"
                onClick={() => setExplorerCollapsed(true)}
              >
                <ChevronLeftIcon />
              </ToolIconButton>
            </Stack>
            {!desktop ? (
              <Box sx={{ flex: 1, position: "relative", px: "12px" }}>
                <EmptyState
                  text="Signals come from captured traffic — open the RadEAU desktop app"
                  testId="signals-explorer-desktop-only"
                />
              </Box>
            ) : !catalog.loaded || servicesWithSignals.length === 0 ? (
              <Box sx={{ flex: 1, position: "relative", px: "12px" }}>
                <EmptyState
                  text={
                    catalog.loaded
                      ? "The loaded catalog defines no event signals"
                      : "No catalog loaded — import an ARXML in the Trace view and turn decoding on"
                  }
                  testId="signals-explorer-empty"
                />
              </Box>
            ) : (
              <>
                <Box sx={{ px: "8px", py: "6px", borderBottom: "1px solid var(--border)", flexShrink: 0 }}>
                  <TextField
                    size="small"
                    fullWidth
                    placeholder="Search signals"
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Escape") {
                        e.preventDefault();
                        e.stopPropagation();
                        setQuery("");
                      }
                    }}
                    inputProps={{
                      "aria-label": "Search signals",
                      "data-testid": "signals-search-input",
                      spellCheck: false,
                    }}
                    InputProps={{
                      startAdornment: <SearchIcon sx={{ fontSize: 16, color: "var(--text-tertiary)", mr: "6px" }} />,
                      endAdornment: query !== "" ? (
                        <IconButton
                          size="small"
                          aria-label="Clear search"
                          data-testid="signals-search-clear"
                          onClick={() => setQuery("")}
                          sx={{ p: "2px", "& svg": { fontSize: 14 } }}
                        >
                          <CloseIcon />
                        </IconButton>
                      ) : null,
                      sx: { fontSize: 13, height: 30 },
                    }}
                    data-testid="signals-search"
                  />
                </Box>
                {searching && search.matches === 0 ? (
                  <Box sx={{ flex: 1, position: "relative", px: "12px" }}>
                    <EmptyState
                      text="No signal name contains every word — Escape clears the search"
                      testId="signals-search-empty"
                    />
                  </Box>
                ) : (
                  <SignalExplorer services={shownServices} format={format} plotted={plotted} searching={searching} />
                )}
                {searching && search.matches > SEARCH_RENDER_CAP ? (
                  <Typography
                    data-testid="signals-search-capped"
                    sx={{
                      px: "8px",
                      py: "4px",
                      fontSize: 11,
                      color: "var(--text-tertiary)",
                      borderTop: "1px solid var(--border)",
                      flexShrink: 0,
                    }}
                  >
                    Showing the first {SEARCH_RENDER_CAP} of {search.matches} matches — type more words to narrow
                  </Typography>
                ) : null}
              </>
            )}
          </>
        )}
      </Box>

      {!explorerCollapsed ? (
        <PanelResizeHandle
          panel="explorer"
          width={widths.explorer}
          onWidth={setPanelWidth("explorer")}
          onCommit={commitWidths}
          label="Resize signal list"
        />
      ) : null}

      {/* ── Legend panel — exactly 180 px when empty (VU-011) ───────────── */}
      <Box
        data-testid="signals-legend-panel"
        data-drag-over={legendDragOver}
        onDragOver={(e) => {
          if (!legendAccepts(e)) return;
          e.preventDefault();
          e.dataTransfer.dropEffect = "copy";
          setLegendDragOver(true);
        }}
        onDragLeave={(e) => {
          // Leaving into a child row is not leaving the list.
          if (e.relatedTarget instanceof Node && e.currentTarget.contains(e.relatedTarget)) return;
          setLegendDragOver(false);
        }}
        onDrop={onLegendDrop}
        sx={{
          width: hasSignals ? widths.legend : 180,
          flexShrink: 0,
          position: "relative",
          outline: legendDragOver ? "2px solid var(--accent-primary)" : "none",
          outlineOffset: "-2px",
          borderRight: "1px solid var(--border)",
          bgcolor: "var(--surface-raised)",
          display: legendVisible ? "flex" : "none",
          flexDirection: "column",
          minHeight: 0,
        }}
      >
        <Box sx={{ p: "8px", borderBottom: "1px solid var(--border)", flexShrink: 0 }}>
          <Stack direction="row" alignItems="center" spacing={1}>
            <Typography sx={{ fontSize: 12, color: "text.secondary" }} data-testid="signals-legend-count">
              Signals ({allSignals.length})
            </Typography>
            <Box sx={{ flex: 1 }} />
            <CursorReadout />
          </Stack>
          {openPlotNotes.length > 0 ? (
            <Alert
              severity="warning"
              icon={false}
              onClose={() => setPlotNotes([])}
              sx={{
                mt: 1,
                py: 0,
                px: 1,
                fontSize: 12,
                "& .MuiAlert-message": { minWidth: 0, overflow: "visible", whiteSpace: "pre-wrap", wordBreak: "break-word" },
              }}
              data-testid="signals-restore-notes"
            >
              {plotNoteText(openPlotNotes)}
            </Alert>
          ) : null}
          <Stack direction="row" justifyContent="flex-end" spacing={0.5}>
            <ToolIconButton
              title="Hide legend panel"
              testId="signals-legend-visibility-toggle"
              pressed={legendVisible}
              iconSize={14}
              onClick={() => setLegendVisible(false)}
            >
              <ViewSidebarIcon />
            </ToolIconButton>
            <ToolIconButton
              title={cursorValues ? "Hide cursor values" : "Show cursor values"}
              testId="signals-legend-cursor-toggle"
              pressed={cursorValues}
              iconSize={14}
              onClick={() => setCursorValues(!cursorValues)}
            >
              <MyLocationIcon />
            </ToolIconButton>
          </Stack>
        </Box>
        <Box
          sx={{
            flex: 1,
            minHeight: 0,
            position: "relative",
            overflowY: "auto",
            bgcolor: legendDragOver ? "var(--fill-subtle)" : undefined,
          }}
          data-testid="signals-legend-list"
        >
          {hasSignals ? (
            plot.panes.flatMap((pane, pi) =>
              pane.signals.map((s) => (
                <LegendRow
                  key={s.id}
                  signal={s}
                  color={plot.colors.get(s.id) ?? "var(--info)"}
                  hidden={plot.hidden.has(s.id)}
                  pane={pi + 1}
                  showCursor={cursorValues}
                  spectrum={plot.spectrum.has(s.id)}
                  namesake={namesakes.has(s.name)}
                />
              )),
            )
          ) : (
            <EmptyState text="No signals plotted — drag one here or onto the plot" testId="signals-legend-empty" />
          )}
        </Box>
      </Box>

      {legendVisible && hasSignals ? (
        <PanelResizeHandle
          panel="legend"
          width={widths.legend}
          onWidth={setPanelWidth("legend")}
          onCommit={commitWidths}
          label="Resize plotted signals list"
        />
      ) : null}

      {/* ── Plot stack ──────────────────────────────────────────────────── */}
      <Box
        data-testid="signals-plot-stack"
        sx={{ flex: 1, minWidth: 320, minHeight: 0, display: "flex", flexDirection: "column" }}
      >
        <Stack
          direction="row"
          alignItems="center"
          sx={{ borderBottom: "1px solid var(--border)", flexShrink: 0, pr: "12px", minWidth: 0 }}
        >
          <Tabs
            value={tab}
            onChange={(_, v: "time" | "fft") => setTab(v)}
            sx={{
              minHeight: 36,
              height: 36,
              pl: "8px",
              flexShrink: 0,
              "& .MuiTabs-indicator": { bgcolor: "var(--accent-primary)" },
            }}
          >
            <Tab
              label="Time"
              value="time"
              data-testid="signals-tab-time"
              sx={{ minHeight: 36, py: 0, minWidth: 64, fontSize: 13, textTransform: "none" }}
            />
            <Tab
              label="FFT"
              value="fft"
              data-testid="signals-tab-fft"
              sx={{ minHeight: 36, py: 0, minWidth: 64, fontSize: 13, textTransform: "none" }}
            />
          </Tabs>
          <SignalSource />
        </Stack>

        {/* ── Time panel — stays mounted (§5.1) ─────────────────────────── */}
        <Box
          data-testid="signals-time-panel"
          sx={{ flex: 1, minHeight: 0, display: tab === "time" ? "flex" : "none", flexDirection: "column" }}
        >
          <Stack
            direction="row"
            alignItems="center"
            // VU-049: the toolbar wraps; no control is ever off the edge.
            useFlexGap
            flexWrap="wrap"
            columnGap={1}
            rowGap={0.5}
            sx={{ p: "8px", borderBottom: "1px solid var(--border)", flexShrink: 0 }}
            data-testid="plotter-toolbar"
          >
            {/* Transport */}
            <Typography sx={{ fontSize: 12, fontWeight: 500, color: "text.secondary", whiteSpace: "nowrap" }}>
              {split ? "Panes 1–2" : "Pane 1"}
            </Typography>
            <ToolIconButton
              title={plot.paused ? "Resume plotting" : "Pause plotting"}
              testId="plotter-pause-btn"
              pressed={plot.paused}
              {...(plot.paused ? { glyphColor: "var(--warning)" } : {})}
              onClick={() =>
                plotStore.setPaused(
                  !plot.paused,
                  signalSeries.length > 0 ? signalSeries.x[signalSeries.length - 1] : -Infinity,
                )
              }
            >
              {plot.paused ? <PlayArrowIcon /> : <PauseIcon />}
            </ToolIconButton>
            <ClusterDivider />

            {/* Zoom mode — exclusive, default X */}
            <ToolIconButton
              title="Zoom X axis only"
              testId="plotter-zoom-mode-x"
              pressed={plot.zoomMode === "x"}
              onClick={() => plotStore.setZoomMode("x")}
            >
              <SwapHorizIcon />
            </ToolIconButton>
            <ToolIconButton
              title="Zoom Y axis only"
              testId="plotter-zoom-mode-y"
              pressed={plot.zoomMode === "y"}
              onClick={() => plotStore.setZoomMode("y")}
            >
              <SwapVertIcon />
            </ToolIconButton>
            <ToolIconButton
              title="Zoom both axes"
              testId="plotter-zoom-mode-xy"
              pressed={plot.zoomMode === "xy"}
              onClick={() => plotStore.setZoomMode("xy")}
            >
              <OpenWithIcon />
            </ToolIconButton>
            <ClusterDivider />

            {/* View */}
            <ToolIconButton
              title="Fit all (double-click the plot)"
              testId="plotter-fit-all-btn"
              disabled={!hasSignals}
              disabledReason="No signals plotted"
              onClick={() => plotStore.fitAll()}
            >
              <FitScreenIcon />
            </ToolIconButton>
            <ToolIconButton
              title="Window autoscale"
              testId="plotter-autoscale-toggle"
              pressed={plot.autoscale}
              onClick={() => plotStore.setAutoscale(!plot.autoscale)}
            >
              <CropFreeIcon />
            </ToolIconButton>
            <ToolIconButton
              title="Shared cursor"
              testId="plotter-shared-cursor-toggle"
              pressed={plot.sharedCursor}
              onClick={() => plotStore.setSharedCursor(!plot.sharedCursor)}
            >
              <LinkIcon />
            </ToolIconButton>
            <ToolIconButton
              title="Live follow"
              testId="plotter-live-follow-toggle"
              pressed={plot.live}
              onClick={() => plotStore.setLive(!plot.live)}
            >
              <AutorenewIcon />
            </ToolIconButton>
            <ToolIconButton
              title="Sample markers"
              testId="plotter-sample-markers-toggle"
              pressed={plot.markers}
              onClick={() => plotStore.setMarkers(!plot.markers)}
            >
              <ScatterPlotIcon />
            </ToolIconButton>
            <ToolIconButton
              title="Sample and hold (off: linear)"
              testId="plotter-sample-hold-toggle"
              pressed={plot.interpolation === "step"}
              onClick={() => plotStore.setInterpolation(plot.interpolation === "step" ? "linear" : "step")}
            >
              <StairsIcon />
            </ToolIconButton>
            <ClusterDivider />

            {/* Session */}
            <ToolIconButton
              title="Clear plotted data"
              testId="plotter-clear-btn"
              disabled={!hasSignals}
              disabledReason="No signals plotted"
              onClick={() => signalSeries.clear()}
            >
              <DeleteSweepIcon />
            </ToolIconButton>
            <ToolIconButton
              title="Reset renderer"
              testId="plotter-reset-renderer-btn"
              onClick={() => setResetToken((n) => n + 1)}
            >
              <RestartAltIcon />
            </ToolIconButton>
            <ToolIconButton
              title={split ? "Export a pane's visible window as CSV" : "Export the visible window as CSV"}
              testId="plotter-export-btn"
              disabled={!plot.panes.some((_, i) => visibleCount(plot, i + 1) > 0)}
              disabledReason="No visible signals plotted"
              onClick={(e) => (split ? setExportAnchor(e.currentTarget) : runExport(1))}
            >
              <DownloadIcon />
            </ToolIconButton>
            <Menu
              open={exportAnchor !== null}
              anchorEl={exportAnchor}
              onClose={() => setExportAnchor(null)}
              slotProps={{
                transition: {
                  onExited: () => {
                    const pane = exportPending.current;
                    exportPending.current = null;
                    if (pane !== null) runExport(pane);
                  },
                },
              }}
              data-testid="plotter-export-menu"
            >
              {plot.panes.map((p, i) => {
                const n = visibleCount(plot, i + 1);
                return (
                  <MenuItem
                    key={p.id}
                    dense
                    disabled={n === 0}
                    onClick={() => {
                      exportPending.current = i + 1;
                      setExportAnchor(null);
                    }}
                    data-testid={`plotter-export-pane-${i + 1}`}
                    sx={{ fontSize: 13 }}
                  >
                    {`Pane ${i + 1} — ${n} signal${n === 1 ? "" : "s"}`}
                  </MenuItem>
                );
              })}
            </Menu>
            {exportNote ? (
              <Typography
                data-testid="plotter-export-note"
                title={exportNote.text}
                sx={{
                  fontSize: 12,
                  whiteSpace: "nowrap",
                  color: exportNote.ok ? "var(--success)" : "var(--error)",
                  flexShrink: 0,
                }}
              >
                {exportNote.text}
              </Typography>
            ) : null}
            <ClusterDivider />

            {/* Config */}
            <ToolIconButton
              title="Plotter settings"
              testId="plotter-config-btn"
              onClick={(e) => setConfigAnchor(e.currentTarget)}
            >
              <SettingsIcon />
            </ToolIconButton>
            <Popover
              open={configAnchor !== null}
              anchorEl={configAnchor}
              onClose={() => setConfigAnchor(null)}
              anchorOrigin={{ vertical: "bottom", horizontal: "left" }}
            >
              <Box sx={{ width: 250, p: "12px" }} data-testid="plotter-config-menu">
                <TextField
                  size="small"
                  label="Live window (s)"
                  value={windowText}
                  onChange={(e) => setWindowText(e.target.value)}
                  onBlur={() => {
                    plotStore.setWindow(Number(windowText));
                    setWindowText(String(plotStore.getSnapshot().windowS));
                  }}
                  helperText="Visible span while live follow is on (min 5 s)"
                  inputProps={{ "aria-label": "Live window in seconds", sx: monoSx }}
                  data-testid="plotter-config-window-field"
                />
              </Box>
            </Popover>
            <ClusterDivider />

            {/* Renderer */}
            <Chip
              label={activeKinds.length === 0 ? "—" : accelerated ? "WebGL2" : "Canvas"}
              size="small"
              variant="outlined"
              data-testid="plotter-renderer-chip"
              sx={{
                height: 22,
                fontSize: 11,
                color: accelerated ? "var(--info)" : "var(--text-secondary)",
                borderColor: accelerated ? "var(--info)" : "var(--border)",
                flexShrink: 0,
              }}
            />
            <ToggleButtonGroup
              size="small"
              exclusive
              value={rendererPref}
              onChange={(_, v: RendererPref | null) => {
                if (!v) return;
                setRendererPref(v);
              }}
              aria-label="Renderer preference"
              sx={{ flexShrink: 0 }}
            >
              <ToggleButton value="auto" sx={smallToggleSx} data-testid="plotter-renderer-auto">
                Auto
              </ToggleButton>
              <ToggleButton value="webgl" sx={smallToggleSx} data-testid="plotter-renderer-webgl">
                WebGL
              </ToggleButton>
              <ToggleButton value="canvas" sx={smallToggleSx} data-testid="plotter-renderer-canvas">
                Canvas
              </ToggleButton>
            </ToggleButtonGroup>
            <ClusterDivider />

            {/* Layout */}
            <ToolIconButton
              title={legendVisible ? "Hide legend panel" : "Show legend panel"}
              testId="plotter-legend-toggle"
              pressed={legendVisible}
              onClick={() => setLegendVisible(!legendVisible)}
            >
              <ViewSidebarIcon />
            </ToolIconButton>
          </Stack>

          {/* Pane(s) */}
          <Box ref={paneAreaRef} sx={{ flex: 1, minHeight: 0, display: "flex", flexDirection: "column", p: "8px" }}>
            {plot.panes.map((pane, i) => (
              <Fragment key={pane.id}>
                {i > 0 ? (
                  <PaneSplitGrip
                    share={splitShare}
                    heightPx={splitH}
                    paneTop={() => (paneAreaRef.current?.getBoundingClientRect().top ?? 0) + 8}
                    onLive={setLiveSplit}
                    onCommit={(v) => setSavedSplit(clampSplit(v))}
                  />
                ) : null}
                <Box
                  data-testid={`signals-pane-box-${i + 1}`}
                  sx={{
                    flex: split ? `${i === 0 ? splitShare : 1 - splitShare} 1 0px` : 1,
                    minHeight: 0,
                    display: "flex",
                    flexDirection: "column",
                  }}
                >
                  <ChartPane
                    paneId={pane.id}
                    signals={pane.signals}
                    rendererPref={rendererPref}
                    resetToken={resetToken}
                    active={viewActive && tab === "time"}
                    onRenderer={onRenderer}
                    testId={`signals-time-pane-${i + 1}`}
                    emptyTestId={i === 0 ? "signals-time-empty" : `signals-time-empty-${i + 1}`}
                  />
                </Box>
              </Fragment>
            ))}
          </Box>
        </Box>

        {/* ── FFT panel — stays mounted (§5.1, FF-001) ───────────────────── */}
        <Box
          data-testid="signals-fft-panel"
          sx={{ flex: 1, minHeight: 0, display: tab === "fft" ? "flex" : "none", position: "relative" }}
        >
          <SpectrumPanel
            signals={allSignals}
            rendererPref={rendererPref}
            pipOpen={pipOpen}
            onDetach={() => setPipOpen(!pipOpen)}
          />
        </Box>
        {pipOpen ? <SpectrumPip rendererPref={rendererPref} onClose={() => setPipOpen(false)} /> : null}
      </Box>
    </Box>
  );
}
