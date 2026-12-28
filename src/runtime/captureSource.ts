/**
 * Capture source picker helpers — pure state logic shared by Settings (choice),
 * Trace (degraded link chip), Network (connection truth), and tests. Mirrors
 * the Rust `SourceSpec` tagged union.
 */

import type { RateProfile } from "./devGenMirror";
import type { DependencyStatus } from "./dependencyDisplay";
import type { SessionChannel, SessionEndpoint } from "./frameModel";
import { PROTO_CLASS_COUNT } from "./wireCodes";

export type SourceKind =
  | "devgen"
  | "sim"
  | "pcap"
  | "pcapStream"
  | "live"
  | "remote"
  | "virtual"
  | "can";

export type PcapPace = "realtime" | "fast";

export type CaptureSource =
  | { kind: "devgen"; profile: RateProfile }
  | { kind: "sim"; addr: string }
  | { kind: "pcap"; path: string; pace: PcapPace }
  | { kind: "pcapStream"; addr: string }
  | { kind: "live"; interfaceId: string; filter: string | null }
  /**
   * CP-030: capture on a radeau-relay host's interface; `rules` drop or cut
   * streams on the relay before they cross the link (CP-031).
   */
  | {
      kind: "remote";
      address: string;
      interface: string;
      filter: string | null;
      rules: string[];
    }
  /** The rest-bus virtual bus (RB-013); started by the Simulation view. */
  | { kind: "virtual" }
  /** CN-043, CN-044: CAN interfaces, listened to only. */
  | { kind: "can"; channels: CanChannel[] };

export interface CanChannel {
  driver?: string;
  id: string;
  name?: string;
  /** CN-048: adapter channels only; 500 kbit/s when not given. */
  bitrate?: number;
  /** Data phase rate, which makes an adapter channel CAN FD. */
  dataBitrate?: number;
}

/** CN-048: the rates chosen for one adapter channel. */
export interface CanRate {
  bitrate: number;
  dataBitrate?: number;
}

/** Device row from `capture_list_can_interfaces` (CN-043). */
export interface CanInterfaceInfo {
  driver: string;
  id: string;
  up: boolean;
  virtualBus: boolean;
  fd: boolean;
  bitrate: number | null;
  dataBitrate: number | null;
  listenOnly: boolean;
  /** The adapter's name, when its driver gives one. */
  device: string | null;
  /** SRS_can §2: how far this driver has been checked. */
  support: string;
}

export interface CanInterfaces {
  interfaces: CanInterfaceInfo[];
  /** CN-048: why a driver offers no channel. */
  notes: string[];
}

export const CAN_DRIVER_NAMES: Record<string, string> = {
  socketcan: "SocketCAN",
  kvaser: "Kvaser",
};

/** The rates the Kvaser driver has settings for. */
export const CAN_BITRATES = [
  1_000_000, 500_000, 250_000, 125_000, 100_000, 83_333, 62_500, 50_000, 10_000,
] as const;
export const CAN_FD_BITRATES = [500_000, 1_000_000] as const;
export const CAN_FD_DATA_BITRATES = [500_000, 1_000_000, 2_000_000, 4_000_000, 8_000_000] as const;
export const DEFAULT_CAN_BITRATE = 500_000;

/**
 * How a chosen channel is stored: a SocketCAN interface by its name (which
 * cannot hold a colon), any other channel as `driver:id`.
 */
export function canChannelKey(driver: string, id: string): string {
  return driver === "socketcan" ? id : `${driver}:${id}`;
}

export function canChannelOf(key: string, rate?: CanRate): CanChannel {
  const colon = key.indexOf(":");
  if (colon < 0) return { id: key };
  return {
    driver: key.slice(0, colon),
    id: key.slice(colon + 1),
    bitrate: rate?.bitrate ?? DEFAULT_CAN_BITRATE,
    ...(rate?.dataBitrate ? { dataBitrate: rate.dataBitrate } : {}),
  };
}

