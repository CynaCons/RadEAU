/**
 * Global capture-session store (SRS_visual_ui.md §4.3): the app-bar run
 * control owns the session; view-local capture buttons mirror this state.
 * Sole caller of startCapture/stopCapture and sole subscriber of
 * capture:session / capture:link / capture:stats — views read via
 * subscribe/getSnapshot.
 */

import { appInfoStore } from "./appInfoStore";
import {
  buildCaptureSource,
  defaultSourceKind,
  DEFAULT_DEVGEN_PROFILE,
  DEFAULT_PCAP_PACE,
  DEFAULT_RELAY_ADDR,
  DEFAULT_SIM_ADDR,
  type CaptureLinkStatus,
  type CaptureSessionInfo,
  type CaptureSource,
  type CaptureStats,
  type PcapPace,
  type SourceKind,
  canChannelKey,
  type CanRate,
} from "./captureSource";
import { liveCaptureDependency } from "./dependencyDisplay";
import type { RateProfile } from "./devGenMirror";
import {
  captureStatus,
  dependencyProbe,
  onCaptureLink,
  onCaptureSession,
  onCaptureStats,
  onCaptureState,
  settingsGet,
  settingsSetCapture,
  startCapture,
  stopCapture,
} from "./desktop";
import {
  captureSettingsKey,
  parseCaptureSettings,
  type CaptureSettings,
} from "./savedSettings";

export interface SessionSnapshot {
  readonly running: boolean;
  readonly sourceKind: SourceKind;
  readonly simAddr: string;
  readonly pcapPath: string;
  readonly pcapPace: PcapPace;
  readonly pcapStreamAddr: string;
  readonly liveInterfaceId: string;
  /** Empty string means "use the core default BPF". */
  readonly liveFilter: string;
  /** CP-030: remote capture through radeau-relay. */
  readonly relayAddr: string;
  readonly relayInterface: string;
  readonly relayFilter: string;
  /** Reduction rules as typed, one per line (CP-031). */
  readonly relayRules: string;
  /** CN-043: the chosen CAN interfaces. */
  readonly canChannels: readonly string[];
  /** CN-048: bit rates of the adapter channels, by channel key. */
  readonly canRates: Readonly<Record<string, CanRate>>;
  readonly linkStatus: CaptureLinkStatus | null;
  readonly sessionInfo: CaptureSessionInfo | null;
  /** Live / last-session capture counters; null until the first stats event. */
  readonly stats: CaptureStats | null;
  /** Verbatim start-rejection message; cleared on the next start/stop. */
  readonly lastError: string | null;
  /** CP-044: the source "Close file" goes back to (the one used before the file). */
  readonly fileReturnKind: SourceKind;
}

export class SessionStore {
  private running = false;
  private sourceKind: SourceKind = "devgen";
  private simAddr = DEFAULT_SIM_ADDR;
  private pcapPath = "";
  private pcapPace: PcapPace = DEFAULT_PCAP_PACE;
  private pcapStreamAddr = "";
  private liveInterfaceId = "";
  private liveFilter = "";
  private relayAddr = DEFAULT_RELAY_ADDR;
  private relayInterface = "";
  private relayFilter = "";
  private relayRules = "";
  private canChannels: readonly string[] = [];
  private canRates: Readonly<Record<string, CanRate>> = {};
  private devgenProfile: RateProfile = DEFAULT_DEVGEN_PROFILE;
  private linkStatus: CaptureLinkStatus | null = null;
  private sessionInfo: CaptureSessionInfo | null = null;
  private stats: CaptureStats | null = null;
  private lastError: string | null = null;
  /** CP-044: the source in use before a pcap file became the source. */
  private sourceBeforeFile: SourceKind | null = null;
  private listeners = new Set<() => void>();
  private snapshot: SessionSnapshot;
  private startInFlight: Promise<void> | null = null;
  /** Invalidates a pending start when stop is requested before it settles. */
  private startGeneration = 0;
  private stopCancelledStartGeneration: number | null = null;
  /** True until the startup default-source rule has applied (or the user picks). */
  private initialSourcePending = true;
  /** VU-031: key of the capture source last saved; null until restore settled. */
  private savedKey: string | null = null;
  private saveTimer: ReturnType<typeof setTimeout> | null = null;
  /** AU-003: a capture:state event arrived (newer than the load-time query). */
  private captureStateSeen = false;

