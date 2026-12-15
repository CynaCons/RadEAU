/**
 * The Signals view's saved choices (SRS_visual_ui §4.3a, VU-039): side
 * panel widths, renderer, the panel toggles, and the plot options held by
 * the plot store (zoom mode, autoscale, markers, shared cursor, live
 * window). The plotted signals themselves are saved by the core from the
 * plot reports (VU-040), not here.
 */

import type { Interpolation } from "./engine/types";
import type { RendererPref } from "./ChartPane";
import {
  clampFftSize,
  DEFAULT_SPECTRUM_CONFIG,
  MAX_FFT_SIZE,
  MIN_FFT_SIZE,
  type FftWindow,
  type SpectrumConfig,
} from "./fft";
import { DEFAULT_LIVE_WINDOW_S, MIN_LIVE_WINDOW_S, plotStore, type PlotSnapshot, type ZoomMode } from "./plotState";
import { defaultWidths, parsePanelWidths, type PanelWidths } from "./signalLists";
import { parseBool, parseNumber, parseOneOf, uiSetting } from "../runtime/uiSettings";
import { shallowEqual } from "../runtime/useStoreSelector";

export const panelWidthsSetting = uiSetting<PanelWidths>("signals.panelWidths", defaultWidths(), parsePanelWidths, {
  sample: { explorer: 512, legend: 400 },
  equals: shallowEqual,
});

export const rendererSetting = uiSetting<RendererPref>(
  "signals.renderer",
  "auto",
  parseOneOf<RendererPref>(["auto", "webgl", "canvas"], "auto"),
  { sample: "canvas" },
);

export const explorerCollapsedSetting = uiSetting("signals.explorerCollapsed", false, parseBool(false), {
  sample: true,
});

export const idFormatSetting = uiSetting<"hex" | "dec">(
  "signals.idFormat",
  "hex",
  parseOneOf<"hex" | "dec">(["hex", "dec"], "hex"),
  { sample: "dec" },
);

export const legendVisibleSetting = uiSetting("signals.legendVisible", true, parseBool(true), { sample: false });

export const cursorValuesSetting = uiSetting("signals.cursorValues", true, parseBool(true), { sample: false });

/** Plot stroke width in CSS px (VU §6.1: 2). No control: a test setting for the GR-020 joins check. */
export const DEFAULT_LINE_WIDTH = 2;
export const lineWidthSetting = uiSetting("signals.lineWidth", DEFAULT_LINE_WIDTH, parseNumber(DEFAULT_LINE_WIDTH, 1, 8), {
  sample: 6,
});

export const signalsTabSetting = uiSetting<"time" | "fft">(
  "signals.tab",
  "time",
  parseOneOf<"time" | "fft">(["time", "fft"], "time"),
  { sample: "fft" },
);

export interface PlotOptions {
  readonly zoomMode: ZoomMode;
  readonly autoscale: boolean;
  readonly markers: boolean;
  /** GR-023: linear (default) or sample and hold. */
  readonly interpolation: Interpolation;
  readonly sharedCursor: boolean;
  readonly windowS: number;
}

export const DEFAULT_PLOT_OPTIONS: PlotOptions = {
  zoomMode: "x",
  autoscale: true,
  markers: false,
  interpolation: "linear",
  sharedCursor: true,
  windowS: DEFAULT_LIVE_WINDOW_S,
};

export function parsePlotOptions(v: unknown): PlotOptions {
  if (typeof v !== "object" || v === null) return DEFAULT_PLOT_OPTIONS;
  const o = v as Partial<Record<keyof PlotOptions, unknown>>;
  return {
    zoomMode: parseOneOf<ZoomMode>(["x", "y", "xy"], "x")(o.zoomMode),
    autoscale: parseBool(true)(o.autoscale),
    markers: parseBool(false)(o.markers),
    interpolation: parseOneOf<Interpolation>(["linear", "step"], "linear")(o.interpolation),
    sharedCursor: parseBool(true)(o.sharedCursor),
    windowS: parseNumber(DEFAULT_LIVE_WINDOW_S, MIN_LIVE_WINDOW_S, 86_400)(o.windowS),
  };
}

export const plotOptionsSetting = uiSetting<PlotOptions>("signals.plotOptions", DEFAULT_PLOT_OPTIONS, parsePlotOptions, {
  sample: { zoomMode: "xy", autoscale: false, markers: true, interpolation: "step", sharedCursor: false, windowS: 60 },
  equals: shallowEqual,
});

function optionsOf(s: PlotSnapshot): PlotOptions {
  return {
    zoomMode: s.zoomMode,
    autoscale: s.autoscale,
    markers: s.markers,
    interpolation: s.interpolation,
    sharedCursor: s.sharedCursor,
    windowS: s.windowS,
  };
}

/**
 * Two-way link between the saved options and the plot store: a loaded value
 * (start, reset) goes into the store, a user change in the store is saved.
 */
export function linkPlotOptions(): () => void {
  let applying = false;
  const apply = () => {
    const o = plotOptionsSetting.getSnapshot();
    const cur = optionsOf(plotStore.getSnapshot());
    if (shallowEqual(o, cur)) return;
    applying = true;
    try {
      if (o.zoomMode !== cur.zoomMode) plotStore.setZoomMode(o.zoomMode);
      if (o.autoscale !== cur.autoscale) plotStore.setAutoscale(o.autoscale);
      if (o.markers !== cur.markers) plotStore.setMarkers(o.markers);
      if (o.interpolation !== cur.interpolation) plotStore.setInterpolation(o.interpolation);
      if (o.sharedCursor !== cur.sharedCursor) plotStore.setSharedCursor(o.sharedCursor);
      if (o.windowS !== cur.windowS) plotStore.setWindow(o.windowS);
    } finally {
      applying = false;
    }
  };
  apply();
  const offSetting = plotOptionsSetting.subscribe(apply);
  const offStore = plotStore.subscribe(() => {
    if (!applying) plotOptionsSetting.set(optionsOf(plotStore.getSnapshot()));
  });
  return () => {
    offSetting();
    offStore();
  };
}

