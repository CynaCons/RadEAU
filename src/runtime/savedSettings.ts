/**
 * Settings that stick between starts (SRS_visual_ui VU-031) and rest-bus
 * presets (SRS_restbus RB-024..026): the shapes the core's `settings_get` and
 * `restbus_presets` return, and the pure rules that read them. The core owns
 * the file (settings.json in the app config folder); the WebView only reads
 * it at start and reports the capture source when it changes.
 */

import type { PcapPace, SourceKind, CanRate } from "./captureSource";
import type { RestbusTarget } from "./restbusDisplay";

/** The capture source fields as sessionStore keeps them. */
export interface CaptureSettings {
  sourceKind: SourceKind;
  simAddr: string;
  pcapPath: string;
  pcapPace: PcapPace;
  pcapStreamAddr: string;
  liveInterfaceId: string;
  liveFilter: string;
  /** CP-030: the remote relay source, kept like the others. */
  relayAddr: string;
  relayInterface: string;
  relayFilter: string;
  relayRules: string;
  /** CN-043: the chosen CAN interfaces. */
  canChannels: string[];
  /** CN-048: bit rates of adapter channels, by channel key. */
  canRates: Record<string, CanRate>;
}

export interface LastRestbus {
  kind: "path" | "example" | "snapshot";
  source: string;
}

export interface SavedSettings {
  /** VU-038: the app-bar autosave toggle (absent in a file older than v0.1.42: on). */
  autosave?: boolean;
  /** VU-039: the WebView's settings, key -> value (uiSettings.ts). */
  ui?: Record<string, unknown>;
  /** VU-040: the plotted signals as last reported. */
  plot?: unknown;
  /** VU-041: when settings.json was last written, ms since the epoch. */
  savedAtMs?: number | null;
  capture: unknown;
  restbus: { target: RestbusTarget | null; last: LastRestbus | null };
  catalogPath: string | null;
  /** VU-037: last diagnostic database imported from a file. */
  diagDbPath?: string | null;
  /** DG-007, DG-008: saved DoIP connections and the remote-client gate. */
  doip?: { connections: Record<string, unknown>; allowRemoteClients: boolean };
  dir: string | null;
  /** What could not be brought back at this start. */
  restoreNotes: string[];
}

const PLOT_NOTE = "Plotted signals not in the network description any more: ";

/**
 * VU-040: the restore notes that still hold. A plotted signal that did not
 * come back at start can be plotted again later (Try demo loads the demo's
 * databases); `plotted` holds the paths Service.Event.Signal on the plot now.
 */
export function openRestoreNotes(notes: readonly string[], plotted: ReadonlySet<string>): string[] {
  return notes.flatMap((note) => {
    if (!note.startsWith(PLOT_NOTE)) return [note];
    const missing = note.slice(PLOT_NOTE.length).split(", ").filter((path) => !plotted.has(path));
    return missing.length > 0 ? [PLOT_NOTE + missing.join(", ")] : [];
  });
}

export interface RestbusPreset {
  name: string;
  path: string;
  title: string | null;
  messages: number;
  nodes: number;
  modifiedMs: number | null;
  error: string | null;
}

const SOURCE_KINDS: readonly SourceKind[] = ["devgen", "sim", "pcap", "pcapStream", "live", "remote", "virtual", "can"];

const str = (v: unknown): string => (typeof v === "string" ? v : "");

/**
 * VU-031: a stored capture source, or null when absent or not one. Unknown
 * fields are ignored and missing strings read as empty, so an older or newer
 * file never breaks the start.
 */
export function parseCaptureSettings(v: unknown): CaptureSettings | null {
  if (typeof v !== "object" || v === null) return null;
  const o = v as Partial<Record<keyof CaptureSettings, unknown>>;
  const kind = o.sourceKind;
  if (typeof kind !== "string" || !SOURCE_KINDS.includes(kind as SourceKind)) return null;
  return {
    sourceKind: kind as SourceKind,
    simAddr: str(o.simAddr),
    pcapPath: str(o.pcapPath),
    pcapPace: o.pcapPace === "fast" ? "fast" : "realtime",
    pcapStreamAddr: str(o.pcapStreamAddr),
    liveInterfaceId: str(o.liveInterfaceId),
    liveFilter: str(o.liveFilter),
    relayAddr: str(o.relayAddr),
    relayInterface: str(o.relayInterface),
    relayFilter: str(o.relayFilter),
    relayRules: str(o.relayRules),
    canChannels: Array.isArray(o.canChannels)
      ? o.canChannels.filter((c): c is string => typeof c === "string")
      : [],
    canRates: parseCanRates(o.canRates),
  };
}

