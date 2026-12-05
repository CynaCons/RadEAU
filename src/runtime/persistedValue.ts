/**
 * A small external store for one UI preference kept between starts in the
 * WebView's localStorage (the frame-rate limit, the trace column widths).
 * Reads fall back to the default on a missing or malformed value; a failed
 * write (storage unavailable) keeps the value for this run only.
 */

import type { ExternalStore } from "./useStoreSelector";

export class PersistedValue<T> implements ExternalStore<T> {
  private value: T;
  private listeners = new Set<() => void>();

  constructor(
    readonly key: string,
    parse: (raw: string | null) => T,
    private readonly serialize: (value: T) => string = (v) => JSON.stringify(v),
  ) {
    let raw: string | null = null;
    try {
      raw = localStorage.getItem(key);
    } catch {
      raw = null;
    }
    this.value = parse(raw);
  }

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): T => this.value;

  set(value: T): void {
    if (Object.is(value, this.value)) return;
    this.value = value;
    try {
      localStorage.setItem(this.key, this.serialize(value));
    } catch {
      // Storage unavailable: the value applies to this run only.
    }
    for (const cb of this.listeners) cb();
  }
}