  constructor() {
    this.snapshot = this.buildSnapshot();
    // Own the session/link/stats event channels for the whole app lifetime.
    onCaptureSession((info) => {
      this.sessionInfo = info;
      this.publish();
    });
    onCaptureLink((status) => {
      // CP-005: a closed link while running means the session ended itself
      // (end of file / stream). Keep stats and the closed linkStatus so
      // Network can show "Closed · end of file · n frames"; Trace never
      // surfaces the closed chip (showDegradedLinkChip excludes it).
      if (status.state === "closed" && this.running) {
        this.running = false;
        this.linkStatus = status;
        this.lastError = null;
        this.publish();
        return;
      }
      this.linkStatus = status;
      this.publish();
    });
    onCaptureStats((stats) => {
      this.stats = stats;
      this.publish();
    });
    onCaptureState((state) => {
      this.captureStateSeen = true;
      this.applyCaptureState(state.running, state.source);
    });
    // AU-003: a capture started before this window loaded (by an agent or a
    // script) announced itself before anything listened: ask once.
    void this.syncCaptureState();
    // VU-031: the source of the last run comes back first; the default
    // rule only applies when nothing was saved.
    void this.restoreSavedSource().then(() => this.applyDefaultSource());
  }

  /**
   * AU-003: mirrors a capture already running when the window loaded. An
   * event or a local start since the query was sent is newer and wins.
   */
  private async syncCaptureState(): Promise<void> {
    let status;
    try {
      status = await captureStatus();
    } catch {
      return;
    }
    if (!status?.running || this.running || this.startInFlight || this.captureStateSeen) return;
    this.applyCaptureState(true, status.source);
    if (status.stats && this.stats === null) {
      this.stats = status.stats;
      this.publish();
    }
  }

  /** VU-031: applies the saved capture source, unless the user already picked. */
  private async restoreSavedSource(): Promise<void> {
    try {
      const saved = parseCaptureSettings((await settingsGet())?.capture);
      if (saved && this.initialSourcePending && !this.running) {
        this.initialSourcePending = false;
        this.sourceKind = saved.sourceKind;
        this.simAddr = saved.simAddr || DEFAULT_SIM_ADDR;
        this.pcapPath = saved.pcapPath;
        this.pcapPace = saved.pcapPace;
        this.pcapStreamAddr = saved.pcapStreamAddr;
        this.liveInterfaceId = saved.liveInterfaceId;
        this.liveFilter = saved.liveFilter;
        this.relayAddr = saved.relayAddr || DEFAULT_RELAY_ADDR;
        this.relayInterface = saved.relayInterface;
        this.relayFilter = saved.relayFilter;
        this.relayRules = saved.relayRules;
        this.canChannels = saved.canChannels;
        this.canRates = saved.canRates;
      }
    } catch {
      /* no settings: first start or browser mode */
    }
    this.savedKey = captureSettingsKey(this.captureSettings());
    this.publish();
  }

  /** VU-031: the capture source fields the core keeps between starts. */
  captureSettings(): CaptureSettings {
    return {
      sourceKind: this.sourceKind,
      simAddr: this.simAddr,
      pcapPath: this.pcapPath,
      pcapPace: this.pcapPace,
      pcapStreamAddr: this.pcapStreamAddr,
      liveInterfaceId: this.liveInterfaceId,
      liveFilter: this.liveFilter,
      relayAddr: this.relayAddr,
      relayInterface: this.relayInterface,
      relayFilter: this.relayFilter,
      relayRules: this.relayRules,
      canChannels: [...this.canChannels],
      canRates: { ...this.canRates },
    };
  }

