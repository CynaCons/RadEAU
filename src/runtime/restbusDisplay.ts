/**
 * Rest-bus page model (SRS_restbus.md RB-017): the shapes the core returns
 * and the pure formatting the Simulation view renders.
 */

export type RestbusMessageType =
  | "raw"
  | "udp"
  | "someipEvent"
  | "someipSdOffer"
  | "udpNm"
  | "pduContainer";

export interface RestbusMessageStatus {
  name: string;
  node: string;
  type: RestbusMessageType;
  enabled: boolean;
  cycleMs: number;
  frameLen: number;
  payload: string;
  /** Named signals the page can edit (0 = raw hex payload). */
  signals: number;
  sent: number;
  errors: number;
  missed: number;
  lateMaxUs: number;
  lateMeanUs: number;
  lastError: string | null;
}

export type RestbusTarget =
  | { kind: "virtual" }
  | { kind: "interface"; interfaceId: string }
  | { kind: "remote"; address: string };

/** RB-037: a radeau-relay session, while the target is remote. */
export interface RestbusRemoteStatus {
  address: string;
  mode: "udp" | "raw";
  description: string;
  connected: boolean;
  disconnect: string | null;
  warnings: string[];
  errors: number;
  lastError: string | null;
}

/** Default relay address: the local end of an SSH tunnel to the relay host. */
export const DEFAULT_RELAY_ADDRESS = "127.0.0.1:47800";

export interface RestbusStatus {
  loaded: boolean;
  name: string | null;
  source: string | null;
  running: boolean;
  target: RestbusTarget | null;
  elapsedS: number;
  sent: number;
  errors: number;
  missed: number;
  frameRate: number;
  virtualUnobserved: number;
  virtualDropped: number;
  virtualObserved: boolean;
  remote?: RestbusRemoteStatus | null;
  messages: RestbusMessageStatus[];
  /** RB-026: simulated stations of the loaded config. */
  nodes?: RestbusNode[];
}

export interface RestbusNode {
  name: string;
  mac: string;
  ip: string | null;
}

export const EMPTY_RESTBUS_STATUS: RestbusStatus = {
  loaded: false,
  name: null,
  source: null,
  running: false,
  target: null,
  elapsedS: 0,
  sent: 0,
  errors: 0,
  missed: 0,
  frameRate: 0,
  virtualUnobserved: 0,
  virtualDropped: 0,
  virtualObserved: false,
  remote: null,
  messages: [],
  nodes: [],
};

/** Value of the target picker: "virtual", "if:<interface id>" or "remote" (address kept apart). */
export function targetKey(target: RestbusTarget): string {
  if (target.kind === "virtual") return "virtual";
  if (target.kind === "remote") return "remote";
  return `if:${target.interfaceId}`;
}

export function targetFromKey(key: string, relayAddress = DEFAULT_RELAY_ADDRESS): RestbusTarget {
  if (key === "remote") return { kind: "remote", address: relayAddress.trim() };
  return key.startsWith("if:")
    ? { kind: "interface", interfaceId: key.slice(3) }
    : { kind: "virtual" };
}

/** host:port with a port in 1..65535; IPv6 hosts in brackets. */
export function isRelayAddress(text: string): boolean {
  const m = /^(\[[0-9a-fA-F:.]+\]|[A-Za-z0-9.-]+):(\d{1,5})$/.exec(text.trim());
  if (!m) return false;
  const port = Number(m[2]);
  return port >= 1 && port <= 65535;
}

/** RB-037: one line about the relay session, or an error when it dropped. */
export function relaySummary(s: RestbusStatus): { text: string; severity: "info" | "warning" | "error" } | null {
  const r = s.remote;
  if (!r) return null;
  if (s.running && !r.connected) {
    return {
      text: `Relay at ${r.address} disconnected${r.disconnect ? `: ${r.disconnect}` : ""}. The relay stopped sending; stop and start again to reconnect.`,
      severity: "error",
    };
  }
  const head = `Relay ${r.address} · ${r.description} (${r.mode === "raw" ? "raw frames" : "UDP, no VLAN or source MAC"})`;
  const notes = [...r.warnings];
  if (r.errors > 0) notes.push(`${r.errors.toLocaleString("en-US")} relay errors, last: ${r.lastError ?? "?"}`);
  return notes.length > 0
    ? { text: `${head}\n${notes.join("\n")}`, severity: "warning" }
    : { text: head, severity: "info" };
}

