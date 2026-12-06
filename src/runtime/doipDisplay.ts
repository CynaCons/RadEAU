/**
 * DoIP page model (SRS_visual_ui §5.6, VU-034, VU-036): the shapes the
 * DoIP methods return (SRS_diagnostics §3, §4, DG-015) and the pure
 * functions that turn them into what the page shows. No I/O here.
 */

/** A stamp as the DoIP methods give it: epoch always, capture axis when a local live capture runs. */
export interface DoipStamp {
  readonly epochNs: number;
  readonly tNs: number | null;
  readonly frameIdx?: number;
  readonly wireTNs?: number;
}

export interface DoipTargetConfig {
  readonly name?: string;
  readonly address: string;
}

export interface DoipConfig {
  readonly entity: string;
  readonly localIp?: string;
  readonly protocolVersion: number;
  readonly testerAddress: string;
  readonly functionalAddress: string;
  readonly activationType: number;
  readonly targets: readonly DoipTargetConfig[];
}

/** `doip_status.testerPresent` (DG-024); null when off. */
export interface TesterPresentStatus {
  readonly enabled: boolean;
  readonly periodMs: number;
  readonly addressing: "functional" | "physical";
  readonly address: string;
  readonly suppressResponse: boolean;
  readonly sent: number;
  readonly periods: { readonly n: number; readonly minMs: number; readonly meanMs: number; readonly maxMs: number } | null;
  readonly positiveAnswers: number;
  readonly negativeAnswers: number;
}

export interface RecoveryAnchor extends DoipStamp {
  readonly name: string;
  readonly seq?: number;
  readonly detail?: { readonly reason?: string; readonly sid?: string };
}

interface CodeCount {
  readonly code: number;
  readonly name: string;
  readonly count: number;
}

/** `doip_status.lastRecovery[target]` and the `recovery` event (DG-031). */
export interface RecoveryReport {
  readonly target: string;
  readonly targetName?: string;
  readonly armedBy: string;
  readonly outcome: string;
  readonly reason?: string;
  readonly probe: string;
  readonly anchors: readonly RecoveryAnchor[];
  readonly afterEcuReset: boolean;
  readonly connectAttempts: number;
  readonly probes: number;
  readonly probeTimeouts: number;
  readonly nrcs: readonly CodeCount[];
  readonly nacks: readonly CodeCount[];
  readonly resetToFirstPositiveMs: number | null;
  readonly tcpDownToFirstPositiveMs: number | null;
  readonly tcpUpToFirstPositiveMs: number | null;
  readonly armedToFirstPositiveMs: number | null;
  readonly resolutionMs: number;
}

export interface RecoveringStatus {
  readonly target: string;
  readonly armedBy: string;
  readonly probing: boolean;
  readonly probes: number;
}

/** `doip_status {conn}` (one connection). */
export interface DoipConnStatus {
  readonly conn: string;
  readonly config: DoipConfig;
  readonly state?: string;
  readonly entityAddress?: string;
  readonly routingCodeName?: string;
  readonly lastError?: string | null;
  readonly lastRxAgeMs?: number | null;
  readonly localAddr?: string | null;
  readonly peerAddr?: string | null;
  readonly outstanding?: number;
  readonly queued?: number;
  readonly connectAttempts?: number;
  /** v0.1.33 supervision (DG-020..033). */
  readonly silent?: boolean;
  readonly reconnect?: boolean;
  readonly testerPresent?: TesterPresentStatus | null;
  readonly recovering?: readonly RecoveringStatus[];
  readonly lastRecovery?: Readonly<Record<string, RecoveryReport>>;
}

/** `doip_status {}` (all connections). */
export interface DoipStatusAll {
  readonly connections: readonly DoipConnStatus[];
  readonly saved: readonly string[];
  readonly allowRemoteClients: boolean;
}

export type DoipOutcome =
  | "positive"
  | "negative"
  | "noResponse"
  | "nack"
  | "connectionLost"
  | "cancelled"
  | "timeout";

interface Sent extends DoipStamp {
  readonly hex: string;
  readonly len: number;
}

