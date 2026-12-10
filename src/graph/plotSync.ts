/**
 * AU-026..AU-028: the plotted signals shared with the core, so agents can
 * read and set them over automation. The plot store stays the owner of what
 * is drawn: every change is reported to the core, and an agent's layout
 * arrives as `plot:apply` with a revision that the next report echoes, so
 * the agent's call learns the window shows it.
 */
import type { PlotApply, PlotSyncPane } from "../runtime/desktop";
import type { PlotSignal } from "../runtime/signalSeries";
import type { PaneState, PlotSnapshot, PlotStore } from "./plotState";

export interface PlotSyncDeps {
  fetchState: () => Promise<PlotApply | null>;
  report: (panes: PlotSyncPane[], applied: number) => void;
  onApply: (cb: (apply: PlotApply) => void) => () => void;
  /** Extra state reads after start, in ms (none by default). */
  refetchMs?: readonly number[];
}

/** The store's panes in the core's shape. */
export function toSyncPanes(snap: PlotSnapshot): PlotSyncPane[] {
  return snap.panes.map((p) => ({
    id: p.id,
    signals: p.signals.map((s) => ({
      id: s.id,
      service: s.service,
      event: s.event,
      signal: s.signal,
      name: s.name,
      unit: s.unit,
      eventName: s.eventName,
      serviceName: s.serviceName,
      color: snap.colors.get(s.id) ?? null,
      visible: !snap.hidden.has(s.id),
    })),
  }));
}

/** Applies an agent's layout to the store. */
export function applyLayout(store: PlotStore, apply: PlotApply): void {
  const hidden = new Set<string>();
  const colors = new Map<string, string>();
  const panes: PaneState[] = apply.panes.map((p) => ({
    id: p.id,
    signals: p.signals.map((s): PlotSignal => {
      if (!s.visible) hidden.add(s.id);
      if (s.color) colors.set(s.id, s.color);
      return {
        id: s.id,
        service: s.service,
        event: s.event,
        signal: s.signal,
        name: s.name,
        unit: s.unit,
        eventName: s.eventName,
        serviceName: s.serviceName,
      };
    }),
  }));
  store.replace(panes, hidden, colors);
}

/** Starts the two-way sync; returns a stop function. */
export function startPlotSync(store: PlotStore, deps: PlotSyncDeps): () => void {
  let applied = 0;
  let queued = false;
  let stopped = false;
  const report = () => {
    queued = false;
    if (!stopped) deps.report(toSyncPanes(store.getSnapshot()), applied);
  };
  // Coalesces a burst of store changes (a drop, a split) into one report.
  const schedule = () => {
    if (queued) return;
    queued = true;
    queueMicrotask(report);
  };
  const take = (apply: PlotApply) => {
    if (apply.revision <= applied) return;
    applyLayout(store, apply);
    applied = apply.revision;
    schedule();
  };
  const unsubscribe = store.subscribe(schedule);
  const unlisten = deps.onApply(take);
  // An agent may have set the plot before this window started.
  void deps.fetchState().then((state) => {
    if (stopped) return;
    if (state && state.revision > applied) take(state);
    else schedule();
  });
  // VU-040: the core restores the saved plot after the network description,
  // which can land while this window was still subscribing; ask again a few
  // times until something was applied.
  const timers = (deps.refetchMs ?? []).map((ms) =>
    setTimeout(() => {
      if (stopped || applied > 0) return;
      void deps.fetchState().then((state) => {
        if (!stopped && state && state.revision > applied) take(state);
      });
    }, ms),
  );
  return () => {
    stopped = true;
    for (const t of timers) clearTimeout(t);
    unsubscribe();
    unlisten();
  };
}