/** CN-061: what RadEAU does and does not do on a Linux CAN interface. */
export const CAN_LISTEN_NOTE =
  "RadEAU only receives. Adapter channels are opened listen-only, so they do not acknowledge " +
  "frames. On Linux RadEAU never changes an interface and the system decides whether the " +
  "adapter acknowledges frames: set listen-only with ip link if it must stay silent.";

function rateText(bitsPerSecond: number): string {
  return bitsPerSecond >= 1_000_000
    ? `${bitsPerSecond / 1_000_000} Mbit/s`
    : `${bitsPerSecond / 1000} kbit/s`;
}

/** One interface's settings, as the kernel has them. */
export function canInterfaceSettings(i: CanInterfaceInfo): string {
  const parts: string[] = [];
  if (i.virtualBus) parts.push("virtual");
  if (i.bitrate !== null) parts.push(rateText(i.bitrate));
  if (i.dataBitrate !== null) parts.push(`data ${rateText(i.dataBitrate)}`);
  if (i.device) parts.push(i.device);
  if (i.fd) parts.push("FD");
  if (i.listenOnly) parts.push("listen-only");
  return parts.join(" · ");
}

/** The interfaces found, then the chosen ones that are not there. */
export function canInterfaceRows(
  found: readonly CanInterfaceInfo[],
  selected: readonly string[],
): { id: string; info: CanInterfaceInfo | null }[] {
  const rows = found.map((info) => ({ id: canChannelKey(info.driver, info.id), info }));
  const keys = rows.map((row) => row.id);
  return [
    ...rows,
    ...selected
      .filter((id) => !keys.includes(id))
      .map((id) => ({ id, info: null })),
  ];
}

/** Device row from `capture_list_interfaces` (CP-011). */
export interface InterfaceInfo {
  id: string;
  name: string;
  description: string | null;
  addresses: string[];
  up: boolean;
  loopback: boolean;
}

export type LinkState =
  | "connecting"
  | "connected"
  | "reconnecting"
  | "error"
  | "closed";

export type TimestampSource = "host" | "switch" | "file" | "hardware";

export interface CaptureLinkStatus {
  state: LinkState;
  detail: string | null;
}

export interface CaptureSessionInfo {
  sourceKind: SourceKind;
  scenario: string | null;
  endpoints: SessionEndpoint[];
  /** CN-005: names of the CAN channels seen so far. */
  channels?: SessionChannel[];
  /** Wall-clock ms of relative time 0; null when the source has no anchor. */
  sessionEpochMs: number | null;
  timestampSource: TimestampSource;
}

/**
 * `capture:stats` payload (SP-010 / codes.rs): 1 Hz while running and once
 * at stop. `byClass` is indexed by PROTO_* and length PROTO_CLASS_COUNT.
 */
export interface CaptureStats {
  seq: number;
  elapsedS: number;
  received: number;
  emitted: number;
  accumulatorDropped: number;
  gapRecords: number;
  gapDropped: number;
  malformed: number;
  kernelDropped: number;
  byClass: number[];
  /** Frames appended to the active pcap recording (CP-016). */
  recordingFrames: number;
  /** Bytes written to the active pcap recording (CP-016). */
  recordingBytes: number;
  /** Frames dropped by the recording writer queue (CP-014). */
  recordingDropped: number;
  /** CP-032: the relay's counters, remote capture only. */
  remote?: RemoteCaptureCounters;
}

/** Counters for one reduction rule (CP-031). */
export interface RemoteRuleCounters {
  rule: string;
  packets: number;
  /** Length on the wire of the packets it matched. */
  wireBytes: number;
}

/** `radeau_relay::capture::CaptureCounters` (CP-032). */
export interface RemoteCaptureCounters {
  elapsedS: number;
  captured: number;
  capturedBytes: number;
  forwarded: number;
  forwardedBytes: number;
  droppedByRule: number;
  cut: number;
  queueDropped: number;
  kernelDropped: number;
  ifDropped: number;
  linkBytes: number;
  /** Mbit/s over the last second, and the highest so far. */
  wireMbps: number;
  wireMbpsPeak: number;
  linkMbps: number;
  linkMbpsPeak: number;
  rules: RemoteRuleCounters[];
  error?: string;
}

