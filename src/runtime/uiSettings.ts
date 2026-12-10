/**
 * Every WebView setting that comes back at start (SRS_visual_ui §4.3a,
 * VU-038..VU-040). Each setting is declared once with `uiSetting(key, …)`:
 * its key in the `ui` section of `settings.json`, its default, how a stored
 * value is read back (anything malformed reads as the default) and a sample
 * non-default value that the inventory test sets and reloads.
 *
 * The core owns the file. At start `startUiSettings` reads the `ui` section
 * (settings_get) before the first render and hands every setting its value;
 * a change is sent to the core as a patch, coalesced over 300 ms. The core
 * writes it unless autosave is off (VU-038), so the WebView always reports
 * and the toggle decides alone what reaches the disk.
 *
 * Browser mode (no desktop core) keeps the same map in localStorage under
 * `radeau.ui`, so `npm run dev` remembers like the app does.
 */

import type { ExternalStore } from "./useStoreSelector";

type Patch = Record<string, unknown>;

export interface UiSettingOptions<T> {
  /** Stored form; default: the value itself (must be JSON). */
  serialize?: (value: T) => unknown;
  /** A non-default value for the inventory round-trip test. */
  sample: T;
  /** Equality for `set`; default Object.is. */
  equals?: (a: T, b: T) => boolean;
}

export class UiSetting<T> implements ExternalStore<T> {
  private value: T;
  private listeners = new Set<() => void>();
  readonly serialize: (value: T) => unknown;
  readonly sample: T;
  private readonly equals: (a: T, b: T) => boolean;

  constructor(
    readonly key: string,
    readonly defaultValue: T,
    readonly parse: (stored: unknown) => T,
    options: UiSettingOptions<T>,
  ) {
    this.value = defaultValue;
    this.serialize = options.serialize ?? ((v) => v);
    this.sample = options.sample;
    this.equals = options.equals ?? Object.is;
  }

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): T => this.value;

  /** A user change: applied at once, saved through the core. */
  set(value: T): void {
    if (this.equals(value, this.value)) return;
    this.value = value;
    queuePatch(this.key, this.serialize(value));
    this.emit();
  }

  /** Loaded from the file (start, reset): applied, not sent back. */
  load(stored: unknown): void {
    let next: T;
    try {
      next = stored === undefined || stored === null ? this.defaultValue : this.parse(stored);
    } catch {
      next = this.defaultValue;
    }
    if (this.equals(next, this.value)) return;
    this.value = next;
    this.emit();
  }

  private emit(): void {
    for (const cb of this.listeners) cb();
  }
}

const registry = new Map<string, UiSetting<unknown>>();

export function uiSetting<T>(
  key: string,
  defaultValue: T,
  parse: (stored: unknown) => T,
  options: UiSettingOptions<T>,
): UiSetting<T> {
  if (registry.has(key)) throw new Error(`ui setting ${key} declared twice`);
  const s = new UiSetting<T>(key, defaultValue, parse, options);
  registry.set(key, s as UiSetting<unknown>);
  return s;
}

/** Every declared setting (the inventory test walks these). */
export function uiSettings(): readonly UiSetting<unknown>[] {
  return [...registry.values()];
}

// ---------------------------------------------------------------- parsers

export const parseBool =
  (fallback: boolean) =>
  (v: unknown): boolean =>
    typeof v === "boolean" ? v : v === "true" ? true : v === "false" ? false : fallback;

export const parseString =
  (fallback: string, maxLength = 4096) =>
  (v: unknown): string =>
    typeof v === "string" ? v.slice(0, maxLength) : fallback;

export function parseOneOf<T extends string | number>(options: readonly T[], fallback: T) {
  return (v: unknown): T => {
    const hit = options.find((o) => o === v || String(o) === v);
    return hit ?? fallback;
  };
}

export const parseNumber =
  (fallback: number, min: number, max: number) =>
  (v: unknown): number => {
    const n = typeof v === "string" ? Number(v) : v;
    return typeof n === "number" && Number.isFinite(n) ? Math.min(max, Math.max(min, n)) : fallback;
  };

/** Stored strings that hold JSON (the old localStorage form) read as their value. */
export function unwrapJson(v: unknown): unknown {
  if (typeof v !== "string") return v;
  try {
    return JSON.parse(v);
  } catch {
    return v;
  }
}

// ---------------------------------------------------------------- persistence

export interface UiSink {
  /** Sends changed keys (null = back to default). */
  send(patch: Patch): Promise<void>;
}

const FLUSH_MS = 300;
const BROWSER_KEY = "radeau.ui";

let sink: UiSink | null = null;
let pending: Patch = {};
let timer: ReturnType<typeof setTimeout> | null = null;
let lastFlush: Promise<void> = Promise.resolve();

