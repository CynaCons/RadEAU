/**
 * NV-002: the SOME/IP-SD page's copy of the core's passive SD state machine
 * (SD-002..SD-005), and its display rows.
 */
import { sdState, type SdServiceRow, type SdSnapshot, type SdSubscriptionRow, type SdTransition } from "./desktop";

export interface SdStateStoreSnapshot {
  readonly data: SdSnapshot | null;
  readonly error: string | null;
}

/** Poll period while a session runs and the SOME/IP-SD page is visible. */
export const SD_POLL_MS = 1000;
/** Transitions listed, newest first. */
export const SD_TRANSITIONS_SHOWN = 200;

export class SdStateStore {
  private snapshot: SdStateStoreSnapshot = { data: null, error: null };
  private listeners = new Set<() => void>();
  private inFlight: Promise<void> | null = null;

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): SdStateStoreSnapshot => this.snapshot;

  /** Single-flight fetch: overlapping calls share the request in progress. */
  refresh(): Promise<void> {
    if (this.inFlight) return this.inFlight;
    this.inFlight = sdState()
      .then((data) => this.set({ data, error: null }))
      .catch((err: unknown) => {
        const message = err instanceof Error ? err.message : String(err);
        if (this.snapshot.error !== message) this.set({ data: this.snapshot.data, error: message });
      })
      .finally(() => {
        this.inFlight = null;
      });
    return this.inFlight;
  }

  applyForTest(data: SdSnapshot | null): void {
    this.set({ data, error: null });
  }

  private set(next: SdStateStoreSnapshot): void {
    this.snapshot = next;
    for (const cb of this.listeners) cb();
  }
}

export const sdStateStore = new SdStateStore();

/** How a state reads: running, waiting, or a fault (down, refused, lost). */
export type SdTone = "ok" | "pending" | "fault" | "neutral";

export function sdTone(state: string): SdTone {
  switch (state) {
    case "up":
    case "acked":
      return "ok";
    case "requested":
      return "pending";
    case "down":
    case "nacked":
    case "expired":
    case "discarded":
      return "fault";
    default:
      return "neutral";
  }
}

const hex4 = (n: number) => `0x${n.toString(16).padStart(4, "0")}`;
const seconds = (s: number) => `${s.toFixed(3)} s`;

function serviceLabel(service: number, instance: number, name: string | null): string {
  const id = `${hex4(service)}.${instance}`;
  return name ? `${id} ${name}` : id;
}

function endpoint(ip: string, name: string | null): string {
  return name ? `${name} ${ip}` : ip;
}

export interface SdServiceDisplay {
  readonly key: string;
  readonly testId: string;
  readonly service: string;
  readonly server: string;
  readonly state: SdServiceRow["state"];
  readonly reason: string;
  readonly ttl: string;
  readonly since: string;
  readonly offers: string;
  readonly frameIdx: number;
}

export function sdServiceRows(snapshot: SdSnapshot): SdServiceDisplay[] {
  return snapshot.services.map((row) => ({
    key: `${row.service}-${row.instance}-${row.server}`,
    testId: `sd-service-${hex4(row.service)}-${row.instance}`,
    service: serviceLabel(row.service, row.instance, row.name),
    server: endpoint(row.server, row.serverName),
    state: row.state,
    reason: row.reason,
    ttl: row.ttlRemainingS === null ? "—" : `${row.ttlRemainingS.toFixed(1)} / ${row.ttlS} s`,
    since: seconds(row.sinceS),
    offers: row.offers.toLocaleString("en-US"),
    frameIdx: row.frameIdx,
  }));
}

export interface SdSubscriptionDisplay {
  readonly key: string;
  readonly testId: string;
  readonly service: string;
  readonly eventgroup: string;
  readonly client: string;
  readonly server: string;
  readonly state: SdSubscriptionRow["state"];
  readonly reason: string;
  readonly ttl: string;
  readonly since: string;
  readonly frameIdx: number;
}

export function sdSubscriptionRows(snapshot: SdSnapshot): SdSubscriptionDisplay[] {
  return snapshot.subscriptions.map((row) => ({
    key: `${row.service}-${row.instance}-${row.eventgroup}-${row.client}`,
    testId: `sd-subscription-${hex4(row.service)}-${row.eventgroup}-${row.client}`,
    service: serviceLabel(row.service, row.instance, row.name),
    eventgroup: String(row.eventgroup),
    client: endpoint(row.client, row.clientName),
    server: endpoint(row.server, row.serverName),
    state: row.state,
    reason: row.reason,
    ttl: row.ttlRemainingS === null ? "—" : `${row.ttlRemainingS.toFixed(1)} s`,
    since: seconds(row.sinceS),
    frameIdx: row.frameIdx,
  }));
}

export interface SdTransitionDisplay {
  readonly key: string;
  readonly time: string;
  readonly subject: string;
  readonly change: string;
  readonly to: string;
  readonly reason: string;
  readonly frameIdx: number;
}

/** Newest first, at most `limit`. */
export function sdTransitionRows(
  transitions: readonly SdTransition[],
  limit = SD_TRANSITIONS_SHOWN,
): SdTransitionDisplay[] {
  const out: SdTransitionDisplay[] = [];
  for (let i = transitions.length - 1; i >= 0 && out.length < limit; i -= 1) {
    const t = transitions[i];
    if (!t) continue;
    const service = serviceLabel(t.service, t.instance, t.name);
    const subject =
      t.eventgroup === null
        ? `${service} at ${t.server}`
        : `${service} eventgroup ${t.eventgroup}, ${t.client ?? "?"} → ${t.server}`;
    out.push({
      key: `${i}-${t.frameIdx}`,
      time: seconds(t.tS),
      subject,
      change: t.from === null ? t.to : `${t.from} → ${t.to}`,
      to: t.to,
      reason: t.reason,
      frameIdx: t.frameIdx,
    });
  }
  return out;
}

/** The strip line above the tables. */
export function sdCaption(snapshot: SdSnapshot): string {
  const up = snapshot.services.filter((s) => s.state === "up").length;
  const parts = [
    `${up} of ${snapshot.services.length} services up`,
    `${snapshot.subscriptions.length} subscriptions`,
    `${snapshot.messages.toLocaleString("en-US")} SD messages`,
    `at ${seconds(snapshot.nowS)}`,
  ];
  if (snapshot.reboots > 0) parts.push(`${snapshot.reboots} reboot${snapshot.reboots === 1 ? "" : "s"}`);
  return parts.join(" · ");
}
