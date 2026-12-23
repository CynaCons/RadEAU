/**
 * The one thin wrapper around every desktop-API call (PRD §3.6). In a plain
 * browser every function degrades to an inert no-op with a valid return value
 * (including valid unsubscribe handles), so the UI loads for component work
 * and E2E without a native build. No module outside this file may import
 * from @tauri-apps/api.
 */
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";

import type {
  CaptureLinkStatus,
  CaptureSessionInfo,
  CaptureSource,
  CaptureStats,
  CanInterfaceInfo,
  InterfaceInfo,
} from "./captureSource";
import { emptyByClass } from "./captureSource";
import {
  browserDependencyRows,
  type DependencyRow,
} from "./dependencyDisplay";
import { FrameBatchRaw, setSessionChannels, setSessionEndpoints, type SessionChannel, type SessionEndpoint } from "./frameModel";
import type { CaptureSettings, RestbusPreset, SavedSettings } from "./savedSettings";
import { DevGenMirror, profileRateAt, projectMirrorBatch, RateProfile } from "./devGenMirror";
import { graphStats, type GraphStats } from "./graphStats";
import type {
  CatalogAddResult,
  RestbusMessageSignals,
  RestbusStatus,
  RestbusTarget,
} from "./restbusDisplay";
import { PROTO_CLASS_COUNT } from "./wireCodes";

export type {
  CaptureLinkStatus,
  CaptureSessionInfo,
  CaptureSource,
  CaptureStats,
  InterfaceInfo,
} from "./captureSource";
export type { DependencyRow } from "./dependencyDisplay";

export type BuildProfile = "debug" | "release" | "browser";

/** Shape of the core `app_info` command (camelCase). */
export interface AppInfo {
  version: string;
  buildProfile: BuildProfile;
  os: string;
  devgenAvailable: boolean;
}

function browserAppInfo(): AppInfo {
  const envVersion =
    typeof import.meta !== "undefined"
      ? (import.meta.env?.["PACKAGE_VERSION"] as string | undefined)
      : undefined;
  return {
    version: envVersion && envVersion.length > 0 ? envVersion : "browser",
    buildProfile: "browser",
    os: typeof navigator !== "undefined" ? navigator.platform : "browser",
    devgenAvailable: true,
  };
}

/**
 * App identity from the core (`app_info`). Browser mode returns a local
 * fallback so About and Settings can render without a native build.
 */
export function appInfo(): Promise<AppInfo> {
  if (!isDesktop()) {
    return Promise.resolve(browserAppInfo());
  }
  return invoke<AppInfo>("app_info");
}

