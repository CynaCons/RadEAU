/**
 * Cyclic mode of the Protocols analysis pages (SRS_visual_ui §5.6, VU-042,
 * VU-043): an Auto refresh switch and a period, kept between starts, and the
 * loop that re-runs the ring analysis while a session runs and the view is
 * shown.
 *
 * The loop never overlaps runs: the next run is scheduled when the previous
 * one has finished, one period after it started. A run that takes longer than
 * half the period doubles the period (up to 30 s) so the analysis cannot eat
 * the UI thread's budget; the stretch is reported for the caption. When the
 * session stops while the loop is on, one last run picks up the final frames,
 * then nothing runs until the session starts again (§4.3).
 */

import { PersistedValue } from "./persistedValue";

export const AUTO_REFRESH_KEY = "radeau.protocols.autoRefresh";
export const REFRESH_PERIOD_KEY = "radeau.protocols.refreshPeriodMs";

export const REFRESH_PERIODS_MS = [1000, 2000, 5000, 10000] as const;
export type RefreshPeriodMs = (typeof REFRESH_PERIODS_MS)[number];
export const DEFAULT_REFRESH_PERIOD_MS: RefreshPeriodMs = 2000;
export const MAX_STRETCHED_PERIOD_MS = 30_000;

export function parseAutoRefresh(raw: string | null): boolean {
  return raw === "true";
}

export function parseRefreshPeriod(raw: string | null): RefreshPeriodMs {
  const n = raw === null ? NaN : Number(raw);
  return (REFRESH_PERIODS_MS as readonly number[]).includes(n)
    ? (n as RefreshPeriodMs)
    : DEFAULT_REFRESH_PERIOD_MS;
}

export const autoRefreshStore = new PersistedValue<boolean>(AUTO_REFRESH_KEY, parseAutoRefresh);
export const refreshPeriodStore = new PersistedValue<RefreshPeriodMs>(
  REFRESH_PERIOD_KEY,
  parseRefreshPeriod,
);

/** The period after a run of `runMs`: the chosen one, doubled while the run takes over half of it (≤ 30 s). */
export function nextPeriodMs(basePeriodMs: number, runMs: number): number {
  let period = basePeriodMs;
  while (runMs * 2 > period && period < MAX_STRETCHED_PERIOD_MS) {
    period = Math.min(period * 2, MAX_STRETCHED_PERIOD_MS);
  }
  return period;
}

export interface RefreshConditions {
  /** The Auto refresh switch. */
  readonly enabled: boolean;
  /** A session (live or replay) runs. */
  readonly running: boolean;
  /** The Protocols view is shown on an analysis page. */
  readonly visible: boolean;
  /** The chosen period. */
  readonly periodMs: number;
}

export interface RefreshLoopState {
  /** Wall time (ms) the last run finished, or null before the first. */
  readonly lastRefreshAt: number | null;
  /** The period in effect: the chosen one, or a stretched one (VU-043). */
  readonly effectivePeriodMs: number;
  /** Duration of the last run. */
  readonly lastRunMs: number | null;
}

export interface RefreshTimers {
  now(): number;
  setTimeout(cb: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

const browserTimers: RefreshTimers = {
  now: () => Date.now(),
  setTimeout: (cb, ms) => window.setTimeout(cb, ms),
  clearTimeout: (h) => window.clearTimeout(h as number),
};

export class ProtocolsRefreshLoop {
  private conditions: RefreshConditions = {
    enabled: false,
    running: false,
    visible: false,
    periodMs: DEFAULT_REFRESH_PERIOD_MS,
  };
  private timer: unknown = null;
  private inFlight = false;
  /** A final run is owed because the session stopped while the loop was live. */
  private finalOwed = false;
  private state: RefreshLoopState = {
    lastRefreshAt: null,
    effectivePeriodMs: DEFAULT_REFRESH_PERIOD_MS,
    lastRunMs: null,
  };
  private listeners = new Set<() => void>();
  private disposed = false;

  constructor(
    private readonly run: () => Promise<void>,
    private readonly timers: RefreshTimers = browserTimers,
  ) {}

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): RefreshLoopState => this.state;

  /** Feed the current conditions; the loop starts, stops or reschedules. */
  update(next: RefreshConditions): void {
    if (this.disposed) return;
    const prev = this.conditions;
    this.conditions = next;
    if (next.periodMs !== prev.periodMs) {
      this.setState({ ...this.state, effectivePeriodMs: next.periodMs });
    }
    const wasLive = this.live(prev);
    const isLive = this.live(next);
    if (wasLive && !isLive && prev.running && !next.running && next.enabled && next.visible) {
      // Session stopped under a live loop: one last run, then idle.
      this.finalOwed = true;
    }
    if (!isLive) this.clearTimer();
    if (isLive && (!wasLive || next.periodMs !== prev.periodMs)) {
      // Started (or period changed): run now, the cycle continues from there.
      this.clearTimer();
      this.kick(0);
    } else if (this.finalOwed) {
      this.kick(0);
    }
  }

  dispose(): void {
    this.disposed = true;
    this.clearTimer();
    this.listeners.clear();
  }

  private live(c: RefreshConditions): boolean {
    return c.enabled && c.running && c.visible;
  }

  private kick(delayMs: number): void {
    if (this.inFlight || this.timer !== null) return;
    this.timer = this.timers.setTimeout(() => {
      this.timer = null;
      void this.tick();
    }, delayMs);
  }

  private async tick(): Promise<void> {
    if (this.disposed || this.inFlight) return;
    const final = this.finalOwed && !this.live(this.conditions);
    if (!final && !this.live(this.conditions)) return;
    this.finalOwed = false;
    this.inFlight = true;
    const started = this.timers.now();
    try {
      await this.run();
    } catch {
      // The analysis store shows the error; the loop keeps its cadence.
    } finally {
      this.inFlight = false;
    }
    if (this.disposed) return;
    const finished = this.timers.now();
    const runMs = finished - started;
    const effective = nextPeriodMs(this.conditions.periodMs, runMs);
    this.setState({ lastRefreshAt: finished, effectivePeriodMs: effective, lastRunMs: runMs });
    if (this.finalOwed) {
      // The session stopped while this run was in flight: its frames may be incomplete.
      this.kick(0);
    } else if (this.live(this.conditions)) {
      this.kick(Math.max(0, effective - runMs));
    }
  }

  private clearTimer(): void {
    if (this.timer !== null) {
      this.timers.clearTimeout(this.timer);
      this.timer = null;
    }
  }

  private setState(next: RefreshLoopState): void {
    this.state = next;
    for (const cb of this.listeners) cb();
  }
}

function pad(n: number): string {
  return String(n).padStart(2, "0");
}

function seconds(ms: number): string {
  return ms % 1000 === 0 ? `${ms / 1000} s` : `${(ms / 1000).toFixed(1)} s`;
}

/** Caption beside the switch: when the tables were refreshed and how often (VU-042, VU-043). */
export function refreshCaption(enabled: boolean, chosenMs: number, state: RefreshLoopState): string | null {
  if (!enabled) return null;
  const parts: string[] = [];
  if (state.lastRefreshAt !== null) {
    const d = new Date(state.lastRefreshAt);
    parts.push(`refreshed ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`);
  }
  if (state.effectivePeriodMs > chosenMs && state.lastRunMs !== null) {
    parts.push(
      `every ${seconds(state.effectivePeriodMs)} (slowed from ${seconds(chosenMs)}: a refresh took ${Math.round(state.lastRunMs)} ms)`,
    );
  } else {
    parts.push(`every ${seconds(chosenMs)}`);
  }
  return parts.join(" · ");
}