interface Ack extends DoipStamp {
  readonly code: number;
  readonly latencyMs: number;
}

interface PendingStamp extends DoipStamp {
  readonly source: string;
}

interface Response extends DoipStamp {
  readonly source: string;
  readonly hex: string;
  readonly len: number;
  readonly positive: boolean;
  readonly nrc?: number;
  readonly nrcName?: string;
  readonly latencyMs: number | null;
}

/** `uds_request` / `uds_result` (DG-015). */
export interface UdsRecord {
  readonly id: number;
  readonly conn: string;
  readonly target: string;
  readonly targetName?: string;
  readonly addressing: "physical" | "functional";
  readonly state: "queued" | "pending" | "done";
  readonly outcome: DoipOutcome | null;
  readonly reason?: string;
  readonly request: Sent;
  readonly suppressPositiveResponse: boolean;
  readonly ack: Ack | null;
  readonly nack: { readonly code: number; readonly name: string } | null;
  readonly pending: readonly PendingStamp[];
  readonly responses: readonly Response[];
  readonly latencyMs: number | null;
  readonly latencySource: "wire" | "host";
  readonly p2Exceeded: boolean;
  readonly p2ExceededByMs: number | null;
  readonly queuedAt: DoipStamp;
  readonly doneAt: DoipStamp | null;
  readonly tNsNote?: string;
}

// ---------------------------------------------------------------------------
// Request input

export type HexParse =
  | { readonly ok: true; readonly hex: string; readonly bytes: number }
  | { readonly ok: false; readonly error: string };

/**
 * The request input takes hex with any spaces, commas or `0x` prefixes. A
 * database template's `{Name:N}` placeholder left in it is named, so a
 * half-filled template is never sent.
 */
export function parseRequestHex(input: string): HexParse {
  const placeholder = /\{[^}]*\}/.exec(input);
  if (placeholder) return { ok: false, error: `fill ${placeholder[0]} first` };
  const compact = input.replace(/0x/gi, "").replace(/[\s,:-]/g, "");
  if (compact === "") return { ok: false, error: "type a request, e.g. 22 F1 90" };
  if (/[^0-9a-f]/i.test(compact)) return { ok: false, error: "hex digits only" };
  if (compact.length % 2 !== 0) return { ok: false, error: "odd number of hex digits" };
  return { ok: true, hex: compact.toUpperCase(), bytes: compact.length / 2 };
}

/** `62F190…` → `62 F1 90 …`, cut after `maxBytes` with the byte count. */
export function spacedHex(hex: string, maxBytes = 32): string {
  const pairs = hex.toUpperCase().match(/../g) ?? [];
  const shown = pairs.slice(0, maxBytes).join(" ");
  return pairs.length > maxBytes ? `${shown} … (${pairs.length} bytes)` : shown;
}

// ---------------------------------------------------------------------------
// Connection

export interface ConnectForm {
  readonly entity: string;
  readonly testerAddress: string;
  readonly targetName: string;
  readonly targetAddress: string;
  readonly functionalAddress: string;
  readonly activationType: string;
  readonly protocolVersion: "2" | "3";
}

export const DEFAULT_CONNECT_FORM: ConnectForm = {
  entity: "",
  testerAddress: "0x0E80",
  targetName: "",
  targetAddress: "",
  functionalAddress: "0xE400",
  activationType: "0x00",
  protocolVersion: "3",
};

/** The form as a connection was configured, so a reconnect needs no typing. */
export function formFromConfig(config: DoipConfig): ConnectForm {
  const first = config.targets[0];
  return {
    entity: config.entity,
    testerAddress: config.testerAddress,
    targetName: first?.name ?? "",
    targetAddress: first?.address ?? "",
    functionalAddress: config.functionalAddress,
    activationType: `0x${config.activationType.toString(16).toUpperCase().padStart(2, "0")}`,
    protocolVersion: config.protocolVersion === 2 ? "2" : "3",
  };
}

const ADDR = /^(0x[0-9a-f]{1,4}|[0-9]{1,5})$/i;