export function isDesktop(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export function minimizeWindow(): void {
  if (!isDesktop()) return;
  void getCurrentWindow()
    .minimize()
    .catch((err: unknown) => console.warn("Failed to minimize window", err));
}

export function toggleMaximizeWindow(): void {
  if (!isDesktop()) return;
  void getCurrentWindow()
    .toggleMaximize()
    .catch((err: unknown) => console.warn("Failed to toggle maximize window", err));
}

/** CP-025: the close button logs itself (on disk) before asking the window to close. */
export function closeWindow(): void {
  if (!isDesktop()) return;
  void (async () => {
    try {
      await invoke<void>("ui_close_clicked");
    } catch {
      // Logging must never block the close itself.
    }
    try {
      await getCurrentWindow().close();
    } catch (err: unknown) {
      console.warn("Failed to close window", err);
    }
  })();
}

/** VU-030: the user confirmed closing while work runs; the core closes the window. */
export function confirmCloseWindow(): void {
  if (!isDesktop()) return;
  void invoke<void>("ui_close_confirmed").catch((err: unknown) =>
    console.warn("Failed to close window", err),
  );
}

/** What would stop if the window closed now (payload of `window:close-confirm`). */
export interface CloseBusyWork {
  capture: boolean;
  restbus: boolean;
}

/** VU-030: fires when the core holds a window close for confirmation. */
export function onCloseConfirm(cb: (busy: CloseBusyWork) => void): () => void {
  if (!isDesktop()) return () => {};
  return listenEvent<CloseBusyWork>("window:close-confirm", cb);
}

/** VU-029 / AU-011: renderer frame-rate report, served to agents as `ui_stats`. */
export interface UiFrameStats {
  active: boolean;
  fps: number;
  longFrames: number;
  medianMs: number;
  maxMs: number;
  batchesPerSec: number;
  batchAgeMs: number | null;
  /** Raw animation frames per second (the display's refresh rate). */
  displayHz: number;
  /** Maximum frame rate in force; 0 = unlimited (LM-005). */
  maxFps: number;
  /** Chart engines and WebGL2 context-loss counters (GR-006), added on report. */
  graph?: GraphStats;
}

/** PF-006: used JS heap where the WebView exposes it (Chromium/WebView2 only). */
function jsHeapBytes(): number | undefined {
  const memory = (performance as Performance & { memory?: { usedJSHeapSize?: unknown } }).memory;
  const used = memory?.usedJSHeapSize;
  return typeof used === "number" && Number.isFinite(used) && used >= 0 ? Math.round(used) : undefined;
}

export function reportUiStats(stats: UiFrameStats): void {
  if (!isDesktop()) return;
  void invoke<void>("ui_stats_report", {
    stats: {
      ...stats,
      longFrames: Math.max(0, Math.round(stats.longFrames)),
      graph: graphStats(),
      jsHeapBytes: jsHeapBytes(),
    },
  }).catch(() => undefined);
}

/**
 * Subscribes to maximize-state changes; fires immediately with the current
 * state. Returns a valid unsubscribe in both environments.
 */
export function onMaximizedChange(cb: (maximized: boolean) => void): () => void {
  if (!isDesktop()) {
    cb(false);
    return () => {};
  }
  const win = getCurrentWindow();
  let disposed = false;
  let unlisten: (() => void) | null = null;
  void win
    .isMaximized()
    .then((m) => {
      if (!disposed) cb(m);
    })
    .catch((err: unknown) => console.warn("Failed to read maximize state", err));
  void win
    .onResized(() => {
      void win
        .isMaximized()
        .then((m) => {
          if (!disposed) cb(m);
        })
        .catch((err: unknown) => console.warn("Failed to read maximize state", err));
    })
    .then((u) => {
      if (disposed) u();
      else unlisten = u;
    })
    .catch((err: unknown) => console.warn("Failed to subscribe to window resize", err));
  return () => {
    disposed = true;
    unlisten?.();
  };
}

// ---------------------------------------------------------------------------
// Capture session + frame stream. Desktop: commands + the single batched
// event ("frames:batch", SRS_streaming.md §1) plus capture:session /
// capture:link. Browser: a TS mirror of the generator emits the same batch
// shape on the same cadence; sim is desktop-only.
// ---------------------------------------------------------------------------

const FRAME_EVENT = "frames:batch";
const SESSION_EVENT = "capture:session";
const CAPTURE_STATE_EVENT = "capture:state";
const LINK_EVENT = "capture:link";
const STATS_EVENT = "capture:stats";
const MIRROR_TICK_MS = 16;
const MIRROR_STATS_MS = 1000;

class MirrorCapture {
  private timer: ReturnType<typeof setInterval> | null = null;
  private statsTimer: ReturnType<typeof setInterval> | null = null;
  private gen: DevGenMirror | null = null;
  private seq = 0;
  private statsSeq = 0;
  private lastTick: number | null = null;
  private carry = 0;
  private t0 = 0;
  private received = 0;
  private emitted = 0;
  private byClass: number[] = emptyByClass();
  private subscribers = new Set<(b: FrameBatchRaw) => void>();
  private sessionSubs = new Set<(s: CaptureSessionInfo) => void>();
  private linkSubs = new Set<(s: CaptureLinkStatus) => void>();
  private statsSubs = new Set<(s: CaptureStats) => void>();

  start(profile: RateProfile): void {
    this.stop();
    this.gen = new DevGenMirror();
    this.seq = 0;
    this.statsSeq = 0;
    this.carry = 0;
    this.received = 0;
    this.emitted = 0;
    this.byClass = emptyByClass();
    const endpoints = [0, 1, 2, 3, 4].map((ep) => {
      const ip = `10.42.0.${11 + ep}`;
      return { name: ip, ip };
    });
    this.t0 = Date.now();
    const session: CaptureSessionInfo = {
      sourceKind: "devgen",
      scenario: null,
      endpoints,
      sessionEpochMs: this.t0,
      timestampSource: "host",
    };
    setSessionEndpoints(endpoints);
    for (const cb of this.sessionSubs) cb(session);
    for (const cb of this.linkSubs) cb({ state: "connected", detail: null });

    this.lastTick = this.t0;
    this.timer = setInterval(() => {
      const now = Date.now();
      const elapsedS = (now - this.t0) / 1000;
      const rate = profileRateAt(profile, elapsedS);
      const dt = Math.min(1, (now - (this.lastTick ?? now)) / 1000);
      this.lastTick = now;
      this.carry += rate * dt;
      const n = Math.floor(this.carry);
      this.carry -= n;
      if (n <= 0 || !this.gen) return; // an empty read never flushes a batch
      const rows = this.gen.genFrames(n, rate);
      const batch = projectMirrorBatch(this.seq, rows);
      this.seq += 1;
      this.received += rows.length;
      this.emitted += rows.length;
      for (const r of rows) {
        if (r.proto >= 0 && r.proto < PROTO_CLASS_COUNT) {
          this.byClass[r.proto]! += 1;
        }
      }
      for (const cb of this.subscribers) cb(batch);
    }, MIRROR_TICK_MS);

    this.statsTimer = setInterval(() => this.emitStats(), MIRROR_STATS_MS);
  }

  stop(): void {
    if (this.timer !== null) clearInterval(this.timer);
    this.timer = null;
    // Final truthful stats at stop (SP-010), then tear down the ticker.
    if (this.gen !== null) this.emitStats();
    if (this.statsTimer !== null) clearInterval(this.statsTimer);
    this.statsTimer = null;
    this.gen = null;
    setSessionEndpoints(null);
    setSessionChannels(null);
    for (const cb of this.linkSubs) cb({ state: "closed", detail: null });
  }

  private emitStats(): void {
    const stats: CaptureStats = {
      seq: this.statsSeq,
      elapsedS: (Date.now() - this.t0) / 1000,
      received: this.received,
      emitted: this.emitted,
      accumulatorDropped: 0,
      gapRecords: 0,
      gapDropped: 0,
      malformed: 0,
      kernelDropped: 0,
      byClass: this.byClass.slice(),
      recordingFrames: 0,
      recordingBytes: 0,
      recordingDropped: 0,
    };
    this.statsSeq += 1;
    for (const cb of this.statsSubs) cb(stats);
  }

  subscribe(cb: (b: FrameBatchRaw) => void): () => void {
    this.subscribers.add(cb);
    return () => this.subscribers.delete(cb);
  }

  subscribeSession(cb: (s: CaptureSessionInfo) => void): () => void {
    this.sessionSubs.add(cb);
    return () => this.sessionSubs.delete(cb);
  }

  subscribeLink(cb: (s: CaptureLinkStatus) => void): () => void {
    this.linkSubs.add(cb);
    return () => this.linkSubs.delete(cb);
  }

  subscribeStats(cb: (s: CaptureStats) => void): () => void {
    this.statsSubs.add(cb);
    return () => this.statsSubs.delete(cb);
  }
}

const mirror = new MirrorCapture();

function listenEvent<T>(event: string, cb: (payload: T) => void): () => void {
  if (!isDesktop()) return () => {};
  let disposed = false;
  let unlisten: (() => void) | null = null;
  const attempt = (left: number): void => {
    void listen<T>(event, (e) => cb(e.payload))
      .then((u) => {
        if (disposed) u();
        else unlisten = u;
      })
      .catch(() => {
        if (left > 0 && !disposed) setTimeout(() => attempt(left - 1), 50);
      });
  };
  attempt(5);
  return () => {
    disposed = true;
    unlisten?.();
  };
}

export function startCapture(source: CaptureSource): Promise<boolean> {
  if (!isDesktop()) {
    if (source.kind === "sim") {
      return Promise.reject(new Error("simulator link is desktop-app only"));
    }
    if (source.kind === "pcap") {
      return Promise.reject(new Error("pcap file is desktop-app only"));
    }
    if (source.kind === "pcapStream") {
      return Promise.reject(new Error("pcap stream is desktop-app only"));
    }
    if (source.kind === "live") {
      return Promise.reject(new Error("physical interface is desktop-app only"));
    }
    if (source.kind === "virtual") {
      return Promise.reject(new Error("virtual bus is desktop-app only"));
    }
    if (source.kind === "remote") {
      return Promise.reject(new Error("remote relay is desktop-app only"));
    }
    if (source.kind === "can") {
      return Promise.reject(new Error("CAN capture is desktop-app only"));
    }
    mirror.start(source.profile);
    return Promise.resolve(true);
  }
  return invoke<boolean>("capture_start", { source });
}

/** CN-043: the CAN interfaces of this machine (none outside Linux). */
export function listCanInterfaces(): Promise<CanInterfaceInfo[]> {
  if (!isDesktop()) {
    return Promise.reject(new Error("desktop app only"));
  }
  return invoke<CanInterfaceInfo[]>("capture_list_can_interfaces");
}

/**
 * Enumerates capture devices (CP-011). Browser mode rejects honestly.
 * Desktop rejects with a remedy message when Npcap/libpcap is missing.
 */
export function listInterfaces(): Promise<InterfaceInfo[]> {
  if (!isDesktop()) {
    return Promise.reject(new Error("desktop app only"));
  }
  return invoke<InterfaceInfo[]>("capture_list_interfaces");
}

export function stopCapture(): Promise<void> {
  if (!isDesktop()) {
    mirror.stop();
    return Promise.resolve();
  }
  setSessionEndpoints(null);
    setSessionChannels(null);
  return invoke<void>("capture_stop");
}

/**
 * Restores one backpressure credit (max 3 in flight). Called exactly once per
 * animation frame by the UI while a capture is live; a no-op in the browser.
 */
export function ackFrames(n: number): void {
  if (!isDesktop()) return;
  void invoke("ack_frames", { n }).catch(() => {
    // Stale acks after session stop are expected and ignored.
  });
}

/** Subscribes to batched frames; returns a valid unsubscribe in both modes. */
export function onFrameBatch(cb: (batch: FrameBatchRaw) => void): () => void {
  if (!isDesktop()) return mirror.subscribe(cb);
  return listenEvent<FrameBatchRaw>(FRAME_EVENT, cb);
}

/** Session metadata (endpoint table, scenario); no-op-safe in browser mode. */
export function onCaptureSession(cb: (session: CaptureSessionInfo) => void): () => void {
  if (!isDesktop()) return mirror.subscribeSession(cb);
  return listenEvent<CaptureSessionInfo>(SESSION_EVENT, (session) => {
    setSessionEndpoints(session.endpoints);
    setSessionChannels(session.channels);
    cb(session);
  });
}

/** Link-state transitions; no-op-safe in browser mode. */
export function onCaptureLink(cb: (status: CaptureLinkStatus) => void): () => void {
  if (!isDesktop()) return mirror.subscribeLink(cb);
  return listenEvent<CaptureLinkStatus>(LINK_EVENT, cb);
}

/** Capture statistics (1 Hz + once at stop); no-op-safe in browser mode. */
export function onCaptureStats(cb: (stats: CaptureStats) => void): () => void {
  if (!isDesktop()) return mirror.subscribeStats(cb);
  return listenEvent<CaptureStats>(STATS_EVENT, cb);
}

// AU-003: agent-driven capture sessions mirror into the same app state without
// issuing local capture_start / capture_stop commands.
export interface CaptureStateEvent {
  running: boolean;
  source: CaptureSource | null;
}

export function onCaptureState(cb: (state: CaptureStateEvent) => void): () => void {
  return listenEvent<CaptureStateEvent>(CAPTURE_STATE_EVENT, cb);
}

/** AU-003: the core's run state now (`capture:state` is not replayed). */
export interface CaptureStatusSnapshot extends CaptureStateEvent {
  stats: CaptureStats | null;
}

/**
 * AU-003: asks the core whether a capture runs, for a window that loaded
 * after an agent or a script started one. Browser mode: null (the mirror
 * capture lives in this page).
 */
export function captureStatus(): Promise<CaptureStatusSnapshot | null> {
  if (!isDesktop()) return Promise.resolve(null);
  return invoke<CaptureStatusSnapshot>("capture_status");
}

// ---------------------------------------------------------------------------
// Frame dissection (cold path). Desktop invokes `frame_detail`; browser mode
// rejects so the UI can show an honest empty state (SRS_visual_ui.md §5.2).
// ---------------------------------------------------------------------------

export interface FrameField {
  name: string;
  value: string;
  offset: number;
  len: number;
}

export interface FrameLayer {
  protocol: string;
  summary: string;
  fields: FrameField[];
}

export interface DecodedSignal {
  name: string;
  rawHex: string;
  rawDec: string;
  scaled: number;
  unit: string;
  /** Value-table (TEXTTABLE) label for the raw value, when the catalog has one. */
  label?: string | null;
}

export interface FrameDetail {
  idx: number;
  tS: number;
  /** Captured bytes (the length of `bytes`). */
  wireLen: number;
  /**
   * CP-026: length on the wire; above `wireLen` when the capture cut the
   * frame, whose first layer is then "Frame · n of m bytes captured".
   */
  origLen: number;
  payloadOffset: number;
  /** Wire order: Ethernet II → IPv4 → UDP → SOME/IP → SOME/IP-SD, or Ethernet II → gPTP. */
  layers: FrameLayer[];
  /** Full frame, uppercase hex, no separators. */
  bytes: string;
  /**
   * Catalog-decoded payload signals when the loaded catalog knows this
   * frame's (service, event); otherwise null (hex dump only).
   */
  decoded: DecodedSignal[] | null;
}

/**
 * Fetches a Wireshark-style layer dissection for one buffered frame.
 * Browser mode rejects with `"desktop app only"`. Core may reject with
 * `"frame no longer buffered"` or `"unknown frame"`.
 */
/** Round-trip record of one `frame_detail` call, readable at `window.__radeauFrameDetail`. */
export interface FrameDetailTiming {
  idx: number;
  /** `performance.now()` when the command was sent. */
  start: number;
  /** Round-trip in ms once settled. */
  ms: number | null;
  ok: boolean | null;
}

const FRAME_DETAIL_TIMINGS_KEPT = 20;
const frameDetailTimings: FrameDetailTiming[] = [];
(globalThis as { __radeauFrameDetail?: FrameDetailTiming[] }).__radeauFrameDetail =
  frameDetailTimings;

export function fetchFrameDetail(idx: number): Promise<FrameDetail> {
  if (!isDesktop()) {
    return Promise.reject(new Error("desktop app only"));
  }
  const rec: FrameDetailTiming = {
    idx,
    start: Math.round(performance.now()),
    ms: null,
    ok: null,
  };
  frameDetailTimings.push(rec);
  if (frameDetailTimings.length > FRAME_DETAIL_TIMINGS_KEPT) frameDetailTimings.shift();
  const settle = (ok: boolean) => {
    rec.ms = Math.round(performance.now() - rec.start);
    rec.ok = ok;
  };
  return invoke<FrameDetail>("frame_detail", { idx }).then(
    (detail) => {
      settle(true);
      return detail;
    },
    (err: unknown) => {
      settle(false);
      throw err;
    },
  );
}

// ---------------------------------------------------------------------------
// Service catalog. Desktop: catalog_model / catalog_load / catalog_unload /
// catalog_import / catalog_reload / catalog_diagnostics + catalog:state.
// Browser: every command rejects; the UI stays unloaded and uses the static
// SERVICES fallback in frameModel.
// ---------------------------------------------------------------------------

const CATALOG_STATE_EVENT = "catalog:state";

export interface CatalogSignal {
  name: string;
  byteOffset: number;
  byteLen: number;
  base: string;
  factor: number;
  offset: number;
  unit: string;
  /** TEXTTABLE compu scale: raw value (decimal string) → text; absent when none. */
  valueTable?: Record<string, string>;
  /** BITFIELD_TEXTTABLE: the label applies when `raw & mask == value`. */
  bitfield?: { mask: number; value: number; label: string }[];
}

export interface CatalogEvent {
  eventId: number;
  name: string;
  signals: CatalogSignal[];
}

export interface CatalogMethod {
  methodId: number;
  name: string;
}

/** SC-010: one SOME/IP eventgroup of a service, from the network description. */
export interface CatalogEventgroup {
  eventgroupId: number;
  name: string;
  /** Event ids (0x8000 set) the eventgroup carries, when listed. */
  eventIds: number[];
}

export interface CatalogService {
  serviceId: number;
  name: string;
  instanceId: number;
  majorVersion?: number;
  events: CatalogEvent[];
  methods: CatalogMethod[];
  /** SC-010; absent from older cores. */
  eventgroups?: CatalogEventgroup[];
}

/** CN-020: one message of a CAN database. `frame` has bit 31 set for a 29-bit identifier. */
export interface CatalogBusMessage {
  frame: number;
  name: string;
  length: number;
  signals: CatalogSignal[];
}

/** CN-020: a loaded DBC file. */
export interface CatalogDatabase {
  id: number;
  name: string;
  source: string;
  /** CN-024: the CAN channels it applies to; all when absent. */
  channels?: number[] | null;
  messages: CatalogBusMessage[];
}

export interface CatalogModel {
  loaded: boolean;
  source: string;
  services: CatalogService[];
  /** Absent from older cores. */
  databases?: CatalogDatabase[];
}

export type CatalogSourceKind = "embedded" | "file" | "env";

export type CatalogDiagnosticSeverity = "error" | "warn" | "info";

/** Per-element import diagnostic (SRS_protocols.md §4). */
export interface CatalogDiagnostic {
  severity: CatalogDiagnosticSeverity;
  path: string;
  message: string;
}

/** Successful catalog_import / catalog_reload summary. */
export interface CatalogImportSummary {
  source: string;
  services: number;
  signals: number;
  diagnostics: CatalogDiagnostic[];
  /** CN-020: set when a DBC file was imported. */
  database?: { id: number; name: string };
}

export interface CatalogStateEvent {
  loaded: boolean;
  serviceCount: number;
  signalCount: number;
  source: string;
  sourceKind: CatalogSourceKind;
  errors: number;
  warnings: number;
  lastError: string | null;
}

// Signal time series (GR-009). The core decodes catalog signals from the
// retained frame ring; the chart keeps its own history from incremental reads.

export interface SignalKey {
  service: number;
  event: number;
  signal: string;
}

export interface SignalQuery {
  keys: SignalKey[];
  after: number | null;
  generation: number | null;
}

export interface SignalBatch {
  t: number[];
  values: (number | null)[][];
  next: number | null;
  generation: number;
  reset: boolean;
  more: boolean;
  unknown: number[];
  /** GR-017: the recording read whole, when one is the source. */
  file?: string;
}

export function fetchSignalSamples(query: SignalQuery): Promise<SignalBatch> {
  if (!isDesktop()) {
    return Promise.reject(new Error("desktop app only"));
  }
  return invoke<SignalBatch>("signal_samples", { query });
}

export function fetchCatalogModel(): Promise<CatalogModel> {
  if (!isDesktop()) {
    return Promise.reject(new Error("desktop app only"));
  }
  return invoke<CatalogModel>("catalog_model");
}

export function catalogLoad(): Promise<void> {
  if (!isDesktop()) {
    return Promise.reject(new Error("desktop app only"));
  }
  return invoke<void>("catalog_load");
}

export function catalogUnload(): Promise<void> {
  if (!isDesktop()) {
    return Promise.reject(new Error("desktop app only"));
  }
  return invoke<void>("catalog_unload");
}

/**
 * Imports an ARXML extract. On success replaces the active catalog; on fatal
 * error rejects with the message and keeps the previous catalog.
 */
export function catalogImport(path: string, more?: string[]): Promise<CatalogImportSummary> {
  if (!isDesktop()) {
    return Promise.reject(new Error("desktop app only"));
  }
  return invoke<CatalogImportSummary>("catalog_import", more?.length ? { path, more } : { path });
}

/** Re-imports the current source. Rejects for embedded / browser. */
export function catalogReload(): Promise<CatalogImportSummary> {
  if (!isDesktop()) {
    return Promise.reject(new Error("desktop app only"));
  }
  return invoke<CatalogImportSummary>("catalog_reload");
}

/** Last import's diagnostics list. */
export function catalogDiagnostics(): Promise<CatalogDiagnostic[]> {
  if (!isDesktop()) {
    return Promise.reject(new Error("desktop app only"));
  }
  return invoke<CatalogDiagnostic[]>("catalog_diagnostics");
}

/** CN-020: removes a CAN database. */
export function catalogDatabaseRemove(id: number): Promise<void> {
  return invoke<void>("catalog_database_remove", { id });
}

/** CN-024: the CAN channels a database applies to; null is every channel. */
export function catalogDatabaseChannels(id: number, channels: number[] | null): Promise<void> {
  return invoke<void>("catalog_database_channels", { id, channels });
}

/**
 * Native open dialog for `.arxml` and `.dbc`. Returns null on cancel; rejects
 * when the dialog cannot run (browser / plugin unavailable).
 */
export async function pickArxmlFile(): Promise<string | string[] | null> {
  if (!isDesktop()) {
    return Promise.reject(new Error("desktop app only"));
  }
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const selected = await open({
      multiple: true,
      filters: [{ name: "AUTOSAR or CAN database", extensions: ["arxml", "dbc"] }],
    });
    if (typeof selected === "string" || Array.isArray(selected)) return selected;
    return null;
  } catch (err) {
    const msg =
      err instanceof Error ? err.message : typeof err === "string" ? err : String(err);
    return Promise.reject(new Error(msg || "open dialog unavailable"));
  }
}