const TYPE_LABELS: Record<RestbusMessageType, string> = {
  raw: "Raw Ethernet",
  udp: "UDP PDU",
  someipEvent: "SOME/IP event",
  someipSdOffer: "SOME/IP-SD offer",
  udpNm: "UdpNm",
  pduContainer: "PDU container",
};

export function messageTypeLabel(type: RestbusMessageType): string {
  return TYPE_LABELS[type];
}

/** Types whose payload the page can edit in place (container PDUs are edited by agents). */
export function payloadEditable(type: RestbusMessageType): boolean {
  return type === "raw" || type === "udp" || type === "someipEvent" || type === "udpNm";
}

export function formatCycle(ms: number): string {
  return ms === 0 ? "on demand" : `${ms.toLocaleString("en-US", { maximumFractionDigits: 3 })} ms`;
}

/** Parses the cycle field: "" or "0" → 0 (on demand); rejects < 0.1 ms. */
export function parseCycle(text: string): number | null {
  const t = text.trim();
  if (t === "") return 0;
  const v = Number(t);
  if (!Number.isFinite(v) || v < 0 || (v > 0 && v < 0.1)) return null;
  return v;
}

/** Accepts the same hex the core does: pairs of digits, separators ignored. */
export function isHexPayload(text: string): boolean {
  const t = text.trim().replace(/^0x/i, "").replace(/[\s:_-]/g, "");
  return t.length % 2 === 0 && /^[0-9a-fA-F]*$/.test(t);
}

export function formatLate(us: number): string {
  if (us < 1000) return `${Math.round(us)} µs`;
  return `${(us / 1000).toLocaleString("en-US", { maximumFractionDigits: 2 })} ms`;
}

/** One-line totals under the toolbar. */
export function restbusSummary(s: RestbusStatus): string {
  if (!s.loaded) return "No rest-bus loaded";
  const enabled = s.messages.filter((m) => m.enabled).length;
  const parts = [
    `${s.messages.length} messages (${enabled} enabled)`,
    `${s.sent.toLocaleString("en-US")} sent`,
  ];
  if (s.running) {
    parts.push(`${Math.round(s.frameRate).toLocaleString("en-US")} frames/s`);
  }
  if (s.errors > 0) parts.push(`${s.errors.toLocaleString("en-US")} errors`);
  if (s.missed > 0) parts.push(`${s.missed.toLocaleString("en-US")} missed slots`);
  return parts.join(" · ");
}

/** Warning shown when virtual-bus frames are not reaching the trace. */
export function virtualBusWarning(s: RestbusStatus): string | null {
  if (!s.running || s.target?.kind !== "virtual") return null;
  if (!s.virtualObserved) {
    return "No capture is reading the virtual bus: stop the current capture and start the rest-bus again, or pick Virtual bus as the capture source.";
  }
  if (s.virtualDropped > 0) {
    return `${s.virtualDropped.toLocaleString("en-US")} frames dropped: the trace could not keep up with the virtual bus.`;
  }
  return null;
}

// ---------------------------------------------------------------------------
// Signals (SRS_restbus.md RB-020, RB-023): the editor model.

export interface RestbusBitfieldFlag {
  mask: number;
  value: number;
  label: string;
}

export interface RestbusSignal {
  name: string;
  byteOffset: number;
  byteLen: number;
  bitPosition: number | null;
  bitLength: number;
  encoding: "unsigned" | "signed" | "float" | "bool";
  byteOrder: "big" | "little";
  factor: number;
  offset: number;
  unit: string;
  min: number;
  max: number;
  step: number;
  value: number;
  raw: string;
  label: string | null;
  /** Raw value → label (JSON object keys are strings). */
  valueTable?: Record<string, string>;
  bitfield?: RestbusBitfieldFlag[];
  /** signal = editable value; e2e = stamped per send; wire = UdpNm header/PNC bit. */
  source: "signal" | "e2e" | "wire";
}

export interface RestbusE2e {
  profile: string;
  dataId: number | string;
  headerOffset: number;
}

export interface RestbusMessageSignals {
  message: string;
  type: RestbusMessageType;
  pdu?: number;
  pduName?: string;
  payload: string;
  e2e?: RestbusE2e;
  signals: RestbusSignal[];
}

