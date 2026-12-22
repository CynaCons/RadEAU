// DM-001, DM-002: Try demo starts the in-process simulator, captures from it
// over the Simulator link, plots speeds and ranges and opens Signals.
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CatalogService } from "./desktop";

interface TestState {
  calls: string[];
  session: { running: boolean; lastError: string | null };
  replayInfo: unknown;
  demoError: string | null;
  services: unknown[];
  panes: unknown;
  view: string;
}

const h = vi.hoisted(
  (): TestState => ({
    calls: [],
    session: { running: false, lastError: null },
    replayInfo: null,
    demoError: null,
    services: [],
    panes: null,
    view: "trace",
  }),
);

vi.mock("./desktop", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./desktop")>()),
  isDesktop: () => true,
  demoStart: vi.fn(async () => {
    h.calls.push("demoStart");
    if (h.demoError) throw new Error(h.demoError);
    return { simAddr: "127.0.0.1:5560", controlAddr: "127.0.0.1:5561", started: true };
  }),
  fetchCatalogModel: vi.fn(async () => ({ loaded: true, source: "embedded", services: h.services })),
}));
vi.mock("./replayStore", () => ({
  replayStore: {
    getSnapshot: () => ({ info: h.replayInfo }),
    close: vi.fn(async () => {
      h.calls.push("replayClose");
      h.replayInfo = null;
    }),
  },
}));
vi.mock("./sessionStore", () => ({
  sessionStore: {
    getSnapshot: () => h.session,
    stop: vi.fn(async () => {
      h.calls.push("stop");
      h.session = { ...h.session, running: false };
    }),
    setSourceKind: vi.fn((k: string) => h.calls.push(`source:${k}`)),
    setSimAddr: vi.fn((a: string) => h.calls.push(`addr:${a}`)),
    start: vi.fn(async () => {
      h.calls.push("start");
      if (!h.session.lastError) h.session = { ...h.session, running: true };
    }),
  },
}));
vi.mock("../graph/plotState", () => ({
  plotStore: {
    replace: vi.fn((panes: unknown) => {
      h.panes = panes;
    }),
    setLive: vi.fn(),
    setPaused: vi.fn(),
  },
}));
vi.mock("../shell/navigationStore", () => ({
  navigationStore: { navigate: (v: string) => (h.view = v) },
}));

import { DEMO_PLOT, DemoStore, demoPanes } from "./demo";

function service(name: string, serviceId: number, events: [string, number, string[]][]): CatalogService {
  return {
    name,
    serviceId,
    instanceId: 1,
    methods: [],
    events: events.map(([evName, eventId, sigs]) => ({
      name: evName,
      eventId,
      signals: sigs.map((s) => ({ name: s, unit: "m" })),
    })),
  } as unknown as CatalogService;
}

const FUSION: CatalogService[] = [
  service("VehicleDynamics", 0x1104, [["DynamicsState", 0x8001, ["VehicleSpeed", "YawRate"]]]),
  service("RadarTargets", 0x1102, [["TargetList", 0x8001, ["TargetCount", "NearestRange"]]]),
  service("FusedObjects", 0x1105, [["FusedTrackList", 0x8001, ["LeadRange", "LeadSpeed"]]]),
];

beforeEach(() => {
  h.calls = [];
  h.session = { running: false, lastError: null };
  h.replayInfo = null;
  h.demoError = null;
  h.services = FUSION;
  h.panes = null;
  h.view = "trace";
});

describe("demoPanes", () => {
  // CN-041.
  it("dm_002 cn_041 plots speeds and a CAN signal in pane 1, ranges in pane 2", () => {
    const panes = demoPanes(FUSION);
    expect(panes.map((p) => p.id)).toEqual(["pane-1", "pane-2"]);
    expect(panes[0]?.signals.map((s) => s.name)).toEqual(["VehicleSpeed", "LeadSpeed"]);
    expect(panes[1]?.signals.map((s) => s.name)).toEqual(["NearestRange", "LeadRange"]);
    expect(panes[0]?.signals[0]?.id).toBe(`${0x1104}:${0x8001}:VehicleSpeed`);
    expect(DEMO_PLOT.flat()).toHaveLength(5);
    expect(DEMO_PLOT[0]?.[2]).toEqual(["vehicle-chassis", "VehicleMotion", "AccelX"]);
  });

  it("dm_002 leaves out names the catalog lacks and keeps one pane", () => {
    expect(demoPanes([])).toEqual([{ id: "pane-1", signals: [] }]);
    const panes = demoPanes([FUSION[0] as CatalogService]);
    expect(panes).toHaveLength(1);
    expect(panes[0]?.signals.map((s) => s.name)).toEqual(["VehicleSpeed"]);
  });
});

describe("DemoStore.start", () => {
  it("dm_001 starts the simulator, captures from it over the Simulator link and opens Signals", async () => {
    const store = new DemoStore();
    await store.start();
    expect(h.calls).toEqual(["demoStart", "source:sim", "addr:127.0.0.1:5560", "start"]);
    expect(store.getSnapshot().phase).toBe("running");
    expect(store.getSnapshot().info?.controlAddr).toBe("127.0.0.1:5561");
    expect(h.view).toBe("signals");
    expect((h.panes as { signals: unknown[] }[]).flatMap((p) => p.signals)).toHaveLength(4);
  });

  it("dm_001 closes an opened file and stops a running capture first", async () => {
    h.replayInfo = { path: "x.pcap" };
    h.session = { running: true, lastError: null };
    await new DemoStore().start();
    expect(h.calls.slice(0, 3)).toEqual(["replayClose", "stop", "demoStart"]);
  });

  it("dm_001 shows why the demo did not start", async () => {
    h.demoError = "could not start the demo simulator: denied";
    const store = new DemoStore();
    await store.start();
    expect(store.getSnapshot()).toMatchObject({ phase: "error", error: h.demoError });
    expect(h.view).toBe("trace");

    h.demoError = null;
    h.session = { running: false, lastError: "connection refused" };
    await store.start();
    expect(store.getSnapshot()).toMatchObject({ phase: "error", error: "connection refused" });
  });
});
