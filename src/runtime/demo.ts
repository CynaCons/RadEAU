/**
 * DM-001..DM-003: the one-click demo. One press starts the simulator inside
 * the app (no terminal), makes its sensor-fusion ARXML the active catalog,
 * captures from it over the Simulator link and opens Signals with decoded
 * SOME/IP signals plotted live.
 */
import type { PaneState } from "../graph/plotState";
import { plotStore } from "../graph/plotState";
import { navigationStore } from "../shell/navigationStore";
import {
  demoStart,
  fetchCatalogModel,
  isDesktop,
  type CatalogService,
  type DemoInfo,
} from "./desktop";
import { canServices } from "./canServices";
import { replayStore } from "./replayStore";
import { sessionStore } from "./sessionStore";
import { signalId, type PlotSignal } from "./signalSeries";

/**
 * DM-002: what the demo plots, as service / event / signal names of the
 * sensor-fusion catalog and, for CN-041, database / message / signal of the
 * demo's CAN databases. Pane 1: speeds (m/s) and the acceleration from CAN
 * (m/s²), pane 2: ranges (m).
 */
export const DEMO_PLOT: readonly (readonly (readonly [string, string, string])[])[] = [
  [
    ["VehicleDynamics", "DynamicsState", "VehicleSpeed"],
    ["FusedObjects", "FusedTrackList", "LeadSpeed"],
    ["vehicle-chassis", "VehicleMotion", "AccelX"],
  ],
  [
    ["RadarTargets", "TargetList", "NearestRange"],
    ["FusedObjects", "FusedTrackList", "LeadRange"],
  ],
];

/** DM-002: the demo panes from a catalog; names it lacks are left out. */
export function demoPanes(services: readonly CatalogService[]): PaneState[] {
  return DEMO_PLOT.map((names, i) => ({
    id: `pane-${i + 1}`,
    signals: names.flatMap(([svcName, evName, sigName]): PlotSignal[] => {
      const svc = services.find((s) => s.name === svcName);
      const ev = svc?.events.find((e) => e.name === evName);
      const sig = ev?.signals.find((s) => s.name === sigName);
      if (!svc || !ev || !sig) return [];
      return [
        {
          id: signalId(svc.serviceId, ev.eventId, sig.name),
          service: svc.serviceId,
          event: ev.eventId,
          signal: sig.name,
          name: sig.name,
          unit: sig.unit,
          eventName: ev.name,
          serviceName: svc.name,
        },
      ];
    }),
  })).filter((p, i) => i === 0 || p.signals.length > 0);
}

export type DemoPhase = "idle" | "starting" | "running" | "error";

export interface DemoSnapshot {
  readonly phase: DemoPhase;
  readonly error: string | null;
  readonly info: DemoInfo | null;
  /** Whether this window can run the demo (the desktop app). */
  readonly available: boolean;
}

function errMessage(err: unknown): string {
  return err instanceof Error ? err.message : typeof err === "string" ? err : String(err);
}

export class DemoStore {
  private snap: DemoSnapshot = { phase: "idle", error: null, info: null, available: isDesktop() };
  private listeners = new Set<() => void>();

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  };

  getSnapshot = (): DemoSnapshot => this.snap;

  private set(patch: Partial<DemoSnapshot>): void {
    this.snap = { ...this.snap, ...patch };
    for (const cb of this.listeners) cb();
  }

  /** DM-001: one press, from any state: an opened file or a running capture ends first. */
  async start(): Promise<void> {
    if (this.snap.phase === "starting") return;
    this.set({ phase: "starting", error: null });
    try {
      if (replayStore.getSnapshot().info) await replayStore.close();
      if (sessionStore.getSnapshot().running) await sessionStore.stop();
      const info = await demoStart();
      sessionStore.setSourceKind("sim");
      sessionStore.setSimAddr(info.simAddr);
      await sessionStore.start();
      const session = sessionStore.getSnapshot();
      if (!session.running) throw new Error(session.lastError ?? "the capture did not start");
      const model = await fetchCatalogModel();
      const services = [...model.services, ...canServices(model.databases ?? [])];
      plotStore.replace(demoPanes(services), new Set());
      plotStore.setLive(true);
      plotStore.setPaused(false);
      navigationStore.navigate("signals");
      this.set({ phase: "running", info });
    } catch (err) {
      this.set({ phase: "error", error: errMessage(err) });
    }
  }
}

export const demoStore = new DemoStore();