export interface CatalogAddResult {
  message: string;
  notes: string[];
  status: RestbusStatus;
}

/** True when the payload column is derived from signals and not typed as hex. */
export function payloadFromSignals(m: RestbusMessageStatus): boolean {
  return m.signals > 0 && (m.type === "someipEvent" || m.type === "udp");
}

/** One-bit and boolean signals are edited with a switch. */
export function isOnOff(sig: RestbusSignal): boolean {
  return sig.encoding === "bool" || (sig.bitLength === 1 && sig.factor === 1 && sig.offset === 0);
}

export function editable(sig: RestbusSignal): boolean {
  return sig.source !== "e2e";
}

/** Value-table entries as (physical value, label), ordered by raw value. */
export function tableEntries(sig: RestbusSignal): { value: number; label: string }[] {
  return Object.entries(sig.valueTable ?? {})
    .map(([raw, label]) => ({ raw: Number(raw), label }))
    .filter((e) => Number.isFinite(e.raw))
    .sort((a, b) => a.raw - b.raw)
    .map((e) => ({ value: e.raw * sig.factor + sig.offset, label: e.label }));
}

/**
 * Slider bounds, or null when a slider would be useless (unbounded floats,
 * ranges wider than 2^32 steps): the numeric field still edits.
 */
export function sliderSpec(sig: RestbusSignal): { min: number; max: number; step: number } | null {
  const span = sig.max - sig.min;
  if (!Number.isFinite(span) || span <= 0) return null;
  if (sig.encoding === "float") {
    return span <= 1e9 ? { min: sig.min, max: sig.max, step: span / 1000 } : null;
  }
  const step = sig.step > 0 ? sig.step : 1;
  if (span / step > 2 ** 32) return null;
  return { min: sig.min, max: sig.max, step };
}

/** Shortest text that round-trips the physical value at the signal's resolution. */
export function formatSignalValue(sig: RestbusSignal, value: number = sig.value): string {
  if (sig.encoding === "float") return String(Number(value.toPrecision(7)));
  const step = Math.abs(sig.step) || 1;
  const decimals = step >= 1 ? 0 : Math.min(9, Math.ceil(-Math.log10(step) - 1e-9));
  const text = value.toFixed(decimals);
  return decimals > 0 ? text.replace(/0+$/, "").replace(/\.$/, "") : text;
}

/** The numeric field is authoritative: parse, then check against the range. */
export function parseSignalValue(sig: RestbusSignal, text: string): { value: number } | { error: string } {
  const t = text.trim();
  if (t === "") return { error: "enter a value" };
  const v = /^0x[0-9a-f]+$/i.test(t) ? parseInt(t, 16) : Number(t);
  if (!Number.isFinite(v)) return { error: "not a number" };
  const tolerance = Math.max(sig.step / 2, 1e-9);
  if (v < sig.min - tolerance || v > sig.max + tolerance) {
    return { error: `${formatSignalValue(sig, sig.min)}..${formatSignalValue(sig, sig.max)}` };
  }
  return { value: v };
}

/** Bitfield flags currently set in a raw value. */
export function flagsSet(sig: RestbusSignal, value: number = sig.value): Set<string> {
  const raw = Math.round((value - sig.offset) / (sig.factor || 1));
  return new Set((sig.bitfield ?? []).filter((f) => (raw & f.mask) === f.value).map((f) => f.label));
}

/** Toggle one bitfield flag; returns the new physical value. */
export function toggleFlag(sig: RestbusSignal, flag: RestbusBitfieldFlag, on: boolean): number {
  const raw = Math.round((sig.value - sig.offset) / (sig.factor || 1));
  const next = on ? (raw & ~flag.mask) | flag.value : raw & ~flag.mask;
  return next * sig.factor + sig.offset;
}

export function layoutText(sig: RestbusSignal): string {
  const bits =
    sig.bitPosition !== null && sig.bitPosition !== undefined
      ? ` bit ${sig.bitPosition}${sig.bitLength > 1 ? `+${sig.bitLength}` : ""}`
      : "";
  const order = sig.byteLen > 1 && sig.encoding !== "bool" ? (sig.byteOrder === "little" ? " LE" : " BE") : "";
  return `byte ${sig.byteOffset}${sig.byteLen > 1 ? `..${sig.byteOffset + sig.byteLen - 1}` : ""}${bits}${order}`;
}