  /** Saves the source shortly after it changes (typing in a field saves once). */
  private saveSourceIfChanged(): void {
    if (this.savedKey === null || this.initialSourcePending) return;
    const settings = this.captureSettings();
    const key = captureSettingsKey(settings);
    if (key === this.savedKey) return;
    this.savedKey = key;
    if (this.saveTimer !== null) clearTimeout(this.saveTimer);
    this.saveTimer = setTimeout(() => {
      this.saveTimer = null;
      settingsSetCapture(this.captureSettings()).catch(() => undefined);
    }, 400);
  }

  /**
   * Picks the Interface default from app_info + the live-capture dependency
   * row. Skipped if the user already changed the source.
   */
  private async applyDefaultSource(): Promise<void> {
    try {
      const [info, deps] = await Promise.all([
        appInfoStore.ensureLoaded(),
        dependencyProbe(),
      ]);
      if (!this.initialSourcePending || this.running) return;
      const live = liveCaptureDependency(deps);
      const kind = defaultSourceKind({
        devgenAvailable: info.devgenAvailable,
        liveCaptureInstalled: live?.status === "installed",
      });
      this.initialSourcePending = false;
      if (kind !== this.sourceKind) {
        this.sourceKind = kind;
        // The default is not a choice: nothing to save until the user picks.
        if (this.savedKey !== null) this.savedKey = captureSettingsKey(this.captureSettings());
        this.publish();
      }
    } catch {
      this.initialSourcePending = false;
    }
  }

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): SessionSnapshot => this.snapshot;

  /** Builds the tagged source currently configured (editable only while stopped). */
  currentSource(): CaptureSource {
    return buildCaptureSource(this.sourceKind, {
      profile: this.devgenProfile,
      addr: this.simAddr,
      path: this.pcapPath,
      pace: this.pcapPace,
      streamAddr: this.pcapStreamAddr,
      interfaceId: this.liveInterfaceId,
      filter: this.liveFilter,
      relayAddr: this.relayAddr,
      relayInterface: this.relayInterface,
      relayFilter: this.relayFilter,
      relayRules: this.relayRules,
      canChannels: this.canChannels,
      canRates: this.canRates,
    });
  }

  setSourceKind(kind: SourceKind): void {
    if (this.running || kind === this.sourceKind) return;
    this.initialSourcePending = false;
    this.rememberSourceBeforeFile(kind);
    this.sourceKind = kind;
    if (kind === "devgen") this.linkStatus = null;
    this.publish();
  }

  /** CN-044: adds or removes one channel of the CAN capture, in name order. */
  setCanChannel(id: string, chosen: boolean): void {
    if (this.running || chosen === this.canChannels.includes(id)) return;
    this.canChannels = chosen
      ? [...this.canChannels, id].sort()
      : this.canChannels.filter((c) => c !== id);
    this.publish();
  }

  /** CN-048: the rates of one adapter channel. */
  setCanRate(key: string, rate: CanRate): void {
    if (this.running) return;
    this.canRates = { ...this.canRates, [key]: rate };
    this.publish();
  }

  /** Dev generator rate profile (dev builds only; the perf harness drives it). */
  setDevgenProfile(profile: RateProfile): void {
    if (this.running) return;
    this.devgenProfile = profile;
  }

  setSimAddr(addr: string): void {
    if (this.running || addr === this.simAddr) return;
    this.simAddr = addr;
    this.publish();
  }

  setPcapPath(path: string): void {
    if (this.running || path === this.pcapPath) return;
    this.pcapPath = path;
    this.publish();
  }

  setPcapPace(pace: PcapPace): void {
    if (this.running || pace === this.pcapPace) return;
    this.pcapPace = pace;
    this.publish();
  }

  setPcapStreamAddr(addr: string): void {
    if (this.running || addr === this.pcapStreamAddr) return;
    this.pcapStreamAddr = addr;
    this.publish();
  }

  setLiveInterfaceId(id: string): void {
    if (this.running || id === this.liveInterfaceId) return;
    this.liveInterfaceId = id;
    this.publish();
  }

  setLiveFilter(filter: string): void {
    if (this.running || filter === this.liveFilter) return;
    this.liveFilter = filter;
    this.publish();
  }

  setRelayAddr(addr: string): void {
    if (this.running || addr === this.relayAddr) return;
    this.relayAddr = addr;
    this.publish();
  }

  setRelayInterface(name: string): void {
    if (this.running || name === this.relayInterface) return;
    this.relayInterface = name;
    this.publish();
  }

  setRelayFilter(filter: string): void {
    if (this.running || filter === this.relayFilter) return;
    this.relayFilter = filter;
    this.publish();
  }

  setRelayRules(rules: string): void {
    if (this.running || rules === this.relayRules) return;
    this.relayRules = rules;
    this.publish();
  }

  /**
   * Configures the session as a pcap-file source (Recorder Replay Browse).
   * No-op while running.
   */
  setPcapSource(path: string, pace: PcapPace = this.pcapPace): void {
    if (this.running) return;
    this.initialSourcePending = false;
    this.rememberSourceBeforeFile("pcap");
    this.sourceKind = "pcap";
    this.pcapPath = path;
    this.pcapPace = pace;
    // CP-048: the last session's counters are not the opened file's.
    this.stats = null;
    this.linkStatus = null;
    this.sessionInfo = null;
    this.publish();
  }

  /** CP-044: keeps the source a pcap file replaces, so closing the file returns to it. */
  private rememberSourceBeforeFile(next: SourceKind): void {
    if (next === "pcap") {
      if (this.sourceKind !== "pcap") this.sourceBeforeFile = this.sourceKind;
    } else {
      this.sourceBeforeFile = null;
    }
  }

  /**
   * CP-044: the source "Close file" selects: the one before the file, else a
   * physical interface when one was configured, else the simulator link.
   */
  private fileReturnKind(): SourceKind {
    if (this.sourceBeforeFile !== null) return this.sourceBeforeFile;
    return this.liveInterfaceId !== "" ? "live" : "sim";
  }

  /**
   * CP-044: the opened file was closed. A pcap-file source goes back to the
   * source used before it (no-op while a session runs or for other sources).
   */
  leaveFileSource(): void {
    if (this.running || this.sourceKind !== "pcap") return;
    this.initialSourcePending = false;
    this.sourceKind = this.fileReturnKind();
    this.sourceBeforeFile = null;
    this.publish();
  }

  /** VU-045: the user has read why Start failed. */
  dismissError(): void {
    if (this.lastError === null) return;
    this.lastError = null;
    this.publish();
  }

  async start(): Promise<void> {
    if (this.running || this.startInFlight) return;
    const generation = ++this.startGeneration;
    this.lastError = null;
    this.stats = null; // counters reset when a session starts
    const source = this.currentSource();
    if (source.kind === "sim") {
      this.linkStatus = { state: "connecting", detail: source.addr };
      this.publish();
    } else if (source.kind === "pcapStream") {
      this.linkStatus = {
        state: "connecting",
        detail: source.addr || null,
      };
      this.publish();
    } else if (source.kind === "pcap") {
      this.linkStatus = {
        state: "connecting",
        detail: source.path || null,
      };
      this.publish();
    } else if (source.kind === "live") {
      this.linkStatus = {
        state: "connecting",
        detail: source.interfaceId || null,
      };
      this.publish();
    } else if (source.kind === "can") {
      this.linkStatus = {
        state: "connecting",
        detail: source.channels.map((c) => c.id).join(", ") || null,
      };
      this.publish();
    } else if (source.kind === "remote") {
      this.linkStatus = {
        state: "connecting",
        detail: `${source.interface} on ${source.address}`,
      };
      this.publish();
    } else {
      this.linkStatus = null;
      this.publish();
    }
    const work = startCapture(source)
      .then(async () => {
        if (generation !== this.startGeneration) {
          if (this.stopCancelledStartGeneration === this.startGeneration) {
            try {
              await stopCapture();
            } catch {
              /* session already gone */
            }
          }
          return;
        }
        this.stopCancelledStartGeneration = null;
        this.running = true;
        this.publish();
      })
      .catch((err: unknown) => {
        this.running = false;
        this.linkStatus = null;
        this.sessionInfo = null;
        this.lastError =
          err instanceof Error ? err.message : typeof err === "string" ? err : String(err);
        this.publish();
      })
      .finally(() => {
        this.startInFlight = null;
      });
    this.startInFlight = work;
    return work;
  }

  async stop(): Promise<void> {
    if (!this.running && !this.startInFlight) return;
    this.stopCancelledStartGeneration = this.startGeneration + 1;
    this.startGeneration += 1;
    // Flip UI immediately; halt the underlying session next.
    // Stats are retained so the last session's numbers stay readable.
    this.running = false;
    this.linkStatus = null;
    this.sessionInfo = null;
    this.lastError = null;
    this.publish();
    try {
      await stopCapture();
    } catch {
      /* session already gone */
    }
    // stopCapture may emit a final "closed" link event — keep the chip hidden.
    if (!this.running) {
      this.linkStatus = null;
      this.sessionInfo = null;
      this.publish();
    }
  }

  async toggle(): Promise<void> {
    if (this.running) await this.stop();
    else await this.start();
  }

  /** AU-003: mirror agent-originated capture:state without calling commands. */
  private applyCaptureState(running: boolean, source: CaptureSource | null): void {
    if (this.startInFlight) {
      this.startGeneration += 1;
      this.stopCancelledStartGeneration = null;
    }
    this.running = running;
    this.lastError = null;
    if (source !== null) {
      this.initialSourcePending = false;
      this.applySource(source);
    }
    // Link status and session info belong to their own events: an
    // end-of-source stop keeps the "closed · end of file" link (CP-005).
    if (running) this.stats = null;
    this.publish();
  }

  private applySource(source: CaptureSource): void {
    this.rememberSourceBeforeFile(source.kind);
    this.sourceKind = source.kind;
    switch (source.kind) {
      case "devgen":
        this.devgenProfile = source.profile;
        break;
      case "sim":
        this.simAddr = source.addr;
        break;
      case "pcap":
        this.pcapPath = source.path;
        this.pcapPace = source.pace;
        break;
      case "pcapStream":
        this.pcapStreamAddr = source.addr;
        break;
      case "live":
        this.liveInterfaceId = source.interfaceId;
        this.liveFilter = source.filter ?? "";
        break;
      case "remote":
        this.relayAddr = source.address;
        this.relayInterface = source.interface;
        this.relayFilter = source.filter ?? "";
        this.relayRules = source.rules.join("\n");
        break;
      case "virtual":
        break;
      case "can":
        this.canChannels = source.channels.map((c) => canChannelKey(c.driver ?? "socketcan", c.id));
        this.canRates = {
          ...this.canRates,
          ...Object.fromEntries(
            source.channels.flatMap((c) =>
              c.bitrate
                ? [[canChannelKey(c.driver ?? "socketcan", c.id), { bitrate: c.bitrate, ...(c.dataBitrate ? { dataBitrate: c.dataBitrate } : {}) }]]
                : [],
            ),
          ),
        };
        break;
    }
  }

  private buildSnapshot(): SessionSnapshot {
    return {
      running: this.running,
      sourceKind: this.sourceKind,
      simAddr: this.simAddr,
      pcapPath: this.pcapPath,
      pcapPace: this.pcapPace,
      pcapStreamAddr: this.pcapStreamAddr,
      liveInterfaceId: this.liveInterfaceId,
      liveFilter: this.liveFilter,
      relayAddr: this.relayAddr,
      relayInterface: this.relayInterface,
      relayFilter: this.relayFilter,
      relayRules: this.relayRules,
      canChannels: this.canChannels,
      canRates: this.canRates,
      linkStatus: this.linkStatus,
      sessionInfo: this.sessionInfo,
      stats: this.stats,
      lastError: this.lastError,
      fileReturnKind: this.fileReturnKind(),
    };
  }

  private publish(): void {
    this.saveSourceIfChanged();
    this.snapshot = this.buildSnapshot();
    for (const cb of this.listeners) cb();
  }
}

/** Application-wide capture session singleton. */
export const sessionStore = new SessionStore();

if (import.meta.env.DEV) {
  // Perf/E2E harness handle: rate profile + session control without UI clicks.
  (globalThis as { __radeauSession?: SessionStore }).__radeauSession = sessionStore;
}