/** Fires at startup and on each load/unload/import; no-op-safe in browser mode. */
export function onCatalogState(cb: (state: CatalogStateEvent) => void): () => void {
  return listenEvent<CatalogStateEvent>(CATALOG_STATE_EVENT, cb);
}

// ---------------------------------------------------------------------------
// Capture backends I (v0.1.6): dependency probes, diagnostics report, ring
// export, file dialogs, open_url. Browser mode stays honest — never fakes
// installed drivers or exported bytes.
// ---------------------------------------------------------------------------

const EXPORT_EVENT = "capture:export";
const REPLAY_POSITION_EVENT = "replay:position";
const REPLAY_SEEK_EVENT = "replay:seek";
// AU-023: an agent emptied the trace mid-capture (trace_clear).
const TRACE_CLEARED_EVENT = "trace:cleared";
const REPLAY_PREPARE_EVENT = "replay:prepare";
const REPLAY_OPENED_EVENT = "replay:opened";
const REPLAY_CLOSED_EVENT = "replay:closed";
/** TR-027: progress of a file-mode filter pass (`tracefile.rs`). */
const TRACE_FILE_FILTER_EVENT = "tracefile:filter";

export interface TraceFileFilterProgress {
  path: string;
  done: number;
  total: number;
}
const AUTOMATION_CLIENTS_EVENT = "automation:clients";

export interface ExportRingResult {
  frames: number;
  bytes: number;
  firstTsMs: number;
  lastTsMs: number;
}

export interface CaptureExportProgress {
  done: number;
  total: number;
}

// CP-020: replay prepare/open result from replay_open (camelCase).
export interface ReplayInfo {
  path: string;
  frames: number;
  firstTsNs: number;
  lastTsNs: number;
  durationNs: number;
  interfaces: string[];
  comment: string | null;
  cut: boolean;
  /** CP-041: the open summary (absent from builds before v0.1.45). */
  summary?: CaptureSummary;
  /** CP-043: the parts of a rotated recording opened as this one file. */
  set?: RecordingSet;
}

/** CP-043: a rotated recording read as one: parts in order, and where it stops short. */
export interface RecordingSet {
  parts: { path: string; firstFrame: number; frames: number }[];
  gaps: string[];
}

