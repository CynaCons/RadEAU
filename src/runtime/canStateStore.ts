/**
 * CN-032 / CN-033: the CAN page's and the Network view's copy of the core's
 * per-channel model, and how its numbers read.
 */
import { canState, type CanBusState, type CanChannelState, type CanSnapshot } from "./desktop";

export interface CanStateStoreSnapshot {
  readonly data: CanSnapshot | null;
  readonly error: string | null;
}

/** Poll period while a session runs and a view that shows CAN is visible. */
export const CAN_POLL_MS = 1000;

export class CanStateStore {
  private snapshot: CanStateStoreSnapshot = { data: null, error: null };
  private listeners = new Set<() => void>();
  private inFlight: Promise<void> | null = null;

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): CanStateStoreSnapshot => this.snapshot;

  /** Single-flight fetch: overlapping calls share the request in progress. */
  refresh(): Promise<void> {
    if (this.inFlight) return this.inFlight;
    this.inFlight = canState()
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

  applyForTest(data: CanSnapshot | null): void {
    this.set({ data, error: null });
  }

  private set(next: CanStateStoreSnapshot): void {
    this.snapshot = next;
    for (const cb of this.listeners) cb();
  }
}

export const canStateStore = new CanStateStore();

export type CanTone = "ok" | "pending" | "fault";

export function canTone(state: CanBusState): CanTone {
  if (state === "active") return "ok";
  return state === "warning" || state === "passive" ? "pending" : "fault";
}

const rate = (bps: number): string => (bps >= 1_000_000 ? `${bps / 1_000_000} Mbit/s` : `${bps / 1000} kbit/s`);

/** "500 kbit/s · data 2 Mbit/s", marked when nothing states the rates. */
export function canRates(channel: CanChannelState): string {
  const data = channel.ids.some((id) => id.fd) ? ` · data ${rate(channel.dataBitrate)}` : "";
  return `${rate(channel.bitrate)}${data}${channel.ratesAssumed ? " (assumed)" : ""}`;
}

export function formatMs(ms: number | null): string {
  if (ms === null || !Number.isFinite(ms)) return "—";
  return ms < 10 ? ms.toFixed(2) : ms.toFixed(1);
}
