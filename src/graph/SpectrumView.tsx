/**
 * The Signals view's FFT tab and its detached picture-in-picture panel
 * (SRS_graphing §9, SRS_visual_ui §5.1, FF-001..FF-005): a configuration
 * rail, the list of signals with their spectrum on, and the spectrum chart.
 * Both the tab and the panel mount `SpectrumChart` over the one result the
 * spectrum store computes.
 */
import CloseIcon from "@mui/icons-material/Close";
import DragIndicatorIcon from "@mui/icons-material/DragIndicator";
import PictureInPictureAltIcon from "@mui/icons-material/PictureInPictureAlt";
import RestartAltIcon from "@mui/icons-material/RestartAlt";
import {
  Box,
  Button,
  FormControl,
  FormControlLabel,
  IconButton,
  InputLabel,
  MenuItem,
  Select,
  Stack,
  Switch,
  TextField,
  Tooltip,
  Typography,
} from "@mui/material";
import { useEffect, useState, useSyncExternalStore } from "react";
import type { PointerEvent as ReactPointerEvent } from "react";
import { createPortal } from "react-dom";
import { EmptyState } from "../components/EmptyState";
import type { PlotSignal } from "../runtime/signalSeries";
import { useUiSetting } from "../runtime/useUiSetting";
import type { RendererPref } from "./ChartPane";
import { FFT_SIZES, spectrumCursor, spectrumStore } from "./fft";
import { plotStore } from "./plotState";
import {
  clampPip,
  PIP_MIN,
  spectrumConfigSetting,
  spectrumPipSetting,
  type PipGeometry,
} from "./signalsSettings";
import { formatDb, formatHz, SpectrumChart } from "./SpectrumChart";
import { pressedBarSx } from "../theme/stateCues";

const RAIL_PX = 260;
const LIST_PX = 200;
/** Below this panel width the rail and the list leave the plot no room. */
const NARROW = "@container (max-width: 759px)";

const captionSx = { fontSize: 11, color: "var(--text-secondary)", fontVariantNumeric: "tabular-nums" } as const;