/** CP-041: what a capture file holds, like capinfos. */
export interface CaptureSummary {
  format: "pcap" | "pcapng" | "empty";
  compressed: boolean;
  fileBytes: number;
  sections: number;
  links: { name: string; linkType: number; linkName: string; section: number; read: boolean }[];
  skipped: { reason: string; linkType: number; frames: number }[];
  oversizeCut: number;
  comments: number;
  /** CN-007: a CAN log that was converted, and what was left out of it. */
  log?: LogSummary;
}

export interface LogSummary {
  format: string;
  skipped: { kind: string; count: number }[];
  stopped: string | null;
}

/** TR-025: the Trace's column filters, run in the core over a whole file. */
export interface FileFilter {
  services: string[] | null;
  names: string[] | null;
  protocols: number[] | null;
  dirs: string[] | null;
  /** TR-027: display filter expression, ANDed with the columns. */
  expr?: string | null;
}

/** TR-025: one page of rows of an opened capture file. */
export interface FilePage {
  path: string;
  frames: number;
  total: number;
  start: number;
  batch: FrameBatchRaw;
  endpoints: SessionEndpoint[];
  channels?: SessionChannel[];
  firstTsNs: number;
}

export interface FileDistinct {
  batch: FrameBatchRaw;
  counts: number[];
  endpoints: SessionEndpoint[];
  channels?: SessionChannel[];
}

export function traceFilePage(query: {
  path: string;
  start: number;
  count: number;
  filter: FileFilter | null;
}): Promise<FilePage> {
  if (!isDesktop()) return Promise.reject(new Error("desktop app only"));
  return invoke<FilePage>("trace_file_page", { query });
}

export function traceFileDistinct(query: { path: string; column: string }): Promise<FileDistinct> {
  if (!isDesktop()) return Promise.reject(new Error("desktop app only"));
  return invoke<FileDistinct>("trace_file_distinct", { query });
}

export function traceFileFrame(path: string, frame: number): Promise<FrameDetail> {
  if (!isDesktop()) return Promise.reject(new Error("desktop app only"));
  return invoke<FrameDetail>("trace_file_frame", { path, frame });
}

// CP-021/VU-028: replay:position payload driving the transport bar.
export interface ReplayPosition {
  state: "playing" | "paused" | "ended";
  tNs: number;
  frame: number;
  frames: number;
  durationNs: number;
  speed: number | null;
}

// CP-022: replay:seek payload; the UI clears its trace ring on receipt.
export interface ReplaySeek {
  tNs: number;
  frame: number;
}

export interface ReplayPrepareProgress {
  done: number;
  total: number;
}

export interface AutomationClientsEvent {
  count: number;
  lastMethod: string | null;
}

export type ReplaySpeed = 0.1 | 0.25 | 0.5 | 1 | 2 | 5 | 10 | null;

export type ExportJsonlFrom = { kind: "ring" } | { kind: "file"; path: string };

export type AnalysisFrom = { kind: "ring" } | { kind: "file"; path: string };

export interface AnalysisSections {
  overview?: boolean;
  someip?: boolean;
  sd?: boolean;
  ptp?: boolean;
  bursts?: boolean;
}

export interface AnalysisStats {
  count: number;
  meanNs: number;
  minNs: number;
  maxNs: number;
  p50Ns: number;
  p99Ns: number;
  stddevNs: number;
}

export interface AnalysisReport {
  source: AnalysisFrom;
  generatedAtMs: number;
  overview?: {
    frames: number;
    bytes: number;
    durationNs: number;
    firstNs: number;
    lastNs: number;
    protocols: {
      protocol: string;
      frames: number;
      bytes: number;
      share: number;
    }[];
    endpoints: {
      endpoint: string;
      kind: "ipv4" | "mac";
      framesSent: number;
      bytesSent: number;
      protocols: string[];
    }[];
    conversations: {
      a: string;
      b: string;
      transport: string;
      frames: number;
      bytes: number;
      firstNs: number;
      lastNs: number;
    }[];
  };
  someip?: {
    services: {
      service: number;
      method: number;
      serviceName?: string;
      methodName?: string;
      counts: {
        request: number;
        requestNoReturn: number;
        notification: number;
        response: number;
        error: number;
      };
      senders: {
        sender: string;
        count: number;
        period?: AnalysisStats;
        gaps: { atNs: number; gapNs: number }[];
        gapsTotal: number;
      }[];
      latency?: AnalysisStats;
      unanswered: number;
      errors: number;
    }[];
  };
  sd?: {
    instances: {
      service: number;
      instance: number;
      sender: string;
      offers: number;
      stopOffers: number;
      firstNs: number;
      lastNs: number;
      period?: AnalysisStats;
      lastTtl: number;
      reboots: number;
    }[];
    eventgroups: {
      service: number;
      instance: number;
      eventgroup: number;
      subscribes: number;
      acks: number;
      nacks: number;
    }[];
  };
  ptp?: {
    senders: {
      sender: string;
      sync: number;
      followUp: number;
      pdelayReq: number;
      pdelayResp: number;
      announce: number;
      syncPeriod?: AnalysisStats;
      grandmaster?: string;
    }[];
  };
  bursts?: {
    windowNs: 10000000;
    maxFrames: number;
    top: { startNs: number; frames: number }[];
  };
  overflow: {
    keysDropped: number;
  };
}

export interface ExportJsonlResult {
  frames: number;
  bytes: number;
  path: string;
}

const BROWSER_DIAG_REPORT = [
  "RadEAU diagnostic report",
  "mode       browser",
  "build      frontend only",
  "log path   (desktop app only)",
  "",
  "Dependency probes, the on-disk log, and ring→pcap export require the",
  "desktop app. Open Settings › Diagnostics there for a pasteable report.",
].join("\n");

/** Read-only dependency probe rows (CP-008). */
export function dependencyProbe(): Promise<DependencyRow[]> {
  if (!isDesktop()) {
    return Promise.resolve(browserDependencyRows());
  }
  return invoke<DependencyRow[]>("dependency_probe");
}

/** Plain-text diagnostics report for Settings › Diagnostics (CP-008). */
export function diagnosticsReport(): Promise<string> {
  if (!isDesktop()) {
    return Promise.resolve(BROWSER_DIAG_REPORT);
  }
  return invoke<string>("diagnostics_report");
}

/** Absolute path of radeau.log (CP-007). */
export function logPath(): Promise<string> {
  if (!isDesktop()) {
    return Promise.resolve("(desktop app only)");
  }
  return invoke<string>("log_path");
}

/**
 * Writes the frame ring as classic pcap (CP-006). Browser mode rejects.
 */
export function exportRing(path: string): Promise<ExportRingResult> {
  if (!isDesktop()) {
    return Promise.reject(new Error("desktop app only"));
  }
  return invoke<ExportRingResult>("export_ring", { path });
}

/** Progress while export_ring runs; no-op-safe in browser mode. */
export function onCaptureExport(
  cb: (progress: CaptureExportProgress) => void,
): () => void {
  return listenEvent<CaptureExportProgress>(EXPORT_EVENT, cb);
}

/** Writes decoded frames as JSONL (CP-024). Browser mode rejects. */
export function exportJsonl(
  path: string,
  from: ExportJsonlFrom = { kind: "ring" },
): Promise<ExportJsonlResult> {
  if (!isDesktop()) {
    return Promise.reject(new Error("desktop app only"));
  }
  return invoke<ExportJsonlResult>("export_jsonl", { path, from });
}

/** Runs the one-shot trace analysis over the ring or a pcap/pcapng file. */
export function traceAnalyze(
  from: AnalysisFrom = { kind: "ring" },
  sections?: AnalysisSections,
): Promise<AnalysisReport> {
  if (!isDesktop()) {
    return Promise.reject(new Error("analysis is desktop-app only"));
  }
  const args = sections === undefined ? { from } : { from, sections };
  return invoke<AnalysisReport>("trace_analyze", args);
}

/** Opens/prepares a replay file (CP-020); a part of a rotated recording opens
 * its whole set unless `set` is false (CP-043). Browser mode rejects honestly. */
export function replayOpen(path: string, set?: boolean): Promise<ReplayInfo> {
  if (!isDesktop()) {
    return Promise.reject(new Error("replay is desktop-app only"));
  }
  return invoke<ReplayInfo>("replay_open", set === undefined ? { path } : { path, set });
}

/** CP-044: what `replay_close` did. */
export interface ReplayClosed {
  /** The file that was open, or null. */
  path: string | null;
  /** True when a replay of that file was running and was stopped. */
  stopped: boolean;
}

/** CP-044: closes the opened file (stops its replay; another capture keeps running). */
export function replayClose(): Promise<ReplayClosed> {
  if (!isDesktop()) {
    return Promise.reject(new Error("replay is desktop-app only"));
  }
  return invoke<ReplayClosed>("replay_close");
}

export function replayPlay(): Promise<void> {
  if (!isDesktop()) {
    return Promise.reject(new Error("replay is desktop-app only"));
  }
  return invoke<void>("replay_play");
}

export function replayPause(): Promise<void> {
  if (!isDesktop()) {
    return Promise.reject(new Error("replay is desktop-app only"));
  }
  return invoke<void>("replay_pause");
}

export function replayStep(): Promise<void> {
  if (!isDesktop()) {
    return Promise.reject(new Error("replay is desktop-app only"));
  }
  return invoke<void>("replay_step");
}

