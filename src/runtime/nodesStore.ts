/**
 * AU-035: the node plane's nodes for the Network view, from the core's
 * `nodes:state` event (every state change) and `nodes_list` (counters).
 */
import { nodesList, onNodesState, type NodesList } from "./desktop";

/** Counter refresh while nodes are attached and the Network view is visible. */
export const NODES_POLL_MS = 1000;

export class NodesStore {
  private snapshot: NodesList | null = null;
  private listeners = new Set<() => void>();
  private inFlight: Promise<void> | null = null;

  constructor() {
    onNodesState((list) => this.set(list));
  }

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): NodesList | null => this.snapshot;

  /** Single-flight fetch; errors keep the last list. */
  refresh(): Promise<void> {
    if (this.inFlight) return this.inFlight;
    this.inFlight = nodesList()
      .then((list) => this.set(list))
      .catch(() => {})
      .finally(() => {
        this.inFlight = null;
      });
    return this.inFlight;
  }

  applyForTest(list: NodesList | null): void {
    this.set(list);
  }

  private set(next: NodesList | null): void {
    this.snapshot = next;
    for (const cb of this.listeners) cb();
  }
}

export const nodesStore = new NodesStore();
