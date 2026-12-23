/**
 * A view's copy of one of the core's passive models (CAN, SD, PTP,
 * topology): of the current or last session, or of the listed capture file
 * (CP-048). Asking for another source drops what was shown at once, so one
 * file's numbers are never read as another's.
 */
export interface CoreModelSnapshot<T> {
  readonly data: T | null;
  readonly error: string | null;
}

export class CoreModelStore<T> {
  private snapshot: CoreModelSnapshot<T> = { data: null, error: null };
  private listeners = new Set<() => void>();
  private inFlight: Promise<void> | null = null;
  private path: string | null = null;

  constructor(private readonly fetch: (path: string | null) => Promise<T>) {}

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): CoreModelSnapshot<T> => this.snapshot;

  /** Single-flight per source: overlapping calls share the request in progress. */
  refresh(path: string | null = null): Promise<void> {
    if (path !== this.path) {
      this.path = path;
      this.inFlight = null;
      this.set({ data: null, error: null });
    }
    if (this.inFlight) return this.inFlight;
    const request: Promise<void> = this.fetch(path)
      .then((data) => {
        if (path === this.path) this.set({ data, error: null });
      })
      .catch((err: unknown) => {
        if (path !== this.path) return;
        const message = err instanceof Error ? err.message : String(err);
        if (this.snapshot.error !== message) this.set({ data: this.snapshot.data, error: message });
      })
      .finally(() => {
        if (this.inFlight === request) this.inFlight = null;
      });
    this.inFlight = request;
    return request;
  }

  applyForTest(data: T | null): void {
    this.path = null;
    this.set({ data, error: null });
  }

  private set(next: CoreModelSnapshot<T>): void {
    this.snapshot = next;
    for (const cb of this.listeners) cb();
  }
}