export function replaySeek(tNs: number): Promise<void> {
  if (!isDesktop()) {
    return Promise.reject(new Error("replay is desktop-app only"));
  }
  return invoke<void>("replay_seek", { tNs });
}

export function replaySetSpeed(speed: ReplaySpeed): Promise<void> {
  if (!isDesktop()) {
    return Promise.reject(new Error("replay is desktop-app only"));
  }
  return invoke<void>("replay_set_speed", { speed });
}

export function onReplayPosition(cb: (position: ReplayPosition) => void): () => void {
  return listenEvent<ReplayPosition>(REPLAY_POSITION_EVENT, cb);
}

export function onReplaySeek(cb: (seek: ReplaySeek) => void): () => void {
  return listenEvent<ReplaySeek>(REPLAY_SEEK_EVENT, cb);
}

// AU-023: trace:cleared payload; the UI clears its trace ring on receipt.
export interface TraceCleared {
  clearedFrames: number;
  running: boolean;
}

export function onTraceCleared(cb: (cleared: TraceCleared) => void): () => void {
  return listenEvent<TraceCleared>(TRACE_CLEARED_EVENT, cb);
}

export function onReplayPrepare(
  cb: (progress: ReplayPrepareProgress) => void,
): () => void {
  return listenEvent<ReplayPrepareProgress>(REPLAY_PREPARE_EVENT, cb);
}

export function onReplayOpened(cb: (info: ReplayInfo) => void): () => void {
  return listenEvent<ReplayInfo>(REPLAY_OPENED_EVENT, cb);
}

/** CP-044: the opened file was closed (by the UI or an agent's replay_close). */
export function onReplayClosed(cb: (closed: ReplayClosed) => void): () => void {
  return listenEvent<ReplayClosed>(REPLAY_CLOSED_EVENT, cb);
}

export function onTraceFileFilterProgress(cb: (p: TraceFileFilterProgress) => void): () => void {
  return listenEvent<TraceFileFilterProgress>(TRACE_FILE_FILTER_EVENT, cb);
}

export function onAutomationClients(
  cb: (state: AutomationClientsEvent) => void,
): () => void {
  return listenEvent<AutomationClientsEvent>(AUTOMATION_CLIENTS_EVENT, cb);
}

/** AU-033: a node plane state change carries the whole list. */
const NODES_STATE_EVENT = "nodes:state";

/** AU-033..AU-035: one external node on the node plane (TCP 5562). */
export interface NodeInfo {
  readonly serial: number;
  readonly id: string;
  readonly name: string;
  readonly peer: string;
  readonly state: "CONNECTED" | "DECLARED" | "ACTIVE" | "CLOSED" | "REJECTED";
  readonly reason: string | null;
  readonly connectedMs: number;
  readonly stateMs: number;
  readonly injected: number;
  readonly injectErrors: number;
  readonly delivered: number;
  readonly dropped: number;
}

/** AU-035: `nodes_list`. */
export interface NodesList {
  readonly nodes: readonly NodeInfo[];
  readonly attached: number;
  readonly active: number;
  readonly max: number;
  readonly queueFrames: number;
  readonly port: number;
  readonly injectChannel: string | null;
}

export function onNodesState(cb: (list: NodesList) => void): () => void {
  return listenEvent<NodesList>(NODES_STATE_EVENT, cb);
}

/** AU-035: the node plane's nodes. */
export function nodesList(): Promise<NodesList> {
  if (!isDesktop()) {
    return Promise.reject(new Error("the node plane runs in the desktop core"));
  }
  return invoke<NodesList>("nodes_list");
}

/**
 * Opens a URL in the system browser via `open_url`, falling back to
 * `window.open` when the command is unavailable.
 */
export async function openUrl(url: string): Promise<void> {
  if (!isDesktop()) {
    window.open(url, "_blank", "noopener,noreferrer");
    return;
  }
  try {
    await invoke<void>("open_url", { url });
  } catch {
    window.open(url, "_blank", "noopener,noreferrer");
  }
}

/**
 * Native open dialog for .pcap / .pcapng. Returns null on cancel or when
 * the dialog plugin is unavailable (caller keeps a plain editable path).
 */
export async function pickPcapFile(): Promise<string | null> {
  if (!isDesktop()) return null;
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const selected = await open({
      multiple: false,
      // CP-040: Wireshark saves .pcapng, .pcap, .cap and gzip-compressed .gz.
      filters: [
        // CN-007: CAN logs open like captures.
        { name: "Captures and CAN logs", extensions: ["pcap", "pcapng", "cap", "gz", "asc", "blf", "log"] },
        { name: "All files", extensions: ["*"] },
      ],
    });
    if (typeof selected === "string") return selected;
    return null;
  } catch {
    return null;
  }
}

/**
 * Native save dialog defaulting to `defaultName`. Returns null on cancel;
 * rejects with an honest message when the dialog cannot run at all.
 */
export async function pickSavePath(defaultName: string): Promise<string | null> {
  if (!isDesktop()) {
    return Promise.reject(new Error("desktop app only"));
  }
  try {
    const { save } = await import("@tauri-apps/plugin-dialog");
    const lower = defaultName.toLowerCase();
    const ext = lower.endsWith(".jsonl") ? "jsonl" : lower.endsWith(".csv") ? "csv" : "pcap";
    const selected = await save({
      defaultPath: defaultName,
      filters: [{ name: ext, extensions: [ext] }],
    });
    return typeof selected === "string" ? selected : null;
  } catch (err) {
    const msg =
      err instanceof Error ? err.message : typeof err === "string" ? err : String(err);
    return Promise.reject(new Error(msg || "save dialog unavailable"));
  }
}

// ---------------------------------------------------------------------------
// Continuous pcap recording (CP-014..016). Desktop: recording_* commands +
// recording:state. Browser: in-memory arm toggle; empty list; dir "browser".
// ---------------------------------------------------------------------------

const RECORDING_STATE_EVENT = "recording:state";

/** Shape of `recording_state` / `recording:state` (camelCase). */
export interface RecordingState {
  armed: boolean;
  active: boolean;
  path: string | null;
  frames: number;
  bytes: number;
  dropped: number;
  error: string | null;
  dir: string;
  startedMs: number | null;
}

/** One row from `recording_list` (newest first). */
export interface RecordingInfo {
  path: string;
  bytes: number;
  frames: number | null;
  startedMs: number;
}

function idleRecordingState(dir = "browser"): RecordingState {
  return {
    armed: false,
    active: false,
    path: null,
    frames: 0,
    bytes: 0,
    dropped: 0,
    error: null,
    dir,
    startedMs: null,
  };
}

/** Browser-mode in-memory recording mirror (arm toggles only). */
class BrowserRecording {
  private state: RecordingState = idleRecordingState();
  private subscribers = new Set<(s: RecordingState) => void>();

  snapshot(): RecordingState {
    return { ...this.state };
  }

  arm(armed: boolean): RecordingState {
    this.state = {
      ...this.state,
      armed,
      // Browser never opens a file; keep active/path idle.
      active: false,
      path: null,
      frames: 0,
      bytes: 0,
      dropped: 0,
      error: null,
      startedMs: null,
    };
    this.emit();
    return this.snapshot();
  }

  setDir(path: string): string {
    this.state = { ...this.state, dir: path };
    this.emit();
    return this.state.dir;
  }

  subscribe(cb: (s: RecordingState) => void): () => void {
    this.subscribers.add(cb);
    return () => this.subscribers.delete(cb);
  }

  private emit(): void {
    const snap = this.snapshot();
    for (const cb of this.subscribers) cb(snap);
  }
}

const browserRecording = new BrowserRecording();

export function recordingState(): Promise<RecordingState> {
  if (!isDesktop()) {
    return Promise.resolve(browserRecording.snapshot());
  }
  return invoke<RecordingState>("recording_state");
}

export function recordingArm(armed: boolean): Promise<RecordingState> {
  if (!isDesktop()) {
    return Promise.resolve(browserRecording.arm(armed));
  }
  return invoke<RecordingState>("recording_arm", { armed });
}

export function recordingDirGet(): Promise<string> {
  if (!isDesktop()) {
    return Promise.resolve(browserRecording.snapshot().dir);
  }
  return invoke<string>("recording_dir_get");
}

export function recordingDirSet(path: string): Promise<string> {
  if (!isDesktop()) {
    return Promise.resolve(browserRecording.setDir(path));
  }
  return invoke<string>("recording_dir_set", { path });
}

export function recordingList(): Promise<RecordingInfo[]> {
  if (!isDesktop()) {
    return Promise.resolve([]);
  }
  return invoke<RecordingInfo[]>("recording_list");
}

/** Fires on every recording transition and at 1 Hz while active. */
export function onRecordingState(cb: (state: RecordingState) => void): () => void {
  if (!isDesktop()) return browserRecording.subscribe(cb);
  return listenEvent<RecordingState>(RECORDING_STATE_EVENT, cb);
}

/**
 * Native directory picker. Returns null on cancel; rejects when the dialog
 * cannot run (browser / plugin unavailable).
 */
export async function pickDirectory(): Promise<string | null> {
  if (!isDesktop()) {
    return Promise.reject(new Error("desktop app only"));
  }
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const selected = await open({ directory: true, multiple: false });
    if (typeof selected === "string") return selected;
    return null;
  } catch (err) {
    const msg =
      err instanceof Error ? err.message : typeof err === "string" ? err : String(err);
    return Promise.reject(new Error(msg || "directory dialog unavailable"));
  }
}

