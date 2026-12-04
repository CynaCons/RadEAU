/**
 * Engine diagnostics (SRS_graphing §2.2): a 500-entry structured ring,
 * exportable as one text blob, plus per-phase timings.
 */

export type DiagLevel = "info" | "warn" | "error" | "fatal";
export type Phase = "pack" | "upload" | "draw" | "overlay";

export interface DiagEntry {
  readonly at: number;
  readonly level: DiagLevel;
  readonly context: string;
  readonly message: string;
  readonly stack?: string;
}

export interface PhaseTiming {
  count: number;
  totalMs: number;
  worstMs: number;
  lastMs: number;
}

export interface DiagnosticsSnapshot {
  readonly renderer: string;
  readonly entries: readonly DiagEntry[];
  readonly phases: Readonly<Record<Phase, PhaseTiming>>;
  readonly counters: Readonly<Record<string, number>>;
}

const CAPACITY = 500;

export class DiagnosticsLog {
  private ring: DiagEntry[] = [];
  private head = 0;
  readonly phases: Record<Phase, PhaseTiming> = {
    pack: { count: 0, totalMs: 0, worstMs: 0, lastMs: 0 },
    upload: { count: 0, totalMs: 0, worstMs: 0, lastMs: 0 },
    draw: { count: 0, totalMs: 0, worstMs: 0, lastMs: 0 },
    overlay: { count: 0, totalMs: 0, worstMs: 0, lastMs: 0 },
  };
  readonly counters: Record<string, number> = {};

  constructor(readonly renderer: string) {}

  log(level: DiagLevel, context: string, message: string, error?: unknown): void {
    const stack =
      (level === "error" || level === "fatal") && error instanceof Error ? error.stack : undefined;
    const entry: DiagEntry = { at: Date.now(), level, context, message, ...(stack ? { stack } : {}) };
    if (this.ring.length < CAPACITY) this.ring.push(entry);
    else {
      this.ring[this.head] = entry;
      this.head = (this.head + 1) % CAPACITY;
    }
  }

  count(name: string, by = 1): void {
    this.counters[name] = (this.counters[name] ?? 0) + by;
  }

  time(phase: Phase, ms: number): void {
    const p = this.phases[phase];
    p.count += 1;
    p.totalMs += ms;
    p.lastMs = ms;
    if (ms > p.worstMs) p.worstMs = ms;
  }

  entries(): DiagEntry[] {
    return this.ring.length < CAPACITY
      ? this.ring.slice()
      : [...this.ring.slice(this.head), ...this.ring.slice(0, this.head)];
  }

  snapshot(): DiagnosticsSnapshot {
    return {
      renderer: this.renderer,
      entries: this.entries(),
      phases: structuredClone(this.phases),
      counters: { ...this.counters },
    };
  }
}

/** One self-contained text dump for "copy logs". */
export function diagnosticsText(snap: DiagnosticsSnapshot): string {
  const lines = [`renderer: ${snap.renderer}`];
  for (const [phase, t] of Object.entries(snap.phases)) {
    const avg = t.count > 0 ? t.totalMs / t.count : 0;
    lines.push(
      `phase ${phase}: count=${t.count} avg=${avg.toFixed(3)}ms worst=${t.worstMs.toFixed(3)}ms last=${t.lastMs.toFixed(3)}ms`,
    );
  }
  for (const [name, n] of Object.entries(snap.counters)) lines.push(`counter ${name}: ${n}`);
  for (const e of snap.entries) {
    lines.push(`${new Date(e.at).toISOString()} ${e.level} [${e.context}] ${e.message}`);
    if (e.stack) lines.push(e.stack);
  }
  return lines.join("\n");
}
