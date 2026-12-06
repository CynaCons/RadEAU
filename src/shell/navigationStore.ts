/**
 * The active main view, as a store so a view can send the user to another
 * one (the Network view's links to the panels that moved to Protocols,
 * SRS_visual_ui VU-035). Not kept between starts: the app opens on Trace.
 */

import type { ExternalStore } from "../runtime/useStoreSelector";

class NavigationStore implements ExternalStore<string> {
  private viewId: string;
  private listeners = new Set<() => void>();

  constructor(initial: string) {
    this.viewId = initial;
  }

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): string => this.viewId;

  navigate = (viewId: string): void => {
    if (viewId === this.viewId) return;
    this.viewId = viewId;
    for (const cb of this.listeners) cb();
  };
}

const DEFAULT_VIEW_ID = "trace";

export const navigationStore = new NavigationStore(DEFAULT_VIEW_ID);
