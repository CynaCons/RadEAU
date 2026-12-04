/** NV-006: the topology canvas's copy of the core's passive topology. */
import { topologySnapshot, type TopologySnapshot } from "./desktop";

export interface TopologyStoreSnapshot {
  readonly data: TopologySnapshot | null;
  readonly error: string | null;
}

/** Poll period while a session runs and the Network view is visible. */
export const TOPOLOGY_POLL_MS = 1000;

export class TopologyStore {
  private snapshot: TopologyStoreSnapshot = { data: null, error: null };
  private listeners = new Set<() => void>();
  private inFlight: Promise<void> | null = null;

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): TopologyStoreSnapshot => this.snapshot;

  /** Single-flight fetch: overlapping calls share the request in progress. */
  refresh(): Promise<void> {
    if (this.inFlight) return this.inFlight;
    this.inFlight = topologySnapshot()
      .then((data) => {
        this.set({ data, error: null });
      })
      .catch((err: unknown) => {
        const message = err instanceof Error ? err.message : String(err);
        if (this.snapshot.error !== message) this.set({ data: this.snapshot.data, error: message });
      })
      .finally(() => {
        this.inFlight = null;
      });
    return this.inFlight;
  }

  applyForTest(data: TopologySnapshot | null): void {
    this.set({ data, error: null });
  }

  private set(next: TopologyStoreSnapshot): void {
    this.snapshot = next;
    for (const cb of this.listeners) cb();
  }
}

export const topologyStore = new TopologyStore();