// ---------------------------------------------------------------------------
// Rest-bus simulation (SRS_restbus.md). Desktop only; browser mode rejects
// honestly rather than pretending to transmit.

function desktopOnly<T>(): Promise<T> {
  return Promise.reject(new Error("rest-bus simulation is desktop-app only"));
}

export function restbusLoad(
  from: { path: string } | { text: string } | { example: true },
): Promise<RestbusStatus> {
  if (!isDesktop()) return desktopOnly();
  return invoke<RestbusStatus>("restbus_load", from);
}

export function restbusStart(target: RestbusTarget): Promise<RestbusStatus> {
  if (!isDesktop()) return desktopOnly();
  return invoke<RestbusStatus>("restbus_start", { target });
}

export function restbusStop(): Promise<RestbusStatus> {
  if (!isDesktop()) return desktopOnly();
  return invoke<RestbusStatus>("restbus_stop");
}

export function restbusStatus(): Promise<RestbusStatus> {
  if (!isDesktop()) return desktopOnly();
  return invoke<RestbusStatus>("restbus_status");
}

export function restbusUpdate(update: {
  name: string;
  enabled?: boolean;
  cycleMs?: number;
  payload?: string;
  pdu?: number;
}): Promise<RestbusStatus> {
  if (!isDesktop()) return desktopOnly();
  return invoke<RestbusStatus>("restbus_update", { update });
}

export function restbusSend(name: string): Promise<RestbusStatus> {
  if (!isDesktop()) return desktopOnly();
  return invoke<RestbusStatus>("restbus_send", { name });
}

export function restbusSignals(name?: string): Promise<RestbusMessageSignals[]> {
  if (!isDesktop()) return desktopOnly();
  return invoke<RestbusMessageSignals[]>("restbus_signals", { name: name ?? null });
}

/** RB-020: physical number or value-table label; applies on the next send. */
export function restbusSetSignal(params: {
  name: string;
  signal: string;
  value: number | string;
  pdu?: number;
}): Promise<RestbusMessageSignals[]> {
  if (!isDesktop()) return desktopOnly();
  return invoke<RestbusMessageSignals[]>("restbus_set_signal", { params });
}

/** RB-022: bind a catalog event to a new SOME/IP event message. */
export function restbusCatalogAdd(params: {
  service: number | string;
  event: number | string;
  name?: string;
  cycleMs?: number;
  dst?: { ip?: string; port?: number; mac?: string };
  srcPort?: number;
  /** RB-026: the sending station; a config node with this IP, else a new one. */
  sender?: { mac: string; ip: string; name?: string };
}): Promise<CatalogAddResult> {
  if (!isDesktop()) return desktopOnly();
  return invoke<CatalogAddResult>("restbus_catalog_add", { params });
}

// ---------------------------------------------------------------------------
// Settings that stick (VU-031) and rest-bus presets (RB-024, RB-025).
// Browser mode: no settings (null), presets reject like the rest-bus does.

export function settingsGet(): Promise<SavedSettings | null> {
  if (!isDesktop()) return Promise.resolve(null);
  return invoke<SavedSettings>("settings_get");
}

// ---------------------------------------------------------------------------
// DoIP tester (SRS_diagnostics): the UI calls the same methods as automation
// (doip_connect, doip_disconnect, doip_status, doip_events, doip_discover,
// uds_request, uds_result, uds_cancel) with the same params and results.

function diagnosticsDesktopOnly<T>(): Promise<T> {
  return Promise.reject(new Error("diagnostics need the desktop app"));
}

/** The Protocols › DoIP page calls every DoIP method through this (VU-034). */
export function doipCall<T = unknown>(method: string, params: Record<string, unknown> = {}): Promise<T> {
  if (!isDesktop()) return diagnosticsDesktopOnly();
  return invoke<T>("doip_call", { method, params });
}

// Diagnostic databases (DG-040..048), for the DoIP page's database panel.

export interface DiagDbStatus {
  readonly loaded: boolean;
  readonly kind: string | null;
  readonly source: string | null;
  readonly version: string | null;
  readonly ecus: readonly { readonly id: string; readonly name: string; readonly logicalAddress?: number | null }[];
  readonly ecuCount?: number;
  readonly serviceCount: number;
  readonly errors: number;
  readonly warnings: number;
  readonly lastError: string | null;
}

export interface DiagServiceRow {
  readonly ecu: string;
  readonly name: string;
  readonly longName: string | null;
  readonly sid: number | null;
  readonly subfunction: number | null;
  readonly did: number | null;
  readonly rid: number | null;
  readonly addressing: string;
  readonly requestTemplate: string | null;
  readonly sessions: readonly string[];
  readonly security: readonly unknown[];
}

export interface DiagServicesResult {
  readonly services: readonly DiagServiceRow[];
  readonly total?: number;
  readonly truncated?: boolean;
}

export function diagDbStatus(): Promise<DiagDbStatus> {
  if (!isDesktop()) return diagnosticsDesktopOnly();
  return invoke<DiagDbStatus>("diag_db_status");
}

const DIAGDB_STATE_EVENT = "diagdb:state";

/** VU-037: the diagnostic database changed in the core (restored at start, imported by an agent). */
export function onDiagDbState(cb: (status: DiagDbStatus) => void): () => void {
  return listenEvent<DiagDbStatus>(DIAGDB_STATE_EVENT, cb);
}

export function diagDbImport(path: string): Promise<unknown> {
  if (!isDesktop()) return diagnosticsDesktopOnly();
  return invoke("diag_db_import", { path });
}

export function diagServices(query: { query?: string; ecu?: string; limit?: number }): Promise<DiagServicesResult> {
  if (!isDesktop()) return diagnosticsDesktopOnly();
  return invoke<DiagServicesResult>("diag_services", { query });
}

/** Native open dialog for ODX-D, PDX and DEXT files. Null on cancel. */
export async function pickDiagDbFile(): Promise<string | null> {
  if (!isDesktop()) return diagnosticsDesktopOnly();
  const { open } = await import("@tauri-apps/plugin-dialog");
  const selected = await open({
    multiple: false,
    filters: [{ name: "Diagnostic database", extensions: ["pdx", "odx-d", "odx", "arxml"] }],
  });
  return typeof selected === "string" ? selected : null;
}

/** Settings › Automation › "Allow diagnostics from remote clients" (DG-007). */
export function doipSetAllowRemote(allow: boolean): Promise<boolean> {
  if (!isDesktop()) return Promise.resolve(false);
  return invoke<boolean>("doip_set_allow_remote", { allow });
}

/** VU-039: the changed `ui` keys (null = back to default). */
export function settingsSetUi(patch: Record<string, unknown>): Promise<void> {
  if (!isDesktop()) return Promise.resolve();
  return invoke<void>("settings_set_ui", { patch });
}

/** VU-038: the app-bar autosave toggle; answers the settings as now saved. */
export function settingsSetAutosave(on: boolean): Promise<SavedSettings | null> {
  if (!isDesktop()) return Promise.resolve(null);
  return invoke<SavedSettings>("settings_set_autosave", { on });
}

/** VU-041: forgets every saved setting. */
export function settingsReset(): Promise<SavedSettings | null> {
  if (!isDesktop()) return Promise.resolve(null);
  return invoke<SavedSettings>("settings_reset");
}

export function settingsSetCapture(capture: CaptureSettings): Promise<void> {
  if (!isDesktop()) return Promise.resolve();
  return invoke<void>("settings_set_capture", { capture });
}

export function restbusPresets(): Promise<RestbusPreset[]> {
  if (!isDesktop()) return desktopOnly();
  return invoke<RestbusPreset[]>("restbus_presets");
}

export function restbusPresetSave(name: string, overwrite = false): Promise<RestbusPreset> {
  if (!isDesktop()) return desktopOnly();
  return invoke<RestbusPreset>("restbus_preset_save", { params: { name, overwrite } });
}

export function restbusPresetLoad(name: string): Promise<RestbusStatus> {
  if (!isDesktop()) return desktopOnly();
  return invoke<RestbusStatus>("restbus_preset_load", { params: { name } });
}

/** RB-027: adds a rest-bus config file to the presets, checked like a load. */
export function restbusPresetImport(
  path: string,
  name?: string,
  overwrite = false,
): Promise<RestbusPreset> {
  if (!isDesktop()) return desktopOnly();
  return invoke<RestbusPreset>("restbus_preset_import", { params: { path, name, overwrite } });
}

export function restbusPresetDelete(name: string): Promise<void> {
  if (!isDesktop()) return desktopOnly();
  return invoke<void>("restbus_preset_delete", { params: { name } });
}

/** RB-025: writes the rest-bus as edited to `path`; resolves to the path. */
export function restbusExportFile(path: string): Promise<string> {
  if (!isDesktop()) return desktopOnly();
  return invoke<string>("restbus_export_file", { path });
}

/** Native save dialog for a rest-bus export; null on cancel. */
export async function pickRestbusSavePath(defaultName: string): Promise<string | null> {
  if (!isDesktop()) return null;
  try {
    const { save } = await import("@tauri-apps/plugin-dialog");
    const selected = await save({
      defaultPath: defaultName,
      filters: [{ name: "Rest-bus config", extensions: ["json"] }],
    });
    return typeof selected === "string" ? selected : null;
  } catch {
    return null;
  }
}

/** Native open dialog for a rest-bus `.json` config; null on cancel. */
export async function pickRestbusFile(): Promise<string | null> {
  if (!isDesktop()) return null;
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const selected = await open({
      multiple: false,
      filters: [{ name: "Rest-bus config", extensions: ["json"] }],
    });
    return typeof selected === "string" ? selected : null;
  } catch {
    return null;
  }
}

