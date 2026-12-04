import {
  Box,
  ButtonBase,
  Chip,
  IconButton,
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
import LinkIcon from "@mui/icons-material/Link";
import MyLocationIcon from "@mui/icons-material/MyLocation";
import OpenWithIcon from "@mui/icons-material/OpenWith";
import PauseIcon from "@mui/icons-material/Pause";
import PlayArrowIcon from "@mui/icons-material/PlayArrow";
import RestartAltIcon from "@mui/icons-material/RestartAlt";
import ScatterPlotIcon from "@mui/icons-material/ScatterPlot";
import SettingsIcon from "@mui/icons-material/Settings";
import SplitscreenIcon from "@mui/icons-material/Splitscreen";
import SwapHorizIcon from "@mui/icons-material/SwapHoriz";
import SwapVertIcon from "@mui/icons-material/SwapVert";
import ViewSidebarIcon from "@mui/icons-material/ViewSidebar";
import { memo, useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import type { MouseEvent, ReactNode } from "react";
import { EmptyState } from "../components/EmptyState";
import { ChartPane, SIGNAL_DRAG_TYPE, type RendererPref } from "../graph/ChartPane";
import type { RendererKind } from "../graph/engine/types";
import { cursorStore, plotStore } from "../graph/plotState";
import { nearestIndex } from "../graph/viewport";
import { catalogStore } from "../runtime/catalogStore";
import type { CatalogService } from "../runtime/desktop";
import { isDesktop } from "../runtime/desktop";
import { signalId, signalSeries, type PlotSignal } from "../runtime/signalSeries";
import { useViewActive, useViewLifecycle } from "../shell/viewLifecycle";

const hex4 = (v: number) => `0x${v.toString(16).toUpperCase().padStart(4, "0")}`;
const hexKey = (v: number) => v.toString(16).padStart(4, "0");
const kebab = (s: string) => s.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`);

const RENDERER_PREF_KEY = "radeau.graph.renderer";

function loadRendererPref(): RendererPref {
  try {
    const v = localStorage.getItem(RENDERER_PREF_KEY);
    return v === "webgl" || v === "canvas" ? v : "auto";
  } catch {
    return "auto";
  }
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
}) {
  const { services, format, plotted } = props;
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(() => new Set());
  const [draggingKey, setDraggingKey] = useState<string | null>(null);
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
      {services.map((svc) => {
        const svcHex = hexKey(svc.serviceId);
        const svcKey = `svc-${svcHex}`;
        const svcOpen = expanded.has(svcKey);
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
                <ExpandMoreIcon sx={{ fontSize: 16, color: "var(--text-secondary)" }} />
              ) : (
                <ChevronRightIcon sx={{ fontSize: 16, color: "var(--text-secondary)" }} />
              )}
              <Typography sx={{ fontSize: 13, fontWeight: 500, ...ellipsisSx }}>{svc.name}</Typography>
              <Typography sx={{ ml: "auto", ...monoSx, fontSize: 12, color: "text.secondary" }}>
                {fmtId(svc.serviceId)}
              </Typography>
              <Typography sx={{ ...monoSx, fontSize: 11, color: "var(--text-tertiary)" }}>
                {events.length} ev
              </Typography>
            </ButtonBase>
            {svcOpen
              ? events.map((ev) => {
                  const evHex = hexKey(ev.eventId);
                  const evKey = `${svcKey}/ev-${evHex}`;
                  const evOpen = expanded.has(evKey);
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
                          <ExpandMoreIcon sx={{ fontSize: 16, color: "var(--text-secondary)" }} />
                        ) : (
                          <ChevronRightIcon sx={{ fontSize: 16, color: "var(--text-secondary)" }} />
                        )}
                        <Typography sx={{ fontSize: 13, ...ellipsisSx }}>{ev.name}</Typography>
                        <Typography sx={{ ml: "auto", ...monoSx, fontSize: 12, color: "text.secondary" }}>
                          {fmtId(ev.eventId)}
                        </Typography>
                      </ButtonBase>
                      {evOpen
                        ? ev.signals.map((sig) => {
                            const plot = toPlotSignal(svc, ev, sig);
                            const isPlotted = plotted.has(plot.id);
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
                                <DragIndicatorIcon sx={{ fontSize: 14, color: "var(--text-tertiary)" }} />
                                <Typography
                                  sx={{
                                    fontSize: 13,
                                    ...ellipsisSx,
                                    color: isPlotted ? plotStore.getSnapshot().colors.get(plot.id) : undefined,
                                    fontWeight: isPlotted ? 700 : 400,
                                  }}
                                >
                                  {sig.name}
                                </Typography>
                                {sig.unit !== "" ? (
                                  <Typography
                                    sx={{ ml: "auto", fontSize: 9.6, fontStyle: "italic", color: "text.secondary" }}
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

const LiveValue = memo(function LiveValue(props: { id: string }) {
  // Re-renders at the store's 10 Hz publish cadence, never per frame.
  useSyncExternalStore(signalSeries.subscribe, signalSeries.getPublishVersion);
  return (
    <Typography
      component="span"
      sx={{ fontSize: 11.2, fontWeight: 700, color: "var(--text-primary)", fontVariantNumeric: "tabular-nums" }}
    >
      {formatValue(signalSeries.lastValue(props.id))}
    </Typography>
  );
});

const CursorValue = memo(function CursorValue(props: { id: string }) {
  const idx = useCursorIndex();
  const v = idx >= 0 ? (signalSeries.column(props.id)?.[idx] ?? null) : null;
  return (
    <Typography
      component="span"
      sx={{ fontSize: 11.2, fontWeight: 700, color: "var(--accent-primary)", fontVariantNumeric: "tabular-nums" }}
    >
      {formatValue(v)}
    </Typography>
  );
});

const LegendRow = memo(function LegendRow(props: {
  signal: PlotSignal;
  color: string;
  hidden: boolean;
  pane: number;
  showCursor: boolean;
}) {
  const { signal, color, hidden, pane, showCursor } = props;
  return (
    <Box
      data-testid={`signals-legend-row-${kebab(signal.name)}`}
      draggable
      onDragStart={(e) => {
        e.dataTransfer.setData(SIGNAL_DRAG_TYPE, JSON.stringify(signal));
        e.dataTransfer.effectAllowed = "move";
      }}
      sx={{ height: 48, px: "8px", display: "flex", flexDirection: "column", justifyContent: "center", cursor: "grab" }}
    >
      <Stack direction="row" alignItems="center" spacing={0.5}>
        <Switch
          size="small"
          checked={!hidden}
          onChange={() => plotStore.toggleVisible(signal.id)}
          inputProps={{ "aria-label": `Show ${signal.name}` }}
          sx={{ ml: "-8px" }}
        />
        <Tooltip title={`${signal.serviceName} · ${signal.eventName} · pane ${pane}`}>
          <Typography sx={{ fontSize: 11.2, fontWeight: 700, color, flex: 1, minWidth: 0, ...ellipsisSx }}>
            {signal.name}
          </Typography>
        </Tooltip>
        <IconButton
          size="small"
          aria-label={`Remove ${signal.name}`}
          onClick={() => plotStore.remove(signal.id)}
          sx={{ p: "2px", color: "var(--text-secondary)", "& svg": { fontSize: 14 }, "&:hover": { color: "var(--error)" } }}
        >
          <CloseIcon />
        </IconButton>
      </Stack>
      <Stack direction="row" alignItems="baseline" spacing={0.5} sx={{ pl: "36px" }}>
        <LiveValue id={signal.id} />
        {showCursor ? (
          <>
            <Typography component="span" sx={{ fontSize: 11.2, color: "var(--text-tertiary)" }}>
              |
            </Typography>
            <CursorValue id={signal.id} />
          </>
        ) : null}
        <Typography sx={{ ml: "auto !important", fontSize: 9.6, fontStyle: "italic", color: "text.secondary" }}>
          {signal.unit}
        </Typography>
      </Stack>
    </Box>
  );
});

// ── View ─────────────────────────────────────────────────────────────────────

const LIFECYCLE = {
  onSuspend: () => signalSeries.setActive(false),
  onResume: () => signalSeries.setActive(true),
};

export function SignalsView() {
  useViewLifecycle("signals", LIFECYCLE);
  const viewActive = useViewActive("signals");
  const catalog = useSyncExternalStore(catalogStore.subscribe, catalogStore.getSnapshot);
  const plot = useSyncExternalStore(plotStore.subscribe, plotStore.getSnapshot);

  const [explorerCollapsed, setExplorerCollapsed] = useState(false);
  const [format, setFormat] = useState<"hex" | "dec">("hex");
  const [legendVisible, setLegendVisible] = useState(true);
  const [cursorValues, setCursorValues] = useState(true);
  const [tab, setTab] = useState<"time" | "fft">("time");
  const [configAnchor, setConfigAnchor] = useState<HTMLElement | null>(null);
  const [rendererPref, setRendererPref] = useState<RendererPref>(loadRendererPref);
  const [resetToken, setResetToken] = useState(0);
  const [renderers, setRenderers] = useState<Record<string, RendererKind>>({});
  const [windowText, setWindowText] = useState(String(plot.windowS));

  const split = plot.panes.length > 1;
  const panes = plot.panes;
  const allSignals = useMemo(() => {
    const seen = new Set<string>();
    return panes.flatMap((p) => p.signals).filter((s) => !seen.has(s.id) && Boolean(seen.add(s.id)));
  }, [panes]);
  const plotted = useMemo(() => new Set(allSignals.map((s) => s.id)), [allSignals]);

  // Feed the shared series store with the union of every pane's signals.
  useEffect(() => signalSeries.setSignals(allSignals), [allSignals]);
  useEffect(() => signalSeries.setActive(viewActive), [viewActive]);

  const onRenderer = useCallback((paneId: string, kind: RendererKind) => {
    setRenderers((prev) => (prev[paneId] === kind ? prev : { ...prev, [paneId]: kind }));
    window.dispatchEvent(new CustomEvent("radeau:renderer", { detail: { paneId, kind } }));
  }, []);
  const activeKinds = plot.panes.map((p) => renderers[p.id]).filter((k): k is RendererKind => k !== undefined);
  const accelerated = activeKinds.length > 0 && activeKinds.every((k) => k === "webgl2");

  const hasSignals = allSignals.length > 0;
  const desktop = isDesktop();
  const servicesWithSignals = catalog.services.filter((s) => s.events.some((e) => e.signals.length > 0));
  const signalTotal = servicesWithSignals.reduce(
    (n, s) => n + s.events.reduce((m, e) => m + e.signals.length, 0),
    0,
  );

  return (
    <Box sx={{ flex: 1, minHeight: 0, display: "flex", overflow: "hidden" }}>
      {/* ── Source explorer ─────────────────────────────────────────────── */}
      <Box
        data-testid="signals-explorer"
        sx={{
          width: explorerCollapsed ? 50 : 340,
          flexShrink: 0,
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
                {catalog.loaded ? `${signalTotal} signals` : ""}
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
              <SignalExplorer services={servicesWithSignals} format={format} plotted={plotted} />
            )}
          </>
        )}
      </Box>

      {/* ── Legend panel — exactly 180 px when empty (VU-011) ───────────── */}
      <Box
        data-testid="signals-legend-panel"
        sx={{
          width: hasSignals ? 240 : 180,
          flexShrink: 0,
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
              onClick={() => setCursorValues((v) => !v)}
            >
              <MyLocationIcon />
            </ToolIconButton>
          </Stack>
        </Box>
        <Box sx={{ flex: 1, minHeight: 0, position: "relative", overflowY: "auto" }} data-testid="signals-legend-list">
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
                />
              )),
            )
          ) : (
            <EmptyState text="No signals plotted — drag from the explorer" testId="signals-legend-empty" />
          )}
        </Box>
      </Box>

      {/* ── Plot stack ──────────────────────────────────────────────────── */}
      <Box
        data-testid="signals-plot-stack"
        sx={{ flex: 1, minWidth: 320, minHeight: 0, display: "flex", flexDirection: "column" }}
      >
        <Tabs
          value={tab}
          onChange={(_, v: "time" | "fft") => setTab(v)}
          sx={{
            minHeight: 36,
            height: 36,
            pl: "8px",
            borderBottom: "1px solid var(--border)",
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

        {/* ── Time panel — stays mounted (§5.1) ─────────────────────────── */}
        <Box
          data-testid="signals-time-panel"
          sx={{ flex: 1, minHeight: 0, display: tab === "time" ? "flex" : "none", flexDirection: "column" }}
        >
          <Stack
            direction="row"
            alignItems="center"
            spacing={1}
            sx={{ p: "8px", borderBottom: "1px solid var(--border)", flexShrink: 0, overflowX: "auto" }}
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
              onClick={() => plotStore.setPaused(!plot.paused)}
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
              title="Export plotted data"
              testId="plotter-export-btn"
              disabled
              disabledReason="CSV export of the visible window is not built yet (MG-004)"
            >
              <DownloadIcon />
            </ToolIconButton>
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
                try {
                  localStorage.setItem(RENDERER_PREF_KEY, v);
                } catch {
                  // Private window: the preference lasts for this session.
                }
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
              onClick={() => setLegendVisible((v) => !v)}
            >
              <ViewSidebarIcon />
            </ToolIconButton>
          </Stack>

          {/* Pane(s) */}
          <Box sx={{ flex: 1, minHeight: 0, display: "flex", flexDirection: "column", p: "8px" }}>
            {plot.panes.map((pane, i) => (
              <Box key={pane.id} sx={{ flex: 1, minHeight: 0, display: "flex", flexDirection: "column" }}>
                {i > 0 ? (
                  <Box
                    role="separator"
                    aria-label="Pane divider"
                    data-testid="signals-pane-splitter"
                    sx={{ height: "2px", bgcolor: "var(--border)", flexShrink: 0 }}
                  />
                ) : null}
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
            ))}
          </Box>
        </Box>

        {/* ── FFT panel — honest until v0.2.3 ───────────────────────────── */}
        <Box
          data-testid="signals-fft-panel"
          sx={{ flex: 1, minHeight: 0, display: tab === "fft" ? "flex" : "none", position: "relative" }}
        >
          <EmptyState
            text="The spectrum view is not built yet (planned v0.2.3, FF-001..005)"
            testId="signals-fft-empty"
          />
        </Box>
      </Box>
    </Box>
  );
}