function SpectrumRail(props: { pipOpen: boolean; onDetach: () => void; signals: readonly PlotSignal[] }) {
  const { pipOpen, onDetach, signals } = props;
  const [config, setConfig] = useUiSetting(spectrumConfigSetting);
  const result = useSyncExternalStore(spectrumStore.subscribe, spectrumStore.getSnapshot);
  const [rateText, setRateText] = useState(String(config.rate));
  useEffect(() => setRateText(String(config.rate)), [config.rate]);
  const est = result?.estimatedFs ?? null;
  const fs = config.autoRate ? est : config.rate;
  const peak = result?.series.reduce<(typeof result.series)[number] | null>(
    (best, s) => (best === null || s.peakDb > best.peakDb ? s : best),
    null,
  );
  const peakName = peak ? (signals.find((s) => s.id === peak.id)?.name ?? "") : "";
  const commitRate = () => {
    const v = Number(rateText);
    if (Number.isFinite(v) && v > 0) setConfig({ ...config, rate: v });
    else setRateText(String(config.rate));
  };
  return (
    <Stack
      data-testid="signals-fft-rail"
      spacing={1.5}
      sx={{
        width: RAIL_PX,
        flexShrink: 0,
        p: "12px",
        borderRight: "1px solid var(--border)",
        bgcolor: "var(--surface-raised)",
        overflowY: "auto",
      }}
    >
      <Stack direction="row" alignItems="center">
        <Typography sx={{ fontSize: 13, fontWeight: 600, flex: 1 }}>Spectrum</Typography>
        <Tooltip title={pipOpen ? "The spectrum is detached" : "Detach the spectrum into a floating panel"}>
          <span style={{ display: "inline-flex" }}>
            <IconButton
              size="small"
              aria-label="Detach spectrum"
              aria-pressed={pipOpen}
              data-testid="signals-fft-detach"
              onClick={onDetach}
              sx={{
                p: "4px",
                borderRadius: 1,
                color: pipOpen ? "var(--accent-primary)" : "var(--text-secondary)",
                bgcolor: pipOpen ? "var(--fill-subtle)" : "transparent",
                ...pressedBarSx(pipOpen),
                "& svg": { fontSize: 18 },
              }}
            >
              <PictureInPictureAltIcon />
            </IconButton>
          </span>
        </Tooltip>
      </Stack>
      <FormControlLabel
        control={
          <Switch
            size="small"
            checked={config.autoRate}
            onChange={(e) => setConfig({ ...config, autoRate: e.target.checked })}
            inputProps={{ "aria-label": "Auto sample rate" }}
            data-testid="signals-fft-auto-rate"
          />
        }
        label={<Typography sx={{ fontSize: 12 }}>Auto sample rate</Typography>}
        sx={{ ml: 0 }}
      />
      <TextField
        size="small"
        label="Sample rate (Hz)"
        type="number"
        value={config.autoRate ? (est === null ? "" : formatHz(est)) : rateText}
        disabled={config.autoRate}
        onChange={(e) => setRateText(e.target.value)}
        onBlur={commitRate}
        onKeyDown={(e) => {
          if (e.key === "Enter") commitRate();
        }}
        helperText={est === null ? "No estimate yet" : `Estimated ${formatHz(est)} Hz from the samples`}
        inputProps={{ "data-testid": "signals-fft-rate", min: 0 }}
      />
      <FormControl size="small">
        <InputLabel id="fft-n-label">Transform length</InputLabel>
        <Select
          labelId="fft-n-label"
          label="Transform length"
          value={FFT_SIZES.includes(config.n as (typeof FFT_SIZES)[number]) ? config.n : ""}
          onChange={(e) => setConfig({ ...config, n: Number(e.target.value) })}
          data-testid="signals-fft-n"
        >
          {FFT_SIZES.map((n) => (
            <MenuItem key={n} value={n}>
              {n}
            </MenuItem>
          ))}
        </Select>
      </FormControl>
      <Stack data-testid="signals-fft-resolution" spacing={0.25}>
        <Typography sx={captionSx}>
          fs/N = {fs ? `${formatHz(fs / config.n)} Hz` : "--"} per bin
        </Typography>
        <Typography sx={captionSx}>N/fs = {fs ? `${(config.n / fs).toPrecision(3)} s` : "--"} span</Typography>
      </Stack>
      <FormControl size="small">
        <InputLabel id="fft-window-label">Window</InputLabel>
        <Select
          labelId="fft-window-label"
          label="Window"
          value={config.window}
          onChange={(e) => setConfig({ ...config, window: e.target.value })}
          data-testid="signals-fft-window"
        >
          <MenuItem value="hann">Hann</MenuItem>
          <MenuItem value="rect">Rectangular</MenuItem>
        </Select>
      </FormControl>
      <Button
        size="small"
        variant="outlined"
        startIcon={<RestartAltIcon />}
        onClick={() => spectrumStore.resetY()}
        data-testid="signals-fft-reset-y"
        sx={{ alignSelf: "flex-start", textTransform: "none" }}
      >
        Reset Y
      </Button>
      <Typography data-testid="signals-fft-peak" sx={{ ...captionSx, color: "var(--text-primary)" }}>
        {peak ? `Peak ${formatHz(peak.peakHz)} Hz · ${formatDb(peak.peakDb)} dB${peakName ? ` (${peakName})` : ""}` : "Peak --"}
      </Typography>
    </Stack>
  );
}

function SpectrumRowValue(props: { id: string }) {
  const bin = useSyncExternalStore(spectrumCursor.subscribe, spectrumCursor.getSnapshot);
  const r = useSyncExternalStore(spectrumStore.subscribe, spectrumStore.getSnapshot);
  const v = bin === null ? undefined : r?.series.find((s) => s.id === props.id)?.db[bin];
  return (
    <Typography sx={{ fontSize: 10.4, color: "var(--text-secondary)", fontVariantNumeric: "tabular-nums", pl: "18px" }}>
      {v === undefined ? "--" : `${formatDb(v)} dB`}
    </Typography>
  );
}

