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
