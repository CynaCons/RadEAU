/**
 * The active main view, as a store so a view can send the user to another
 * one (the Network view's links to the panels that moved to Protocols,
 * SRS_visual_ui VU-035). Kept between starts (VU-039, `app.view`): the app
 * opens on the view it was closed on.
 */

import type { ExternalStore } from "../runtime/useStoreSelector";
import { activeViewSetting, VIEW_IDS, type ViewId } from "../runtime/viewSettings";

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
    if ((VIEW_IDS as readonly string[]).includes(viewId)) activeViewSetting.set(viewId as ViewId);
    for (const cb of this.listeners) cb();
  };
}

export const navigationStore = new NavigationStore(activeViewSetting.getSnapshot());

// The saved view arrives before the first render (startUiSettings) and on a reset.
activeViewSetting.subscribe(() => navigationStore.navigate(activeViewSetting.getSnapshot()));