/** Packets the relay lost (link too slow, kernel buffer, interface). */
export function remoteLost(c: RemoteCaptureCounters): number {
  return c.queueDropped + c.kernelDropped + c.ifDropped;
}

function rate(now: number, peak: number): string {
  return `${now.toFixed(1)} Mbit/s now · peak ${peak.toFixed(1)}`;
}

/**
 * One line per figure for the relay panel: what the relay saw, what it sent
 * and what it lost (CP-032). Rates are over the last second, with the peak.
 */
export function remoteCountersLines(c: RemoteCaptureCounters): {
  id: "captured" | "sent" | "rules" | "lost";
  label: string;
  value: string;
  fault?: boolean;
}[] {
  const n = (v: number) => v.toLocaleString("en-US");
  const lost = remoteLost(c);
  return [
    {
      id: "captured",
      label: "Captured on the relay",
      value: `${n(c.captured)} packets · ${rate(c.wireMbps, c.wireMbpsPeak)} on the wire`,
    },
    {
      id: "sent",
      label: "Sent over the link",
      value: `${n(c.forwarded)} packets · ${rate(c.linkMbps, c.linkMbpsPeak)} on the link`,
    },
    {
      id: "rules",
      label: "Left out by rules",
      value: `${n(c.droppedByRule)} dropped · ${n(c.cut)} cut to headers`,
    },
    {
      id: "lost",
      label: "Lost",
      value:
        lost === 0
          ? "0"
          : `${n(lost)} (link ${n(c.queueDropped)} · kernel ${n(c.kernelDropped)} · interface ${n(c.ifDropped)})`,
      fault: lost > 0,
    },
  ];
}

/** Rules as typed in the text box: one per line, blanks and comments kept out. */
export function parseRuleLines(text: string): string[] {
  return text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0 && !line.startsWith("#"));
}

export const DEFAULT_RELAY_ADDR = "127.0.0.1:47800";

/** Sum of loss counters that drive the Trace `Dropped · n` chip. */
export function lossTotal(stats: CaptureStats): number {
  return (
    stats.accumulatorDropped +
    stats.gapDropped +
    stats.kernelDropped +
    stats.recordingDropped
  );
}

/** Empty per-class vector for browser-mirror / test fixtures. */
export function emptyByClass(): number[] {
  return new Array(PROTO_CLASS_COUNT).fill(0);
}

export const DEFAULT_SIM_ADDR = "127.0.0.1:5560";
export const DEFAULT_DEVGEN_PROFILE: RateProfile = "normal";
export const DEFAULT_PCAP_PACE: PcapPace = "realtime";
/** Default BPF when the live filter field is left empty (CP-012). */
export const DEFAULT_LIVE_BPF_FILTER =
  "udp or tcp or icmp or icmp6 or igmp or arp or ether proto 0x88f7 or ether proto 0x22f0 or ether proto 0x88cc or ether proto 0x88e5 or ether proto 0x888e or vlan";

/** Link states that count as degraded for Trace's status chip (§4.3). */
const DEGRADED_LINK_STATES: ReadonlySet<LinkState> = new Set([
  "connecting",
  "reconnecting",
  "error",
]);

/** Sources that surface a Trace degraded-link chip (sim / pcap stream / live). */
const DEGRADED_LINK_KINDS: ReadonlySet<SourceKind> = new Set([
  "sim",
  "pcapStream",
  "live",
  "remote",
  "can",
]);

/** Simulator link is a desktop-only source; browser mode keeps it disabled. */
export function simSourceAvailable(desktop: boolean): boolean {
  return desktop;
}

/** pcap file / stream sources are desktop-only. */
export function pcapSourceAvailable(desktop: boolean): boolean {
  return desktop;
}

/**
 * Live NIC capture: desktop app and the platform's npcap/libpcap probe row
 * must both be Installed (§5.7).
 */