/** `doip_connect` params, or the first field that is wrong. */
export function connectParams(
  form: ConnectForm,
): { ok: true; params: Record<string, unknown> } | { ok: false; error: string } {
  const entity = form.entity.trim();
  if (entity === "") return { ok: false, error: "entity address needed (ip or ip:port)" };
  for (const [label, value] of [
    ["tester address", form.testerAddress],
    ["ECU address", form.targetAddress],
    ["functional address", form.functionalAddress],
  ] as const) {
    if (!ADDR.test(value.trim())) return { ok: false, error: `${label}: 0x0000 to 0xFFFF` };
  }
  const activation = Number(form.activationType.trim());
  if (!Number.isInteger(activation) || activation < 0 || activation > 255) {
    return { ok: false, error: "activation type: 0x00 to 0xFF" };
  }
  const target: Record<string, string> = { address: form.targetAddress.trim() };
  if (form.targetName.trim() !== "") target["name"] = form.targetName.trim();
  return {
    ok: true,
    params: {
      entity,
      testerAddress: form.testerAddress.trim(),
      functionalAddress: form.functionalAddress.trim(),
      activationType: activation,
      protocolVersion: Number(form.protocolVersion),
      targets: [target],
    },
  };
}

export type StateTone = "success" | "warning" | "error" | "idle";

/** Status dot per §5.6: success active, warning on the way, error failed. */
export function stateTone(state: string | undefined): StateTone {
  if (state === "active") return "success";
  if (state === "connecting" || state === "activating" || state === "retrying") return "warning";
  if (state === "failed") return "error";
  return "idle";
}

export function isOpen(state: string | undefined): boolean {
  return state !== undefined && state !== "idle" && state !== "failed";
}

/** `lastRxAgeMs` as the strip shows it. */
export function rxAgeText(ms: number | null | undefined): string {
  if (ms === null || ms === undefined) return "nothing received yet";
  if (ms < 1000) return `last rx ${Math.round(ms)} ms ago`;
  if (ms < 60_000) return `last rx ${(ms / 1000).toFixed(1)} s ago`;
  return `last rx ${Math.round(ms / 60_000)} min ago`;
}

// ---------------------------------------------------------------------------
// History

export const OUTCOME_LABEL: Record<DoipOutcome, string> = {
  positive: "positive",
  negative: "negative",
  noResponse: "no response",
  nack: "NACK",
  connectionLost: "connection lost",
  cancelled: "cancelled",
  timeout: "timeout",
};

export function outcomeTone(rec: Pick<UdsRecord, "state" | "outcome">): StateTone {
  if (rec.state !== "done" || rec.outcome === null) return "warning";
  if (rec.outcome === "positive") return "success";
  if (rec.outcome === "noResponse" || rec.outcome === "cancelled") return "idle";
  return "error";
}