/** NV-006: a SOME/IP service reference on a topology node or edge. */
export interface TopologyServiceRef {
  readonly id: number;
  readonly instance?: number;
  readonly name?: string;
}

export type TopologyNodeKind = "station" | "switch" | "multicast" | "broadcast";

export interface TopologyNode {
  readonly id: string;
  readonly kind: TopologyNodeKind;
  readonly name: string | null;
  readonly nameSource: "scenario" | "lldp" | "well-known" | null;
  readonly ips: readonly string[];
  readonly vlans: readonly number[];
  readonly framesTx: number;
  readonly bytesTx: number;
  readonly framesRx: number;
  readonly bytesRx: number;
  readonly firstS: number;
  readonly lastS: number;
  readonly protocols: readonly string[];
  readonly offers: readonly TopologyServiceRef[];
  readonly consumes: readonly TopologyServiceRef[];
  readonly roles: readonly string[];
  readonly lldpPort?: string;
}

export interface TopologyEdge {
  readonly from: string;
  readonly to: string;
  readonly frames: number;
  readonly bytes: number;
  readonly protocols: readonly string[];
  readonly vlans: readonly number[];
  readonly services: readonly TopologyServiceRef[];
  readonly firstS: number;
  readonly lastS: number;
}

export interface TopologySnapshot {
  readonly revision: number;
  readonly frames: number;
  readonly lastS: number;
  readonly nodes: readonly TopologyNode[];
  readonly edges: readonly TopologyEdge[];
  readonly droppedNodes: number;
  readonly droppedEdges: number;
}

/** NV-006: the core's passive topology of the current (or last) session. */
export function topologySnapshot(path: string | null = null): Promise<TopologySnapshot> {
  if (!isDesktop()) {
    return Promise.reject(new Error("topology is derived by the desktop core"));
  }
  return invoke<TopologySnapshot>("topology_snapshot", { path });
}

/** NV-002: one SOME/IP-SD service instance as RadEAU's passive model sees it. */
export interface SdServiceRow {
  readonly service: number;
  readonly instance: number;
  readonly name: string | null;
  readonly server: string;
  readonly serverName: string | null;
  readonly major: number;
  readonly minor: number;
  readonly state: "up" | "down";
  readonly reason: string;
  readonly ttlS: number;
  readonly ttlRemainingS: number | null;
  readonly sinceS: number;
  readonly lastOfferS: number;
  readonly offers: number;
  readonly frameIdx: number;
}

export type SdSubscriptionStateName = "requested" | "acked" | "nacked" | "expired" | "stopped";

export interface SdSubscriptionRow {
  readonly service: number;
  readonly instance: number;
  readonly eventgroup: number;
  readonly name: string | null;
  readonly client: string;
  readonly clientName: string | null;
  readonly server: string;
  readonly serverName: string | null;
  readonly state: SdSubscriptionStateName;
  readonly reason: string;
  readonly ttlRemainingS: number | null;
  readonly sinceS: number;
  readonly frameIdx: number;
}

export interface SdTransition {
  readonly tS: number;
  readonly frameIdx: number;
  readonly service: number;
  readonly instance: number;
  readonly eventgroup: number | null;
  readonly name: string | null;
  readonly server: string;
  readonly client: string | null;
  readonly from: string | null;
  readonly to: string;
  readonly reason: string;
}

export interface SdSnapshot {
  readonly source: "ring" | "file";
  readonly path: string | null;
  readonly live: boolean;
  readonly nowS: number;
  readonly messages: number;
  readonly reboots: number;
  readonly services: readonly SdServiceRow[];
  readonly subscriptions: readonly SdSubscriptionRow[];
  readonly transitions: readonly SdTransition[];
  readonly droppedTransitions: number;
  readonly droppedKeys: number;
}

/** NV-002: the core's SD state machine of the current (or last) session. */
export function sdState(path: string | null = null): Promise<SdSnapshot> {
  if (!isDesktop()) {
    return Promise.reject(new Error("the SD state is derived by the desktop core"));
  }
  return invoke<SdSnapshot>("sd_state", { path });
}

// ---------------------------------------------------------------------------
// SOME/IP-SD client (SRS_sd_client.md): the Subscriptions panel calls the
// same methods as automation (sd_client_get/set/start/stop/status).

/** SC-001: one eventgroup to subscribe to, as stored (ids "0x1101"). */
export interface SdClientSubscription {
  readonly name: string;
  readonly serviceId: string | number;
  readonly instanceId: string | number;
  readonly eventgroupId: string | number;
  readonly majorVersion: number;
  readonly ttl: number;
  readonly eventPort: number;
  readonly enabled: boolean;
}

/** SC-001: `settings.json` › `sdClient`. */
export interface SdClientConfig {
  readonly localIp: string;
  readonly sdPort: number;
  readonly group: string;
  readonly subscriptions: readonly SdClientSubscription[];
}

export type SdClientRowState = "off" | "searching" | "subscribing" | "acked" | "nacked" | "expired";

export interface SdClientRowStatus {
  readonly index: number;
  readonly name: string;
  readonly serviceId: string;
  readonly instanceId: string;
  readonly eventgroupId: string;
  readonly majorVersion: number;
  readonly ttl: number;
  readonly eventPort: number;
  readonly enabled: boolean;
  readonly state: SdClientRowState;
  readonly reason: string;
  readonly server: string | null;
  readonly acks: number;
  readonly nacks: number;
  readonly ttlLeftS: number | null;
  readonly ackedAgoS: number | null;
  readonly events: number;
  /** Another enabled row has the same event port and service (events carry no eventgroup). */
  readonly eventsShared: boolean;
  readonly eventBytes: number;
  readonly lastEventAgoS: number | null;
}

export interface SdClientStatus {
  readonly running: boolean;
  readonly localIp: string | null;
  readonly sdPort: number | null;
  readonly group: string | null;
  readonly startedAtMs: number | null;
  readonly stoppedAtMs: number | null;
  readonly error: string | null;
  readonly counters: {
    readonly findsSent: number;
    readonly subscribesSent: number;
    readonly stopSubscribesSent: number;
    readonly sdReceived: number;
    readonly offersReceived: number;
    readonly malformed: number;
    readonly otherEvents: number;
    readonly sendErrors: number;
  };
  readonly rows: readonly SdClientRowStatus[];
  readonly log: readonly { atMs: number; row: number; from: string; to: string; reason: string }[];
  readonly droppedLog: number;
  /** SC-014: this run was started by a capture session (absent from older cores). */
  readonly startedBySession?: boolean;
  /** SC-014: why the last live capture did not start the client. */
  readonly sessionNote?: string | null;
}

/** SC-013, SC-014: `settings.json` › `sdClientOptions`. */
export interface SdClientOptions {
  readonly startWithSession: boolean;
  readonly defaultPreset: string | null;
}

/** SC-011: one saved subscription set. */
export interface SdClientPreset {
  readonly name: string;
  readonly path: string;
  readonly subscriptions: number;
  readonly modifiedMs: number | null;
  readonly error: string | null;
}

/** SC-012: native open dialog for a subscription set `.json`; null on cancel. */
export async function pickSdSetFile(): Promise<string | null> {
  if (!isDesktop()) return null;
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const selected = await open({ multiple: false, filters: [{ name: "Subscription set", extensions: ["json"] }] });
    return typeof selected === "string" ? selected : null;
  } catch {
    return null;
  }
}

/** SC-012: native save dialog for a subscription set; null on cancel. */
export async function pickSdSetSavePath(defaultName: string): Promise<string | null> {
  if (!isDesktop()) return null;
  try {
    const { save } = await import("@tauri-apps/plugin-dialog");
    const selected = await save({ defaultPath: defaultName, filters: [{ name: "Subscription set", extensions: ["json"] }] });
    return typeof selected === "string" ? selected : null;
  } catch {
    return null;
  }
}

/** SC-008: every SD client method goes through this. */
export function sdClientCall<T = unknown>(method: string, params: Record<string, unknown> = {}): Promise<T> {
  if (!isDesktop()) return Promise.reject(new Error("the SD client needs the desktop app"));
  return invoke<T>("sd_client_call", { method, params });
}

/** NV-003: the grandmaster as Sync and Announce describe it. */
export interface PtpGrandmaster {
  readonly identity: string;
  readonly mac: string;
  readonly name: string | null;
  readonly priority1: number | null;
  readonly priority2: number | null;
  readonly clockClass: number | null;
  readonly clockAccuracy: number | null;
  readonly timeSource: number | null;
  readonly stepsRemoved: number | null;
  readonly currentUtcOffset: number | null;
  readonly syncs: number;
  readonly announces: number;
  readonly syncIntervalMs: number | null;
  readonly lastSyncS: number | null;
}

export type PtpClockRole = "grandmaster" | "bridge" | "endStation";
export type PtpClockState = "grandmaster" | "bridge" | "synced" | "converging" | "measuring" | "silent";

/** NV-003: one clock of the gPTP domain with its offset / rate history. */
export interface PtpClockRow {
  readonly identity: string;
  readonly mac: string;
  readonly name: string | null;
  readonly role: PtpClockRole;
  readonly ports: readonly number[];
  readonly state: PtpClockState;
  readonly offsetNs: number | null;
  readonly ratePpm: number | null;
  readonly pathDelayNs: number | null;
  readonly lastS: number | null;
  readonly measurements: number;
  readonly upstream: { readonly identity: string; readonly port: number } | null;
  readonly series: {
    readonly tS: readonly number[];
    readonly offsetNs: readonly number[];
    readonly ratePpm: readonly (number | null)[];
  };
}

