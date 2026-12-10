/**
 * The app-bar autosave toggle (SRS_visual_ui §4.3 #4, VU-038) and what
 * Settings › Saved settings shows (VU-041). The core decides what reaches
 * the disk: on, every setting change is written; off, nothing is, and the
 * next start restores the state last saved while on, with the toggle off.
 */

import { settingsGet, settingsReset, settingsSetAutosave } from "./desktop";
import type { SavedSettings } from "./savedSettings";
import { flushUiSettings, hydrateUiSettings } from "./uiSettings";
import type { ExternalStore } from "./useStoreSelector";

export interface AutosaveSnapshot {
  readonly on: boolean;
  /** Settings folder, null in browser mode. */
  readonly dir: string | null;
  readonly savedAtMs: number | null;
  readonly error: string | null;
}

const errText = (e: unknown): string => (e instanceof Error ? e.message : String(e));

class AutosaveStore implements ExternalStore<AutosaveSnapshot> {
  private snap: AutosaveSnapshot = { on: true, dir: null, savedAtMs: null, error: null };
  private listeners = new Set<() => void>();

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): AutosaveSnapshot => this.snap;

  private patch(p: Partial<AutosaveSnapshot>): void {
    this.snap = { ...this.snap, ...p };
    for (const cb of this.listeners) cb();
  }

  /** From settings_get (start, refresh). */
  load(s: SavedSettings | null): void {
    if (!s) return;
    this.patch({ on: s.autosave !== false, dir: s.dir, savedAtMs: s.savedAtMs ?? null });
  }

  async refresh(): Promise<void> {
    try {
      this.load(await settingsGet());
    } catch {
      // Keep what is shown.
    }
  }

  /** The toggle: pending setting changes go first, so "off" freezes them too. */
  async set(on: boolean): Promise<void> {
    if (on === this.snap.on) return;
    const before = this.snap.on;
    this.patch({ on, error: null });
    try {
      await flushUiSettings();
      this.load(await settingsSetAutosave(on));
    } catch (e) {
      this.patch({ on: before, error: errText(e) });
    }
  }

  /** VU-041: every saved setting forgotten; the view's choices go back to their defaults now. */
  async reset(): Promise<void> {
    try {
      await flushUiSettings();
      const s = await settingsReset();
      hydrateUiSettings({});
      this.load(s);
      this.patch({ on: true, error: null });
    } catch (e) {
      this.patch({ error: errText(e) });
    }
  }
}

export const autosaveStore = new AutosaveStore();