function queuePatch(key: string, value: unknown): void {
  pending[key] = value;
  if (timer === null) timer = setTimeout(() => void flushUiSettings(), FLUSH_MS);
}

/** Sends what is pending now (before the autosave toggle changes, at close). */
export function flushUiSettings(): Promise<void> {
  if (timer !== null) {
    clearTimeout(timer);
    timer = null;
  }
  const patch = pending;
  pending = {};
  if (Object.keys(patch).length === 0 || sink === null) return lastFlush;
  const target = sink;
  lastFlush = lastFlush.then(() => target.send(patch)).catch(() => undefined);
  return lastFlush;
}

/** The localStorage sink of browser mode (and the unit tests). */
export function browserSink(storage: Storage | null = safeLocalStorage()): UiSink {
  return {
    send(patch) {
      if (!storage) return Promise.resolve();
      const current = readBrowserUi(storage);
      for (const [k, v] of Object.entries(patch)) {
        if (v === null || v === undefined) delete current[k];
        else current[k] = v;
      }
      try {
        storage.setItem(BROWSER_KEY, JSON.stringify(current));
      } catch {
        // Storage unavailable: this run only.
      }
      return Promise.resolve();
    },
  };
}

export function readBrowserUi(storage: Storage | null = safeLocalStorage()): Patch {
  if (!storage) return {};
  try {
    const v: unknown = JSON.parse(storage.getItem(BROWSER_KEY) ?? "{}");
    return typeof v === "object" && v !== null && !Array.isArray(v) ? (v as Patch) : {};
  } catch {
    return {};
  }
}

function safeLocalStorage(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

/** Hands every setting its stored value (missing keys take their default). */
export function hydrateUiSettings(ui: Patch): void {
  for (const s of registry.values()) s.load(ui[s.key]);
}

/** The `ui` section as it would be saved now. */
export function uiSnapshot(): Patch {
  const out: Patch = {};
  for (const s of registry.values()) out[s.key] = s.serialize(s.getSnapshot());
  return out;
}

export function setUiSink(next: UiSink | null): void {
  sink = next;
}

// ---------------------------------------------------------------- migration

/**
 * VU-039: the localStorage keys of v0.1.25–v0.1.41 and their `ui` keys.
 * Read once at the first start of v0.1.42, copied (a key already in the file
 * wins) and removed.
 */
export const LEGACY_KEYS: Readonly<Record<string, string>> = {
  "radeau.ui.maxFps": "performance.maxFps",
  "radeau.trace.columnWidths": "trace.columnWidths",
  "radeau.protocols.page": "protocols.page",
  "radeau.protocols.railExpanded": "protocols.railExpanded",
  "radeau.simulation.railExpanded": "simulation.railExpanded",
  "radeau.signals.panelWidths": "signals.panelWidths",
  "radeau.graph.renderer": "signals.renderer",
};

/** Takes the legacy keys out of `storage`; returns the patch to apply over `ui`. */
export function migrateLegacy(storage: Storage | null, ui: Patch): Patch {
  const patch: Patch = {};
  if (!storage) return patch;
  for (const [legacy, key] of Object.entries(LEGACY_KEYS)) {
    let raw: string | null = null;
    try {
      raw = storage.getItem(legacy);
    } catch {
      raw = null;
    }
    if (raw === null) continue;
    if (!(key in ui)) patch[key] = unwrapJson(raw);
    try {
      storage.removeItem(legacy);
    } catch {
      // Keep going: the file is the source from now on.
    }
  }
  return patch;
}

// ---------------------------------------------------------------- start

export interface StartDeps {
  /** settings_get's `ui` section; null in browser mode or on failure. */
  load: () => Promise<Patch | null>;
  sink: UiSink | null;
  storage: Storage | null;
}

/**
 * Before the first render: reads the stored settings, folds in the legacy
 * localStorage keys once, and hands every setting its value.
 */
export async function startUiSettings(deps: StartDeps): Promise<void> {
  let ui: Patch | null = null;
  try {
    ui = await deps.load();
  } catch {
    ui = null;
  }
  const desktop = deps.sink !== null;
  const base = desktop ? (ui ?? {}) : readBrowserUi(deps.storage);
  setUiSink(desktop ? deps.sink : browserSink(deps.storage));
  const migrated = migrateLegacy(deps.storage, base);
  const merged = { ...base, ...migrated };
  hydrateUiSettings(merged);
  if (Object.keys(migrated).length > 0) {
    // Saved in their read-back form (the old keys held strings).
    for (const k of Object.keys(migrated)) {
      const s = registry.get(k);
      if (s) pending[k] = s.serialize(s.getSnapshot());
    }
    await flushUiSettings();
  }
}

/** Test hook: forget pending writes and go back to defaults. */
export function resetUiSettingsForTest(): void {
  if (timer !== null) clearTimeout(timer);
  timer = null;
  pending = {};
  sink = null;
  hydrateUiSettings({});
}