export interface PtpLinkRow {
  readonly requester: string;
  readonly requesterName: string | null;
  readonly responder: string;
  readonly responderName: string | null;
  readonly meanPathDelayNs: number | null;
  readonly exchanges: number;
  readonly lastS: number;
}

export interface PtpSnapshot {
  readonly source: "ring" | "file";
  readonly path: string | null;
  readonly live: boolean;
  readonly nowS: number;
  readonly domain: number | null;
  readonly grandmaster: PtpGrandmaster | null;
  readonly clocks: readonly PtpClockRow[];
  readonly links: readonly PtpLinkRow[];
  readonly messages: {
    readonly sync: number;
    readonly followUp: number;
    readonly pdelayReq: number;
    readonly pdelayResp: number;
    readonly pdelayRespFollowUp: number;
    readonly announce: number;
    readonly other: number;
  };
  readonly droppedKeys: number;
}

/** NV-003: the core's gPTP model of the current (or last) session. */
export function ptpState(path: string | null = null): Promise<PtpSnapshot> {
  if (!isDesktop()) {
    return Promise.reject(new Error("the PTP state is derived by the desktop core"));
  }
  return invoke<PtpSnapshot>("ptp_state", { path });
}

/** CN-032: one identifier seen on a CAN channel. */
export interface CanIdRow {
  readonly id: number;
  readonly idHex: string;
  readonly extended: boolean;
  readonly fd: boolean;
  readonly length: number;
  readonly name: string | null;
  readonly sender: string | null;
  readonly count: number;
  readonly expectedCycleMs: number | null;
  readonly cycleMs: number | null;
  readonly jitterMs: number | null;
  readonly gaps: number;
  readonly ageMs: number;
}

/** CN-033: a sender of a channel's databases, seen while its messages arrive. */
export interface CanNode {
  readonly name: string;
  readonly seen: boolean;
  readonly messages: number;
}

export type CanBusState = "active" | "warning" | "passive" | "bus-off" | "lost";

export interface CanChannelState {
  readonly channel: number;
  readonly name: string;
  readonly state: CanBusState;
  readonly bitrate: number;
  readonly dataBitrate: number;
  /** The source states no rate, so the load rests on an assumed one. */
  readonly ratesAssumed: boolean;
  readonly loadPercent: number;
  readonly averageLoadPercent: number;
  readonly peakLoadPercent: number;
  readonly frames: number;
  readonly errors: number;
  readonly droppedIds: number;
  readonly ids: readonly CanIdRow[];
  readonly nodes: readonly CanNode[];
}

export interface CanSnapshot {
  readonly source: "live" | "file";
  readonly path: string | null;
  readonly live: boolean;
  readonly channels: readonly CanChannelState[];
}

/** CN-032: the CAN channels of the current (or last) session. */
export function canState(path: string | null = null): Promise<CanSnapshot> {
  if (!isDesktop()) {
    return Promise.reject(new Error("the CAN state is derived by the desktop core"));
  }
  return invoke<CanSnapshot>("can_state", { path });
}

// AU-026..AU-028: the plotted signals, shared with the core so agents can set them.
export interface PlotSyncSignal {
  id: string;
  service: number;
  event: number;
  signal: string;
  name: string;
  unit: string;
  eventName: string;
  serviceName: string;
  color: string | null;
  visible: boolean;
}

export interface PlotSyncPane {
  id: string;
  signals: PlotSyncSignal[];
}

/** `plot:apply` payload and `plot_state` result: an agent's layout. */
export interface PlotApply {
  revision: number;
  panes: PlotSyncPane[];
}

const PLOT_APPLY_EVENT = "plot:apply";

export function fetchPlotState(): Promise<PlotApply | null> {
  if (!isDesktop()) return Promise.resolve(null);
  return invoke<PlotApply>("plot_state").catch(() => null);
}

export function reportPlot(panes: PlotSyncPane[], applied: number): void {
  if (!isDesktop()) return;
  void invoke<void>("plot_report", { report: { panes, applied } }).catch(() => undefined);
}

export function onPlotApply(cb: (apply: PlotApply) => void): () => void {
  return listenEvent<PlotApply>(PLOT_APPLY_EVENT, cb);
}

/** MG-004: a pane's CSV handed to the core to write. */
export interface PlotCsv {
  /** The `plot:export` id this answers; absent for the Export button. */
  request?: number;
  pane: number;
  path: string;
  csv: string;
  rows: number;
  columns: string[];
}

/** What the core wrote; `plot_export_csv`'s answer. */
export interface PlotExportDone {
  pane: number;
  path: string;
  rows: number;
  columns: string[];
  bytes: number;
}

/** `plot:export`: an agent's `plot_export_csv` asks the view for a pane's CSV. */
export interface PlotExportRequest {
  id: number;
  pane: number;
  path: string;
}

export function writePlotCsv(csv: PlotCsv): Promise<PlotExportDone> {
  if (!isDesktop()) return Promise.reject(new Error("desktop app only"));
  return invoke<PlotExportDone>("plot_export_write", { csv });
}

export function onPlotExport(cb: (req: PlotExportRequest) => void): () => void {
  return listenEvent<PlotExportRequest>("plot:export", cb);
}

// Script runner (SRS_automation AU-032), for the Automation view.

export interface ScriptSummary {
  readonly id: number;
  readonly path: string;
  readonly name: string;
  readonly args: readonly string[];
  readonly interpreter: string;
  readonly pid: number;
  readonly running: boolean;
  readonly stopping: boolean;
  readonly stopped: boolean;
  readonly exitCode: number | null;
  readonly signal: number | null;
  readonly error: string | null;
  readonly startedMs: number;
  readonly elapsedMs: number;
  readonly lines: number;
  readonly droppedStdout: number;
  readonly droppedStderr: number;
}

export interface ScriptLine {
  readonly n: number;
  readonly stream: "stdout" | "stderr";
  readonly tMs: number;
  readonly text: string;
}

export interface ScriptList {
  readonly scripts: readonly ScriptSummary[];
  readonly running: number;
  readonly max: number;
}

export interface ScriptDetail {
  readonly script: ScriptSummary;
  readonly lines: readonly ScriptLine[];
  readonly firstLine: number;
  readonly nextLine: number;
  readonly more: boolean;
}

/** AU-032: the engine's script methods. Browser mode rejects honestly. */
export function scriptCall<T = unknown>(method: string, params: Record<string, unknown> = {}): Promise<T> {
  if (!isDesktop()) return Promise.reject(new Error("scripts run in the desktop app only"));
  return invoke<T>("script_call", { method, params });
}

/** Native open dialog for a Python script; null on cancel or without a dialog. */
export async function pickScriptFile(): Promise<string | null> {
  if (!isDesktop()) return null;
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const selected = await open({
      multiple: false,
      filters: [
        { name: "Python scripts", extensions: ["py"] },
        { name: "All files", extensions: ["*"] },
      ],
    });
    return typeof selected === "string" ? selected : null;
  } catch {
    return null;
  }
}

// ── DM-001..DM-005: one-click demo, files dropped on the window ──────────────

/** `demo_start` result (DM-001). */
export interface DemoInfo {
  /** The "Simulator link" address of the in-process simulator. */
  simAddr: string;
  /** Its control channel (stop_offer, clock_step, ...), when bound. */
  controlAddr: string | null;
  started: boolean;
}

/** DM-001: starts the in-process simulator and loads its catalog. */
export function demoStart(): Promise<DemoInfo> {
  if (!isDesktop()) return Promise.reject(new Error("the demo runs in the desktop app"));
  return invoke<DemoInfo>("demo_start");
}

/**
 * DM-004: hands a file dropped on the window to the core, which keeps it in
 * the app data folder; resolves with that path for the path-based import /
 * replay. The name is reduced to letters, digits, `.`, `-`, `_` here so it
 * travels as a header.
 */
export async function droppedFileSave(file: File): Promise<string> {
  if (!isDesktop()) throw new Error("opening dropped files needs the desktop app");
  const bytes = new Uint8Array(await file.arrayBuffer());
  const name = file.name.replace(/[^A-Za-z0-9._-]/g, "_");
  return invoke<string>("dropped_file_save", bytes, { headers: { "x-file-name": name } });
}

/** DM-004: a native file drag over the window (Linux; none where it is off). */
export type NativeFileDrag =
  | { type: "enter"; paths: string[] }
  | { type: "over" }
  | { type: "drop"; paths: string[] }
  | { type: "leave" };

/** DM-004: native file drags, with the files' own paths; inert in a browser. */
export function onNativeFileDrag(cb: (e: NativeFileDrag) => void): () => void {
  if (!isDesktop()) return () => undefined;
  let disposed = false;
  let unlisten: (() => void) | null = null;
  void import("@tauri-apps/api/webview")
    .then(({ getCurrentWebview }) =>
      getCurrentWebview().onDragDropEvent((event) => {
        const p = event.payload;
        if (p.type === "enter" || p.type === "drop") cb({ type: p.type, paths: p.paths });
        else cb({ type: p.type });
      }),
    )
    .then((fn) => {
      if (disposed) fn();
      else unlisten = fn;
    })
    .catch(() => undefined);
  return () => {
    disposed = true;
    unlisten?.();
  };
}
