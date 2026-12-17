/**
 * Compu scale (value table) labels for plotted signals (GR-024). A catalog
 * signal whose COMPU-METHOD is a TEXTTABLE (or a scale with text entries)
 * carries `valueTable` (raw value → text); a BITFIELD_TEXTTABLE carries
 * `bitfield` (label when `raw & mask == value`). The chart holds physical
 * values (raw × factor + offset), so the raw value is recovered from the
 * signal's own scaling before the lookup.
 */
import type { CatalogService, SignalKey } from "../runtime/desktop";
import { formatValue } from "./measure";

export interface BitfieldLabel {
  readonly mask: number;
  readonly value: number;
  readonly label: string;
}

export interface ValueTable {
  readonly factor: number;
  readonly offset: number;
  /** Raw value → text, sorted by raw value. */
  readonly entries: readonly (readonly [number, string])[];
  readonly bitfield: readonly BitfieldLabel[];
}

const cache = new WeakMap<readonly CatalogService[], Map<string, ValueTable | null>>();

function key(k: SignalKey): string {
  return `${k.service}:${k.event}:${k.signal}`;
}

function build(services: readonly CatalogService[]): Map<string, ValueTable | null> {
  const map = new Map<string, ValueTable | null>();
  for (const svc of services) {
    for (const ev of svc.events) {
      for (const sig of ev.signals) {
        const entries = Object.entries(sig.valueTable ?? {})
          .map(([raw, text]) => [Number(raw), text] as const)
          .filter(([raw]) => Number.isFinite(raw))
          .sort((a, b) => a[0] - b[0]);
        const bitfield = sig.bitfield ?? [];
        if (entries.length === 0 && bitfield.length === 0) continue;
        map.set(`${svc.serviceId}:${ev.eventId}:${sig.name}`, {
          factor: Number.isFinite(sig.factor) && sig.factor !== 0 ? sig.factor : 1,
          offset: Number.isFinite(sig.offset) ? sig.offset : 0,
          entries,
          bitfield,
        });
      }
    }
  }
  return map;
}

/** The signal's value table in the loaded catalog, or null when it has none. */
export function valueTableOf(services: readonly CatalogService[], signal: SignalKey): ValueTable | null {
  let map = cache.get(services);
  if (!map) {
    map = build(services);
    cache.set(services, map);
  }
  return map.get(key(signal)) ?? null;
}

/** The raw value behind a physical one, when it is a whole number. */
export function rawOf(vt: ValueTable, physical: number): number | null {
  const raw = (physical - vt.offset) / vt.factor;
  const r = Math.round(raw);
  return Math.abs(raw - r) <= 1e-6 * Math.max(1, Math.abs(r)) ? r : null;
}

/** The text of a physical value: its table entry, or the bitfield flags set ("A | B"). */
export function valueLabel(vt: ValueTable | null, physical: number | null): string | null {
  if (vt === null || physical === null || !Number.isFinite(physical)) return null;
  const raw = rawOf(vt, physical);
  if (raw === null) return null;
  for (const [r, text] of vt.entries) if (r === raw) return text;
  if (vt.bitfield.length === 0 || raw < 0) return null;
  const big = BigInt(raw);
  const flags = vt.bitfield
    .filter((b) => (big & BigInt(Math.trunc(b.mask))) === BigInt(Math.trunc(b.value)))
    .map((b) => b.label);
  return flags.length > 0 ? flags.join(" | ") : null;
}

/** A value as the readout and legend show it: `Drive (2)` with a label, else the number. */
export function formatLabelled(
  vt: ValueTable | null,
  v: number | null,
  format: (v: number | null) => string = formatValue,
): string {
  const label = valueLabel(vt, v);
  return label === null ? format(v) : `${label} (${format(v)})`;
}

/** One entry of the compu scale panel (GR-026). */
export interface ValueTableRow {
  /** Stable key: `v<raw>` for a table entry, `b<i>` for a bitfield entry. */
  readonly key: string;
  /** Physical value of a table entry (raw × factor + offset); null for a bitfield entry. */
  readonly physical: number | null;
  /** Raw value of a table entry, or `mask/value` in hex for a bitfield entry. */
  readonly raw: string;
  readonly text: string;
}

export function valueTableRows(vt: ValueTable): ValueTableRow[] {
  const rows: ValueTableRow[] = vt.entries.map(([raw, text]) => ({
    key: `v${raw}`,
    physical: raw * vt.factor + vt.offset,
    raw: String(raw),
    text,
  }));
  vt.bitfield.forEach((b, i) =>
    rows.push({
      key: `b${i}`,
      physical: null,
      raw: `0x${b.mask.toString(16).toUpperCase()}/0x${b.value.toString(16).toUpperCase()}`,
      text: b.label,
    }),
  );
  return rows;
}

/** Rows whose text, raw or physical value contains every typed word, ignoring case. */
export function filterValueTableRows(rows: readonly ValueTableRow[], query: string): ValueTableRow[] {
  const words = query.toLowerCase().split(/\s+/).filter((w) => w !== "");
  if (words.length === 0) return rows.slice();
  return rows.filter((r) => {
    const hay = `${r.text} ${r.raw} ${r.physical === null ? "" : formatValue(r.physical)}`.toLowerCase();
    return words.every((w) => hay.includes(w));
  });
}

/** Keys of the rows a physical value lands on: its table entry, or every bitfield entry it matches. */
export function rowKeysFor(vt: ValueTable, physical: number | null): Set<string> {
  const out = new Set<string>();
  if (physical === null || !Number.isFinite(physical)) return out;
  const raw = rawOf(vt, physical);
  if (raw === null) return out;
  if (vt.entries.some(([r]) => r === raw)) {
    out.add(`v${raw}`);
    return out;
  }
  if (raw < 0) return out;
  const big = BigInt(raw);
  vt.bitfield.forEach((b, i) => {
    if ((big & BigInt(Math.trunc(b.mask))) === BigInt(Math.trunc(b.value))) out.add(`b${i}`);
  });
  return out;
}