/** Wall-clock time of a stamp, local, to the millisecond. */
export function clockTime(epochNs: number): string {
  const d = new Date(Math.floor(epochNs / 1e6));
  const pad = (n: number, w = 2) => String(n).padStart(w, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}.${pad(d.getMilliseconds(), 3)}`;
}

/** Capture-axis time (the Trace's time column) when the stamp has one. */
export function axisTime(tNs: number | null): string | null {
  return tNs === null ? null : `${(tNs / 1e9).toFixed(6)} s`;
}

export interface HistoryRow {
  readonly id: number;
  readonly time: string;
  readonly target: string;
  readonly request: string;
  readonly outcome: string;
  readonly tone: StateTone;
  readonly nrc: string;
  readonly latency: string;
  readonly pendings: number;
  readonly timing: string;
}

export function historyRow(rec: UdsRecord): HistoryRow {
  const stamp = rec.request.epochNs ? rec.request : rec.queuedAt;
  const negative = rec.responses.find((r) => !r.positive);
  const outcome =
    rec.state !== "done" || rec.outcome === null
      ? rec.state === "queued"
        ? "queued"
        : "waiting"
      : OUTCOME_LABEL[rec.outcome];
  const nrc = negative
    ? `${negative.nrcName ?? "NRC"} (0x${(negative.nrc ?? 0).toString(16).toUpperCase().padStart(2, "0")})`
    : rec.nack
      ? rec.nack.name
      : "";
  const latency =
    rec.latencyMs === null
      ? "—"
      : `${rec.latencyMs.toFixed(rec.latencyMs < 10 ? 3 : 1)} ms${rec.p2Exceeded ? " · P2 exceeded" : ""}`;
  return {
    id: rec.id,
    time: clockTime(stamp.epochNs),
    target: rec.addressing === "functional" ? `${rec.target} (functional)` : rec.targetName ? `${rec.targetName} ${rec.target}` : rec.target,
    request: spacedHex(rec.request.hex, 12),
    outcome,
    tone: outcomeTone(rec),
    nrc,
    latency,
    pendings: rec.pending.length,
    timing: rec.latencySource,
  };
}

export interface StampedMessage {
  readonly key: string;
  readonly label: string;
  readonly dir: "tx" | "rx";
  readonly hex: string | null;
  readonly wall: string;
  readonly axis: string | null;
  readonly fromRequestMs: number | null;
  readonly frameIdx: number | null;
}

/** Every stamped message of one request, in time order (the expanded row). */
export function stampedMessages(rec: UdsRecord): StampedMessage[] {
  const t0 = rec.request.epochNs || null;
  // Epoch nanoseconds exceed 2^53 and lose ~256 ns in a JS number; the
  // capture-axis times are small, so they are used when both ends have one.
  const since = (s: DoipStamp) => {
    if (t0 === null) return null;
    if (s.tNs !== null && rec.request.tNs !== null) return (s.tNs - rec.request.tNs) / 1e6;
    return (s.epochNs - t0) / 1e6;
  };
  const out: StampedMessage[] = [];
  const push = (key: string, label: string, dir: "tx" | "rx", hex: string | null, s: DoipStamp) =>
    out.push({
      key,
      label,
      dir,
      hex: hex === null ? null : spacedHex(hex, 64),
      wall: clockTime(s.epochNs),
      axis: axisTime(s.tNs),
      fromRequestMs: since(s),
      frameIdx: s.frameIdx ?? null,
    });
  if (rec.request.epochNs) push("req", "request", "tx", rec.request.hex, rec.request);
  if (rec.ack) push("ack", `diagnostic ACK 0x${rec.ack.code.toString(16).padStart(2, "0")}`, "rx", null, rec.ack);
  rec.pending.forEach((p, i) => push(`pend-${i}`, `response pending (78) from ${p.source}`, "rx", null, p));
  rec.responses.forEach((r, i) =>
    push(`resp-${i}`, r.positive ? `positive response from ${r.source}` : `negative response from ${r.source}`, "rx", r.hex, r),
  );
  return out.sort((a, b) => (a.fromRequestMs ?? 0) - (b.fromRequestMs ?? 0));
}

/** Newest first, one entry per request id, capped. */
export function mergeHistory(
  history: readonly UdsRecord[],
  incoming: readonly UdsRecord[],
  cap = 200,
): UdsRecord[] {
  const byId = new Map<number, UdsRecord>();
  for (const r of history) byId.set(r.id, r);
  for (const r of incoming) byId.set(r.id, r);
  return [...byId.values()].sort((a, b) => b.id - a.id).slice(0, cap);
}

// ---------------------------------------------------------------------------
// TesterPresent and recovery

/** The cadence line under the TesterPresent switch. */
export function testerPresentText(tp: TesterPresentStatus | null | undefined): string | null {
  if (!tp) return null;
  const where = tp.addressing === "functional" ? `functional ${tp.address}` : `to ${tp.address}`;
  const cadence = tp.periods
    ? ` · gaps ${tp.periods.minMs.toFixed(1)} / ${tp.periods.meanMs.toFixed(1)} / ${tp.periods.maxMs.toFixed(1)} ms (min / mean / max of ${tp.periods.n})`
    : "";
  const answers = tp.suppressResponse ? "" : ` · answers ${tp.positiveAnswers} positive, ${tp.negativeAnswers} negative`;
  return `every ${tp.periodMs} ms ${where} · ${tp.sent} sent${cadence}${answers}`;
}

export const ANCHOR_LABEL: Readonly<Record<string, string>> = {
  resetTx: "reset sent",
  resetRx: "reset answered",
  tcpDown: "TCP down",
  linkDown: "link down",
  linkUp: "link up",
  tcpUp: "TCP up",
  routingActive: "routing active",
  firstPositive: "first positive",
};

export interface TimelinePoint {
  readonly name: string;
  readonly label: string;
  /** ms from the first anchor. */
  readonly atMs: number;
  /** 0..1 along the bar. */
  readonly pos: number;
  /** Capture-axis time, when the anchor has one. */
  readonly axis: string | null;
  readonly frameIdx: number | null;
  /** tcpDown's reason, firstPositive's SID. */
  readonly note: string;
}

/**
 * The recovery's anchors on one bar, first anchor at 0. Capture-axis times
 * are used when every anchor has one (exact); epoch times otherwise
 * (~256 ns of float rounding, far under the report's resolution).
 */
export function recoveryTimeline(report: RecoveryReport): TimelinePoint[] {
  const anchors = report.anchors;
  if (anchors.length === 0) return [];
  const axis = anchors.every((a) => a.tNs !== null);
  const t = (a: RecoveryAnchor) => (axis ? (a.tNs as number) : a.epochNs);
  const t0 = Math.min(...anchors.map(t));
  const span = Math.max(...anchors.map(t)) - t0;
  return anchors.map((a) => {
    const atMs = (t(a) - t0) / 1e6;
    return {
      name: a.name,
      label: ANCHOR_LABEL[a.name] ?? a.name,
      atMs,
      pos: span > 0 ? (t(a) - t0) / span : 0,
      axis: axisTime(a.tNs),
      frameIdx: a.frameIdx ?? null,
      note: a.detail?.reason ?? (a.detail?.sid ? `answer to ${a.detail.sid}` : ""),
    };
  });
}

export interface RecoveryFact {
  readonly label: string;
  readonly value: string;
}

/** The figures beside the timeline; absent durations are left out. */
export function recoveryFacts(r: RecoveryReport): RecoveryFact[] {
  const ms = (v: number | null) => (v === null ? null : `${v.toFixed(1)} ms`);
  const codes = (list: readonly CodeCount[]) => list.map((c) => `${c.name} ×${c.count}`).join(", ");
  const facts: (RecoveryFact | null)[] = [
    { label: "Outcome", value: `${r.outcome}${r.reason ? ` (${r.reason})` : ""}` },
    { label: "Armed by", value: `${r.armedBy}${r.afterEcuReset ? " · loss after ECU reset" : ""}` },
    ms(r.resetToFirstPositiveMs) ? { label: "Reset → first positive", value: ms(r.resetToFirstPositiveMs) as string } : null,
    ms(r.tcpDownToFirstPositiveMs) ? { label: "TCP down → first positive", value: ms(r.tcpDownToFirstPositiveMs) as string } : null,
    ms(r.tcpUpToFirstPositiveMs) ? { label: "TCP up → first positive", value: ms(r.tcpUpToFirstPositiveMs) as string } : null,
    ms(r.armedToFirstPositiveMs) ? { label: "Armed → first positive", value: ms(r.armedToFirstPositiveMs) as string } : null,
    { label: "Probes", value: `${r.probes} of ${spacedHex(r.probe)}${r.probeTimeouts ? `, ${r.probeTimeouts} timed out` : ""}` },
    r.connectAttempts ? { label: "Connect attempts", value: String(r.connectAttempts) } : null,
    r.nrcs.length ? { label: "NRCs", value: codes(r.nrcs) } : null,
    r.nacks.length ? { label: "NACKs", value: codes(r.nacks) } : null,
    { label: "Resolution", value: `${r.resolutionMs} ms` },
  ];
  return facts.filter((f): f is RecoveryFact => f !== null);
}