// ── FFT view (FF-002, FF-005) ───────────────────────────────────────────────

export function parseSpectrumConfig(v: unknown): SpectrumConfig {
  if (typeof v !== "object" || v === null) return DEFAULT_SPECTRUM_CONFIG;
  const o = v as Partial<Record<keyof SpectrumConfig, unknown>>;
  const d = DEFAULT_SPECTRUM_CONFIG;
  return {
    n: clampFftSize(parseNumber(d.n, MIN_FFT_SIZE, MAX_FFT_SIZE)(o.n)),
    autoRate: parseBool(d.autoRate)(o.autoRate),
    rate: parseNumber(d.rate, 0.001, 1e9)(o.rate),
    window: parseOneOf<FftWindow>(["hann", "rect"], d.window)(o.window),
  };
}

export const spectrumConfigSetting = uiSetting<SpectrumConfig>(
  "signals.fft",
  DEFAULT_SPECTRUM_CONFIG,
  parseSpectrumConfig,
  { sample: { n: 4096, autoRate: false, rate: 250, window: "rect" }, equals: shallowEqual },
);

/** The detached spectrum panel's place and size, CSS px (SRS_visual_ui §5.1). */
export interface PipGeometry {
  readonly x: number;
  readonly y: number;
  readonly w: number;
  readonly h: number;
}

export const DEFAULT_PIP: PipGeometry = { x: 48, y: 96, w: 440, h: 300 };
export const PIP_MIN = { w: 280, h: 180 } as const;
/** Pixels of the panel that always stay on screen. */
export const PIP_KEEP_PX = 64;

/**
 * Clamps a panel into the window (FF-005): at least the minimum size, no
 * larger than the window, at least 64 px on screen horizontally and
 * vertically, and the title bar never above the top edge (it is the only
 * drag handle).
 */
export function clampPip(g: PipGeometry, viewW: number, viewH: number): PipGeometry {
  const w = Math.max(PIP_MIN.w, Math.min(g.w, Math.max(PIP_MIN.w, viewW)));
  const h = Math.max(PIP_MIN.h, Math.min(g.h, Math.max(PIP_MIN.h, viewH)));
  const x = Math.min(Math.max(g.x, PIP_KEEP_PX - w), viewW - PIP_KEEP_PX);
  const y = Math.min(Math.max(g.y, 0), viewH - PIP_KEEP_PX);
  return { x, y, w, h };
}

export function parsePip(v: unknown): PipGeometry {
  if (typeof v !== "object" || v === null) return DEFAULT_PIP;
  const o = v as Partial<Record<keyof PipGeometry, unknown>>;
  return {
    x: parseNumber(DEFAULT_PIP.x, -1e5, 1e5)(o.x),
    y: parseNumber(DEFAULT_PIP.y, -1e5, 1e5)(o.y),
    w: parseNumber(DEFAULT_PIP.w, PIP_MIN.w, 1e5)(o.w),
    h: parseNumber(DEFAULT_PIP.h, PIP_MIN.h, 1e5)(o.h),
  };
}

export const spectrumPipSetting = uiSetting<PipGeometry>("signals.fftPip", DEFAULT_PIP, parsePip, {
  sample: { x: 300, y: 200, w: 600, h: 400 },
  equals: shallowEqual,
});

// ── Split view divider (MG-006) ─────────────────────────────────────────────

export const SPLIT_MIN = 0.15;
export const SPLIT_MAX = 0.85;
export const SPLIT_DEFAULT = 0.5;
/** Keyboard step of the grip. */
export const SPLIT_STEP = 0.05;
/** Each pane keeps at least this height, CSS px. */
export const SPLIT_MIN_PANE_PX = 80;

/**
 * Pane 1's share of the split height (MG-006): 15–85 %, and never less than
 * 80 px for either pane when `heightPx` (the two panes' height, the grip
 * excluded) is known. Too short for both rules: 50/50.
 */
export function clampSplit(share: number, heightPx?: number): number {
  if (!Number.isFinite(share)) return SPLIT_DEFAULT;
  let lo = SPLIT_MIN;
  let hi = SPLIT_MAX;
  if (heightPx !== undefined && heightPx > 0) {
    lo = Math.max(lo, SPLIT_MIN_PANE_PX / heightPx);
    hi = Math.min(hi, 1 - SPLIT_MIN_PANE_PX / heightPx);
    if (lo > hi) return SPLIT_DEFAULT;
  }
  return Math.min(hi, Math.max(lo, share));
}

/** Arrow keys on the focused grip: up shrinks pane 1, down grows it. */
export function splitKeyStep(key: string): number {
  return key === "ArrowUp" ? -SPLIT_STEP : key === "ArrowDown" ? SPLIT_STEP : 0;
}

/** The share after one key step (rounded to 0.1 % so float noise does not pile up). */
export function stepSplit(share: number, step: number, heightPx?: number): number {
  return clampSplit(Math.round((share + step) * 1000) / 1000, heightPx);
}

export const paneSplitSetting = uiSetting<number>(
  "signals.paneSplit",
  SPLIT_DEFAULT,
  parseNumber(SPLIT_DEFAULT, SPLIT_MIN, SPLIT_MAX),
  { sample: 0.3 },
);