function SpectrumSignals(props: { signals: readonly PlotSignal[] }) {
  const plot = useSyncExternalStore(plotStore.subscribe, plotStore.getSnapshot);
  const enabled = props.signals.filter((s) => plot.spectrum.has(s.id));
  return (
    <Box
      data-testid="signals-fft-signals"
      sx={{ width: LIST_PX, flexShrink: 0, borderRight: "1px solid var(--border)", overflowY: "auto" }}
    >
      <Typography sx={{ fontSize: 11.2, fontWeight: 700, px: "8px", py: "8px", color: "var(--text-secondary)" }}>
        Spectrum ({enabled.length})
      </Typography>
      {enabled.length === 0 ? (
        <Box sx={{ px: "8px" }}>
          <EmptyState text="No signal has its spectrum on. Turn it on with a signal's spectrum button in the plotted list." testId="signals-fft-signals-empty" />
        </Box>
      ) : (
        enabled.map((s) => (
          <Box key={s.id} data-testid={`signals-fft-row-${s.name}`} sx={{ px: "8px", py: "4px" }}>
            <Stack direction="row" alignItems="center" spacing={1}>
              <Box
                sx={{ width: 10, height: 10, borderRadius: "50%", bgcolor: plot.colors.get(s.id), flexShrink: 0 }}
              />
              <Typography
                sx={{
                  fontSize: 11.2,
                  fontWeight: 700,
                  color: plot.colors.get(s.id),
                  flex: 1,
                  minWidth: 0,
                  overflow: "hidden",
                  textOverflow: "ellipsis",
                  whiteSpace: "nowrap",
                }}
              >
                {s.name}
              </Typography>
              <IconButton
                size="small"
                aria-label={`Remove ${s.name} from the spectrum`}
                onClick={() => plotStore.setSpectrum(s.id, false)}
                sx={{ p: "2px", color: "var(--text-secondary)", "& svg": { fontSize: 12 } }}
              >
                <CloseIcon />
              </IconButton>
            </Stack>
            <SpectrumRowValue id={s.id} />
          </Box>
        ))
      )}
    </Box>
  );
}

/** The FFT tab: rail, enabled-signal list, spectrum chart. */
export function SpectrumPanel(props: {
  signals: readonly PlotSignal[];
  rendererPref: RendererPref;
  pipOpen: boolean;
  onDetach: () => void;
}) {
  const { signals, rendererPref, pipOpen, onDetach } = props;
  return (
    // VU-049: in a narrow panel the controls move above the plot, which keeps
    // the panel's width instead of becoming a strip beside them.
    <Box sx={{ flex: 1, minHeight: 0, minWidth: 0, containerType: "inline-size" }}>
      <Box sx={{ height: "100%", display: "flex", [NARROW]: { flexDirection: "column" } }}>
        <Box
          sx={{
            display: "contents",
            [NARROW]: {
              display: "flex",
              flexDirection: "column",
              maxHeight: "45%",
              flexShrink: 0,
              overflowY: "auto",
              borderBottom: "1px solid var(--border)",
              "& > div": { width: "100%", flexShrink: 0, overflow: "visible", borderRight: "none" },
            },
          }}
        >
          <SpectrumRail pipOpen={pipOpen} onDetach={onDetach} signals={signals} />
          <SpectrumSignals signals={signals} />
        </Box>
        <Box sx={{ flex: 1, minWidth: 0, minHeight: 0, display: "flex", p: "8px" }}>
          <SpectrumChart rendererPref={rendererPref} testId="signals-fft-chart" />
        </Box>
      </Box>
    </Box>
  );
}

const TITLE_PX = 36;
const GRIP_PX = 14;

