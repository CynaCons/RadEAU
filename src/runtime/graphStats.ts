/**
 * Chart renderer counters for the automation `ui_stats` report (AU-011) and
 * the WebGL2 context-loss story (GR-006): which engine each mounted chart
 * runs, how many contexts were lost, recovered, or given up for Canvas2D.
 * Also the debug-build hook that forces a context loss on every mounted
 * WebGL2 chart, so recovery can be shown in the running app.
 */

export interface GraphStats {
  /** Mounted charts drawing with WebGL2 / Canvas2D (time panes and spectrum). */
  webgl2: number;
  canvas2d: number;
  /** WebGL2 contexts lost (event or watchdog) since start. */
  contextLosses: number;
  /** Lost contexts drawn again with WebGL2 (restore or forced re-init). */
  contextRecoveries: number;
  /** WebGL2 engines that gave up and handed the chart to Canvas2D. */
  fallbacks: number;
}

export interface TrackedEngine {
  readonly kind: string;
  /** Forces a context loss (WEBGL_lose_context); false when not possible. */
  forceContextLoss?(): boolean;
}

const engines = new Set<TrackedEngine>();
const counters = { contextLosses: 0, contextRecoveries: 0, fallbacks: 0 };

export function registerEngine(engine: TrackedEngine): void {
  engines.add(engine);
}

export function unregisterEngine(engine: TrackedEngine): void {
  engines.delete(engine);
}

export function noteContextLoss(): void {
  counters.contextLosses += 1;
}

export function noteContextRecovery(): void {
  counters.contextRecoveries += 1;
}

export function noteFallback(): void {
  counters.fallbacks += 1;
}

export function graphStats(): GraphStats {
  let webgl2 = 0;
  let canvas2d = 0;
  for (const e of engines) {
    if (e.kind === "webgl2") webgl2 += 1;
    else canvas2d += 1;
  }
  return { webgl2, canvas2d, ...counters };
}

/** Debug hook: loses every mounted WebGL2 context; returns how many. */
export function loseAllContexts(): number {
  let n = 0;
  for (const e of engines) if (e.forceContextLoss?.() === true) n += 1;
  return n;
}
