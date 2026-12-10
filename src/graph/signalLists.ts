/**
 * Signals view side lists: catalog search (GR-011), resizable panel widths
 * kept between starts (GR-010), and the drag payloads that tell a catalog
 * drag from a plotted-list drag (GR-012, MG-005). Pure logic, no React.
 */
import type { CatalogService } from "../runtime/desktop";

// ── Search (GR-011) ──────────────────────────────────────────────────────────

/** Lower-cased words of a query; empty when the query is blank. */
export function queryWords(query: string): string[] {
  return query.toLowerCase().split(/\s+/).filter((w) => w !== "");
}

/** A name matches when it contains every word, in any order, ignoring case. */
export function matchesAllWords(name: string, words: readonly string[]): boolean {
  if (words.length === 0) return true;
  const n = name.toLowerCase();
  return words.every((w) => n.includes(w));
}

export interface SearchResult {
  /** Services pruned to the events and signals that match. */
  readonly services: CatalogService[];
  /** Matching signals in total (before any display cap). */
  readonly matches: number;
}

/** Filters services to the signals whose name contains every query word. */
export function filterServices(services: readonly CatalogService[], words: readonly string[]): SearchResult {
  if (words.length === 0) {
    const matches = services.reduce((n, s) => n + s.events.reduce((m, e) => m + e.signals.length, 0), 0);
    return { services: [...services], matches };
  }
  let matches = 0;
  const out: CatalogService[] = [];
  for (const svc of services) {
    const events = [];
    for (const ev of svc.events) {
      const signals = ev.signals.filter((s) => matchesAllWords(s.name, words));
      if (signals.length === 0) continue;
      matches += signals.length;
      events.push({ ...ev, signals });
    }
    if (events.length > 0) out.push({ ...svc, events });
  }
  return { services: out, matches };
}

/** Rows rendered at most while a search is active; typing more narrows it. */
export const SEARCH_RENDER_CAP = 500;

/** Caps a search result to `cap` signals, keeping whole services/events in order. */
export function capSignals(services: readonly CatalogService[], cap: number): CatalogService[] {
  let left = cap;
  const out: CatalogService[] = [];
  for (const svc of services) {
    if (left <= 0) break;
    const events = [];
    for (const ev of svc.events) {
      if (left <= 0) break;
      const signals = ev.signals.slice(0, left);
      left -= signals.length;
      events.push({ ...ev, signals });
    }
    out.push({ ...svc, events });
  }
  return out;
}

// ── Panel widths (GR-010) ────────────────────────────────────────────────────

export type PanelKey = "explorer" | "legend";

export interface PanelLimits {
  readonly min: number;
  readonly max: number;
  readonly def: number;
}

export const PANEL_LIMITS: Readonly<Record<PanelKey, PanelLimits>> = {
  explorer: { min: 220, max: 720, def: 340 },
  legend: { min: 180, max: 560, def: 240 },
};

export function clampWidth(key: PanelKey, w: number): number {
  const { min, max, def } = PANEL_LIMITS[key];
  if (!Number.isFinite(w)) return def;
  return Math.round(Math.min(max, Math.max(min, w)));
}

export type PanelWidths = Record<PanelKey, number>;

export function defaultWidths(): PanelWidths {
  return { explorer: PANEL_LIMITS.explorer.def, legend: PANEL_LIMITS.legend.def };
}

/**
 * Stored widths (settings.json `ui`, signals.panelWidths), clamped to
 * today's limits; defaults for anything unreadable. Accepts the object or
 * its JSON text (the localStorage form before v0.1.42).
 */
export function parsePanelWidths(stored: unknown): PanelWidths {
  const out = defaultWidths();
  let v: unknown = stored;
  if (typeof v === "string") {
    try {
      v = JSON.parse(v);
    } catch {
      return out;
    }
  }
  if (typeof v !== "object" || v === null) return out;
  const o = v as Partial<Record<PanelKey, unknown>>;
  for (const k of ["explorer", "legend"] as const) {
    const w = o[k];
    if (typeof w === "number") out[k] = clampWidth(k, w);
  }
  return out;
}

// ── Drag payloads (GR-012, MG-005) ───────────────────────────────────────────

/**
 * Extra type set by plotted-list rows, so the plotted list ignores its own
 * rows (dragover only exposes types, not data) and panes treat it as a move.
 */
export const PLOTTED_DRAG_TYPE = "application/x-radeau-plotted";

/** Drop effect a pane or list should advertise for a drag's allowed effect. */
export function dropEffectFor(effectAllowed: string): "copy" | "move" {
  return effectAllowed === "move" ? "move" : "copy";
}