export function liveSourceAvailable(
  desktop: boolean,
  liveDepStatus: DependencyStatus | null | undefined,
): boolean {
  return desktop && liveDepStatus === "installed";
}

/** Disabled-option reason for the live Interface entry (§5.7). */
export function liveSourceDisabledReason(
  platform: "windows" | "linux" | "other",
): string {
  if (platform === "linux") return "requires libpcap — see Dependencies";
  return "requires Npcap — see Dependencies";
}

/** Primary label for a live interface option: description, else name. */
export function liveInterfacePrimaryLabel(iface: InterfaceInfo): string {
  const d = iface.description?.trim();
  return d || iface.name;
}

/** Secondary line under a live interface option (addresses joined). */
export function liveInterfaceSecondaryText(iface: InterfaceInfo): string {
  return iface.addresses.join(", ");
}

export function buildCaptureSource(
  kind: SourceKind,
  opts: {
    profile?: RateProfile;
    addr?: string;
    path?: string;
    pace?: PcapPace;
    streamAddr?: string;
    interfaceId?: string;
    filter?: string | null;
    relayAddr?: string;
    relayInterface?: string;
    relayFilter?: string;
    relayRules?: string;
    canChannels?: readonly string[];
    canRates?: Readonly<Record<string, CanRate>>;
  } = {},
): CaptureSource {
  if (kind === "can") {
    const channels = (opts.canChannels ?? []).map((key) => canChannelOf(key, opts.canRates?.[key]));
    return { kind: "can", channels };
  }
  if (kind === "remote") {
    const filter = (opts.relayFilter ?? "").trim();
    return {
      kind: "remote",
      address: (opts.relayAddr ?? DEFAULT_RELAY_ADDR).trim() || DEFAULT_RELAY_ADDR,
      interface: (opts.relayInterface ?? "").trim(),
      filter: filter.length > 0 ? filter : null,
      rules: parseRuleLines(opts.relayRules ?? ""),
    };
  }
  if (kind === "sim") {
    return { kind: "sim", addr: (opts.addr ?? DEFAULT_SIM_ADDR).trim() || DEFAULT_SIM_ADDR };
  }
  if (kind === "pcap") {
    return {
      kind: "pcap",
      path: (opts.path ?? "").trim(),
      pace: opts.pace ?? DEFAULT_PCAP_PACE,
    };
  }
  if (kind === "pcapStream") {
    return { kind: "pcapStream", addr: (opts.streamAddr ?? "").trim() };
  }
  if (kind === "virtual") {
    return { kind: "virtual" };
  }
  if (kind === "live") {
    const raw =
      opts.filter === null || opts.filter === undefined
        ? ""
        : String(opts.filter).trim();
    return {
      kind: "live",
      interfaceId: (opts.interfaceId ?? "").trim(),
      filter: raw.length > 0 ? raw : null,
    };
  }
  return { kind: "devgen", profile: opts.profile ?? DEFAULT_DEVGEN_PROFILE };
}

/** Address field is shown only for the simulator source. */
export function showSimAddressField(kind: SourceKind): boolean {
  return kind === "sim";
}

export function showPcapPathField(kind: SourceKind): boolean {
  return kind === "pcap";
}

export function showPcapStreamAddrField(kind: SourceKind): boolean {
  return kind === "pcapStream";
}

export function showLiveInterfaceFields(kind: SourceKind): boolean {
  return kind === "live";
}

export function showRemoteFields(kind: SourceKind): boolean {
  return kind === "remote";
}

/**
 * Trace shows a link chip only while a session runs on a degraded sim,
 * pcap-stream, or live link (connecting / reconnecting / error). Closed is
 * never shown on Trace (CP-005); healthy connected and other sources: hidden.
 * Live has no reconnect — error stays until Stop (CP-013).
 */