/**
 * The detached spectrum (FF-005): portaled to the document root above all
 * view content, so switching views leaves it in place; dragged by its title
 * bar, resized by the corner grip, clamped into the window on load and on
 * every window resize, its geometry saved as a `ui` setting.
 */
export function SpectrumPip(props: { rendererPref: RendererPref; onClose: () => void }) {
  const { rendererPref, onClose } = props;
  const [saved, setSaved] = useUiSetting(spectrumPipSetting);
  const [geo, setGeo] = useState<PipGeometry>(() => clampPip(saved, window.innerWidth, window.innerHeight));
  useEffect(() => {
    const onResize = () => setGeo((g) => clampPip(g, window.innerWidth, window.innerHeight));
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  const startGesture = (e: ReactPointerEvent<HTMLElement>, mode: "move" | "resize") => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    const start = { x: e.clientX, y: e.clientY, g: geo };
    let last = geo;
    const onMove = (ev: PointerEvent) => {
      const dx = ev.clientX - start.x;
      const dy = ev.clientY - start.y;
      const next =
        mode === "move"
          ? { ...start.g, x: start.g.x + dx, y: start.g.y + dy }
          : { ...start.g, w: Math.max(PIP_MIN.w, start.g.w + dx), h: Math.max(PIP_MIN.h, start.g.h + dy) };
      last = clampPip(next, window.innerWidth, window.innerHeight);
      setGeo(last);
    };
    const onEnd = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onEnd);
      window.removeEventListener("pointercancel", onEnd);
      setSaved(last);
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onEnd);
    window.addEventListener("pointercancel", onEnd);
  };

  return createPortal(
    <Box
      data-testid="signals-fft-pip"
      role="dialog"
      aria-label="Spectrum"
      sx={{
        position: "fixed",
        left: geo.x,
        top: geo.y,
        width: geo.w,
        height: geo.h,
        zIndex: 1250,
        display: "flex",
        flexDirection: "column",
        bgcolor: "var(--surface-raised)",
        border: "1px solid var(--border)",
        boxShadow: 8,
      }}
    >
      <Stack
        direction="row"
        alignItems="center"
        spacing={0.5}
        data-testid="signals-fft-pip-title"
        onPointerDown={(e) => startGesture(e, "move")}
        sx={{
          height: TITLE_PX,
          flexShrink: 0,
          px: "6px",
          cursor: "move",
          userSelect: "none",
          touchAction: "none",
          bgcolor: "var(--surface-raised-2)",
          borderBottom: "1px solid var(--border)",
        }}
      >
        <DragIndicatorIcon sx={{ fontSize: 18, color: "var(--text-tertiary)" }} />
        <Typography sx={{ fontSize: 12, fontWeight: 600, flex: 1 }}>Spectrum</Typography>
        <IconButton
          size="small"
          aria-label="Close the spectrum panel"
          data-testid="signals-fft-pip-close"
          onPointerDown={(e) => e.stopPropagation()}
          onClick={onClose}
          sx={{ p: "2px", color: "var(--text-secondary)", "& svg": { fontSize: 16 } }}
        >
          <CloseIcon />
        </IconButton>
      </Stack>
      <Box sx={{ flex: 1, minHeight: 80, minWidth: 120, p: "8px", display: "flex" }}>
        <SpectrumChart rendererPref={rendererPref} testId="signals-fft-pip-chart" />
      </Box>
      <Box
        aria-label="Resize the spectrum panel"
        data-testid="signals-fft-pip-grip"
        onPointerDown={(e) => startGesture(e, "resize")}
        sx={{
          position: "absolute",
          right: 0,
          bottom: 0,
          width: GRIP_PX,
          height: GRIP_PX,
          cursor: "nwse-resize",
          touchAction: "none",
          background:
            "linear-gradient(135deg, transparent 0 45%, var(--text-tertiary) 45% 55%, transparent 55% 70%, var(--text-tertiary) 70% 80%, transparent 80%)",
        }}
      />
    </Box>,
    document.body,
  );
}
