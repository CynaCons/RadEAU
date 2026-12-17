/**
 * SC-001..SC-008: the Subscriptions panel's copy of the SOME/IP-SD client's
 * saved config and status, and the form <-> config conversion.
 *
 * The config lives in the core (`settings.json` › `sdClient`); the panel
 * edits a form of strings and saves it shortly after each change once every
 * field reads, so the list comes back after a restart like every other
 * setting. The core checks it again and names any problem.
 */
import {
  sdClientCall,
  type SdClientConfig,
  type SdClientRowState,
  type SdClientStatus,
  type SdClientSubscription,
} from "./desktop";

export interface SdClientSnapshot {
  readonly config: SdClientConfig | null;
  readonly status: SdClientStatus | null;
  /** The last refused save, start or stop, as the core said it. */
  readonly error: string | null;
  readonly busy: "start" | "stop" | null;
  /** When the form was last saved (ms since the epoch), this run. */
  readonly savedAtMs: number | null;
}

/** Status poll period while the page is visible. */
export const SD_CLIENT_POLL_MS = 1000;
/** A form change is saved this long after the last keystroke. */
export const SD_CLIENT_SAVE_DELAY_MS = 600;

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

export class SdClientStore {
  private snapshot: SdClientSnapshot = { config: null, status: null, error: null, busy: null, savedAtMs: null };
  private listeners = new Set<() => void>();

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): SdClientSnapshot => this.snapshot;

  async load(): Promise<void> {
    try {
      const v = await sdClientCall<{ config: SdClientConfig; status: SdClientStatus }>("sd_client_get");
      this.set({ config: v.config, status: v.status });
    } catch (e) {
      this.set({ error: message(e) });
    }
  }

  async refreshStatus(): Promise<void> {
    try {
      const status = await sdClientCall<SdClientStatus>("sd_client_status");
      const startedElsewhere = status.running && this.snapshot.status?.running === false && this.snapshot.busy === null;
      this.set({ status });
      // An agent started it (SC-008): its list is the one that runs.
      if (startedElsewhere) await this.load();
    } catch (e) {
      this.set({ error: message(e) });
    }
  }

  /** SC-001, SC-002: true when the core took it. */
  async save(config: SdClientConfig): Promise<boolean> {
    try {
      const v = await sdClientCall<{ config: SdClientConfig; status: SdClientStatus }>("sd_client_set", { config });
      this.set({ config: v.config, status: v.status, error: null, savedAtMs: Date.now() });
      return true;
    } catch (e) {
      this.set({ error: message(e) });
      return false;
    }
  }

  async start(): Promise<void> {
    this.set({ busy: "start", error: null });
    try {
      const status = await sdClientCall<SdClientStatus>("sd_client_start");
      this.set({ status });
    } catch (e) {
      this.set({ error: message(e) });
    } finally {
      this.set({ busy: null });
    }
  }

  async stop(): Promise<void> {
    this.set({ busy: "stop" });
    try {
      const status = await sdClientCall<SdClientStatus>("sd_client_stop");
      this.set({ status, error: null });
    } catch (e) {
      this.set({ error: message(e) });
    } finally {
      this.set({ busy: null });
    }
  }

  applyForTest(next: Partial<SdClientSnapshot>): void {
    this.set(next);
  }

  private set(next: Partial<SdClientSnapshot>): void {
    this.snapshot = { ...this.snapshot, ...next };
    for (const cb of this.listeners) cb();
  }
}

export const sdClientStore = new SdClientStore();

// ---------------------------------------------------------------------------
// Form

export interface SdClientFormRow {
  readonly name: string;
  readonly serviceId: string;
  /** "any" or an id. */
  readonly instanceId: string;
  readonly eventgroupId: string;
  /** "any" or 0..254. */
  readonly majorVersion: string;
  readonly ttl: string;
  readonly eventPort: string;
  readonly enabled: boolean;
}

export interface SdClientForm {
  readonly localIp: string;
  readonly sdPort: string;
  readonly group: string;
  readonly rows: readonly SdClientFormRow[];
}

export const NEW_ROW: SdClientFormRow = {
  name: "",
  serviceId: "",
  instanceId: "any",
  eventgroupId: "",
  majorVersion: "any",
  ttl: "3",
  eventPort: "",
  enabled: true,
};

const hex4 = (v: string | number): string =>
  typeof v === "number" ? `0x${v.toString(16).toUpperCase().padStart(4, "0")}` : v;

export function formFromConfig(c: SdClientConfig): SdClientForm {
  return {
    localIp: c.localIp,
    sdPort: String(c.sdPort),
    group: c.group,
    rows: c.subscriptions.map((s) => ({
      name: s.name,
      serviceId: hex4(s.serviceId),
      instanceId: hex4(s.instanceId).toUpperCase() === "0XFFFF" ? "any" : hex4(s.instanceId),
      eventgroupId: hex4(s.eventgroupId),
      majorVersion: s.majorVersion === 255 ? "any" : String(s.majorVersion),
      ttl: String(s.ttl),
      eventPort: String(s.eventPort),
      enabled: s.enabled,
    })),
  };
}

/** An id typed as 0x… hex or decimal, 0..0xFFFF. */
export function parseId(text: string): number | null {
  const t = text.trim();
  if (!t) return null;
  const n = /^0x[0-9a-f]+$/i.test(t) ? Number.parseInt(t.slice(2), 16) : /^\d+$/.test(t) ? Number(t) : Number.NaN;
  return Number.isInteger(n) && n >= 0 && n <= 0xffff ? n : null;
}