export function showDegradedLinkChip(
  running: boolean,
  kind: SourceKind,
  state: LinkState | null | undefined,
): boolean {
  if (!running || !state || !DEGRADED_LINK_KINDS.has(kind)) return false;
  return DEGRADED_LINK_STATES.has(state);
}

/** Controls that choose the source are locked while a capture is live. */
export function sourceControlsDisabled(capturing: boolean): boolean {
  return capturing;
}

/** Tooltip when Interface controls are locked (§5.7 — never silently ignored). */
export function interfaceLockedReason(capturing: boolean): string | null {
  return capturing ? "Interface cannot change while a session is running" : null;
}

export function sourceKindLabel(kind: SourceKind): string {
  switch (kind) {
    case "sim":
      return "Simulator link";
    case "pcap":
      return "pcap file";
    case "pcapStream":
      return "pcap stream";
    case "live":
      return "Physical interface";
    case "remote":
      return "Remote relay";
    case "devgen":
      return "Dev generator";
    case "virtual":
      return "Virtual bus";
    case "can":
      return "CAN bus";
  }
}

/** CP-044: what "Close file" does now, said before the click. */
export function closeFileTooltip(s: {
  running: boolean;
  sourceKind: SourceKind;
  fileReturnKind: SourceKind;
}): string {
  if (s.sourceKind !== "pcap") {
    return s.running
      ? "Close the file; the Trace shows the running capture again"
      : "Close the file; the Trace shows the frame ring again";
  }
  const back = sourceKindLabel(s.fileReturnKind);
  return s.running
    ? `Stop the replay, close the file and go back to ${back}`
    : `Close the file and go back to ${back}`;
}

/**
 * Default Interface source: Dev generator when the build exposes it; else
 * Physical interface when Npcap/libpcap is Installed; else pcap file.
 */
export function defaultSourceKind(opts: {
  devgenAvailable: boolean;
  liveCaptureInstalled: boolean;
}): SourceKind {
  if (opts.devgenAvailable) return "devgen";
  if (opts.liveCaptureInstalled) return "live";
  return "pcap";
}

export function linkChipLabel(state: LinkState): string {
  switch (state) {
    case "connecting":
      return "Connecting";
    case "connected":
      return "Connected";
    case "reconnecting":
      return "Reconnecting";
    case "error":
      return "Error";
    case "closed":
      return "Closed";
  }
}

/** Token CSS variable for the link chip face (never a hex literal). */
export function linkChipColorVar(state: LinkState): string {
  switch (state) {
    case "connected":
      return "var(--success)";
    case "connecting":
    case "reconnecting":
      return "var(--warning)";
    case "error":
      return "var(--error)";
    case "closed":
      return "var(--text-secondary)";
  }
}

export function captureButtonLabel(capturing: boolean, kind: SourceKind): string {
  if (capturing) return "Stop capture";
  switch (kind) {
    case "sim":
      return "Start capture · simulator link";
    case "pcap":
      return "Start capture · pcap file";
    case "pcapStream":
      return "Start capture · pcap stream";
    case "live":
      return "Start capture · physical interface";
    case "remote":
      return "Start capture · remote relay";
    case "devgen":
      return "Start capture · dev generator";
    case "virtual":
      return "Start capture · virtual bus";
    case "can":
      return "Start capture · CAN bus";
  }
}

/** Dropped-chip tooltip: accumulator + gap + kernel + recording (SP-010 / CP-012 / CP-016). */
export function droppedBreakdownTooltip(stats: CaptureStats): string {
  return [
    `Accumulator ${stats.accumulatorDropped.toLocaleString("en-US")}`,
    `Gap ${stats.gapDropped.toLocaleString("en-US")}`,
    `Kernel ${stats.kernelDropped.toLocaleString("en-US")}`,
    `Recording ${stats.recordingDropped.toLocaleString("en-US")}`,
  ].join(" · ");
}

export function pcapPaceCaption(pace: PcapPace): string {
  return pace === "fast"
    ? "Fast: read as quickly as the accumulator allows — never drops frames."
    : "Realtime: sleep to each record's timestamp (50 ms sleep cap).";
}