function parseCanRates(value: unknown): Record<string, CanRate> {
  if (typeof value !== "object" || value === null) return {};
  return Object.fromEntries(
    Object.entries(value as Record<string, Partial<CanRate> | null>).flatMap(([key, rate]) =>
      typeof rate?.bitrate === "number"
        ? [[key, {
            bitrate: rate.bitrate,
            ...(typeof rate.dataBitrate === "number" ? { dataBitrate: rate.dataBitrate } : {}),
          }]]
        : [],
    ),
  );
}

/** Stable key: the store saves only when the source really changed. */
export function captureSettingsKey(c: CaptureSettings): string {
  return JSON.stringify([
    c.sourceKind,
    c.simAddr,
    c.pcapPath,
    c.pcapPace,
    c.pcapStreamAddr,
    c.liveInterfaceId,
    c.liveFilter,
    c.relayAddr,
    c.relayInterface,
    c.relayFilter,
    c.relayRules,
    c.canChannels,
    c.canRates,
  ]);
}

/**
 * VU-031: the target the Rest-bus page starts with. A running rest-bus shows
 * its own target; otherwise the target of the last start, when that
 * interface still exists.
 */
export function initialRestbusTarget(
  saved: RestbusTarget | null,
  interfaceIds: readonly string[] | null,
): RestbusTarget | null {
  if (!saved) return null;
  if (saved.kind === "interface" && interfaceIds !== null && !interfaceIds.includes(saved.interfaceId)) {
    return null;
  }
  return saved;
}

/** RB-024: a valid preset name (the core checks the same rule). */
export function presetNameError(name: string): string | null {
  const n = name.trim();
  if (n.length === 0) return "give the preset a name";
  if ([...n].length > 64) return "at most 64 characters";
  if (n.startsWith(".") || !/^[\p{L}\p{N} ._-]+$/u.test(n)) {
    return "letters, digits, spaces, '-', '_' and '.'";
  }
  return null;
}

/** RB-024: "3 messages · 2 nodes · 5 Dec 2026 06:14". */
export function presetSummary(p: RestbusPreset, locale = "en-GB"): string {
  if (p.error) return "does not load";
  const parts = [
    `${p.messages} message${p.messages === 1 ? "" : "s"}`,
    `${p.nodes} node${p.nodes === 1 ? "" : "s"}`,
  ];
  if (p.modifiedMs !== null) {
    parts.push(
      new Date(p.modifiedMs).toLocaleString(locale, {
        day: "numeric",
        month: "short",
        year: "numeric",
        hour: "2-digit",
        minute: "2-digit",
      }),
    );
  }
  return parts.join(" · ");
}

/** Default file name for an export of the current rest-bus. */
export function exportFileName(configName: string | null): string {
  const base = (configName ?? "rest-bus").trim().replace(/[^\p{L}\p{N}._-]+/gu, "-").replace(/^-+|-+$/g, "");
  return `${base || "rest-bus"}.json`;
}

/**
 * RB-027: the preset name offered for an imported file: its file name
 * without `.json`, with characters a preset name cannot hold made spaces.
 */
export function importPresetName(path: string): string {
  const file = path.split(/[\\/]/).pop() ?? "";
  const stem = file.replace(/\.json$/i, "");
  return stem
    .replace(/[^\p{L}\p{N} ._-]+/gu, " ")
    .replace(/\s+/g, " ")
    .replace(/^[\s.]+/, "")
    .trim()
    .slice(0, 64);
}

/** RB-026: the add-from-catalog sender fields are a MAC and an IPv4 address. */
export function isMac(text: string): boolean {
  return /^[0-9a-f]{2}([:-][0-9a-f]{2}){5}$/i.test(text.trim());
}

export function isIpv4(text: string): boolean {
  const parts = text.trim().split(".");
  return (
    parts.length === 4 &&
    parts.every((p) => /^\d{1,3}$/.test(p) && Number(p) <= 255)
  );
}

/** Multicast and broadcast destinations need no MAC; a unicast one does (no ARP). */
export function destinationNeedsMac(ip: string): boolean {
  if (!isIpv4(ip)) return false;
  const first = Number(ip.trim().split(".")[0]);
  return !(first >= 224 && first <= 239) && ip.trim() !== "255.255.255.255";
}