function parseInt10(text: string, min: number, max: number): number | null {
  const t = text.trim();
  if (!/^\d+$/.test(t)) return null;
  const n = Number(t);
  return n >= min && n <= max ? n : null;
}

const IPV4 = /^(25[0-5]|2[0-4]\d|1?\d?\d)(\.(25[0-5]|2[0-4]\d|1?\d?\d)){3}$/;

/** Field key -> why it does not read, for the red outline (VU-023: dashed). */
export type FormProblems = Record<string, string>;

/** SC-002 in the form: what does not read, keyed `localIp` or `rows.N.field`. */
export function formProblems(f: SdClientForm): FormProblems {
  const p: FormProblems = {};
  if (f.localIp.trim() && !IPV4.test(f.localIp.trim())) p["localIp"] = "not an IPv4 address";
  if (!IPV4.test(f.group.trim())) p["group"] = "not an IPv4 address";
  if (parseInt10(f.sdPort, 1, 65535) === null) p["sdPort"] = "1..65535";
  f.rows.forEach((r, i) => {
    if (parseId(r.serviceId) === null) p[`rows.${i}.serviceId`] = "0x0000..0xFFFF";
    if (r.instanceId.trim().toLowerCase() !== "any" && parseId(r.instanceId) === null)
      p[`rows.${i}.instanceId`] = "any or an id";
    if (parseId(r.eventgroupId) === null) p[`rows.${i}.eventgroupId`] = "0x0000..0xFFFF";
    if (r.majorVersion.trim().toLowerCase() !== "any" && parseInt10(r.majorVersion, 0, 254) === null)
      p[`rows.${i}.majorVersion`] = "any or 0..254";
    if (parseInt10(r.ttl, 1, 0xffffff) === null) p[`rows.${i}.ttl`] = "1..16777215 s";
    if (parseInt10(r.eventPort, 1, 65535) === null) p[`rows.${i}.eventPort`] = "1..65535";
  });
  return p;
}

/** The config the core is sent; null while a field does not read. */
export function configFromForm(f: SdClientForm): SdClientConfig | null {
  if (Object.keys(formProblems(f)).length > 0) return null;
  return {
    localIp: f.localIp.trim(),
    sdPort: Number(f.sdPort.trim()),
    group: f.group.trim(),
    subscriptions: f.rows.map(
      (r): SdClientSubscription => ({
        name: r.name.trim(),
        serviceId: hex4(parseId(r.serviceId) ?? 0),
        instanceId: r.instanceId.trim().toLowerCase() === "any" ? "0xFFFF" : hex4(parseId(r.instanceId) ?? 0),
        eventgroupId: hex4(parseId(r.eventgroupId) ?? 0),
        majorVersion: r.majorVersion.trim().toLowerCase() === "any" ? 255 : Number(r.majorVersion.trim()),
        ttl: Number(r.ttl.trim()),
        eventPort: Number(r.eventPort.trim()),
        enabled: r.enabled,
      }),
    ),
  };
}

/** Same config, ids compared by value. */
export function sameConfig(a: SdClientConfig | null, b: SdClientConfig | null): boolean {
  if (!a || !b) return a === b;
  const norm = (c: SdClientConfig) => JSON.stringify(configFromForm(formFromConfig(c)));
  return norm(a) === norm(b);
}

// ---------------------------------------------------------------------------
// Display

export type SdClientTone = "ok" | "pending" | "fault" | "neutral";

export function sdClientTone(state: SdClientRowState | undefined): SdClientTone {
  switch (state) {
    case "acked":
      return "ok";
    case "searching":
    case "subscribing":
      return "pending";
    case "nacked":
    case "expired":
      return "fault";
    case "off":
    case undefined:
      return "neutral";
  }
}

export function ttlLeftText(row: { state: string; ttlLeftS: number | null }): string {
  if (row.state !== "acked") return "—";
  return row.ttlLeftS === null ? "no expiry" : `${row.ttlLeftS.toFixed(1)} s`;
}

/** Events: the count, then when the last came and whether the count is a shared port's. */
export function eventsText(row: { events: number }): string {
  return row.events.toLocaleString("en-US");
}

export function eventsDetail(row: { events: number; eventsShared?: boolean; lastEventAgoS: number | null }): string {
  const parts: string[] = [];
  if (row.events > 0 && row.lastEventAgoS !== null) {
    parts.push(`${row.lastEventAgoS < 1 ? "<1" : row.lastEventAgoS.toFixed(0)} s ago`);
  }
  if (row.eventsShared) parts.push("shared port");
  return parts.join(" · ");
}

/** One line under the table: what the client sent and received. */
export function sdClientCaption(s: SdClientStatus | null): string {
  if (!s || (!s.running && s.startedAtMs === null)) {
    return "Stopped. Start sends FindService, then subscribes to every matching offer.";
  }
  const c = s.counters;
  const head = s.running
    ? `Running on ${s.localIp ?? "?"}, SD port ${s.sdPort ?? "?"}, group ${s.group ?? "?"}`
    : "Stopped (last run)";
  const parts = [
    `${c.findsSent} finds`,
    `${c.subscribesSent} subscribes`,
    `${c.stopSubscribesSent} stop-subscribes sent`,
    `${c.offersReceived} offers in ${c.sdReceived} SD messages received`,
  ];
  if (c.otherEvents) parts.push(`${c.otherEvents} events for no subscription`);
  if (c.malformed) parts.push(`${c.malformed} malformed`);
  if (c.sendErrors) parts.push(`${c.sendErrors} send errors`);
  return `${head}. ${parts.join(", ")}.`;
}
