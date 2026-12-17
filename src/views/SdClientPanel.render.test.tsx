// @vitest-environment happy-dom
// SC-001..SC-008, SC-009: Protocols › SOME/IP-SD › Subscriptions edits the saved
// subscription list (saved shortly after a change, only when every field
// reads), starts and stops the client, and shows each row's state.
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { SdClientConfig, SdClientStatus } from "../runtime/desktop";
import {
  catalogEventgroupOptions,
  catalogOptionLabel,
  configFromForm,
  eventsDetail,
  eventsText,
  formFromConfig,
  formProblems,
  NEW_ROW,
  nextFreeEventPort,
  optionInRows,
  presetSummary,
  rowFromCatalog,
  sameConfig,
  SD_CLIENT_POLL_MS,
  sdClientCaption,
  sdClientStore,
  sdClientTone,
  ttlLeftText,
} from "../runtime/sdClientStore";
import { catalogStore } from "../runtime/catalogStore";
import type { CatalogService } from "../runtime/desktop";
import { SdClientPanel } from "./SdClientPanel";

interface FakeCore {
  config: unknown;
  status: unknown;
  options: { startWithSession: boolean; defaultPreset: string | null };
  sets: Record<string, unknown>;
  calls: { method: string; params: Record<string, unknown> }[];
}

const core = vi.hoisted(
  (): FakeCore => ({ config: null, status: null, options: { startWithSession: false, defaultPreset: null }, sets: {}, calls: [] }),
);

vi.mock("../runtime/desktop", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../runtime/desktop")>();
  return {
    ...actual,
    isDesktop: () => true,
    sdClientCall: async (method: string, params: Record<string, unknown> = {}) => {
      core.calls.push({ method, params });
      switch (method) {
        case "sd_client_get":
          return { config: core.config, options: core.options, status: core.status };
        case "sd_client_presets":
          return {
            presets: Object.entries(core.sets).map(([name, c]) => ({
              name,
              path: `/cfg/sd-subscription-presets/${name}.json`,
              subscriptions: (c as SdClientConfig).subscriptions.length,
              modifiedMs: null,
              error: null,
            })),
            default: core.options.defaultPreset,
          };
        case "sd_client_preset_save": {
          const name = params["name"] as string;
          core.sets[name] = core.config;
          return { name, path: "", subscriptions: (core.config as SdClientConfig).subscriptions.length, modifiedMs: null, error: null };
        }
        case "sd_client_preset_load":
          core.config = { ...(core.sets[params["name"] as string] as SdClientConfig), localIp: (core.config as SdClientConfig).localIp };
          return { config: core.config, options: core.options, status: core.status };
        case "sd_client_options":
          core.options = { ...core.options, ...(params as Partial<FakeCore["options"]>) };
          return core.options;
        case "sd_client_status":
          return core.status;
        case "sd_client_set":
          core.config = params["config"];
          return { config: core.config, status: core.status };
        case "sd_client_start":
          core.status = { ...STOPPED, running: true, startedAtMs: 1, localIp: "192.168.0.100", sdPort: 30490, group: "224.244.224.245" };
          return core.status;
        case "sd_client_stop":
          core.status = { ...(core.status as SdClientStatus), running: false, stoppedAtMs: 2 };
          return core.status;
        default:
          throw new Error(`unexpected ${method}`);
      }
    },
  };
});

const CONFIG: SdClientConfig = {
  localIp: "192.168.0.100",
  sdPort: 30490,
  group: "224.244.224.245",
  subscriptions: [
    { name: "radar", serviceId: "0x1102", instanceId: "0xFFFF", eventgroupId: "0x0001", majorVersion: 255, ttl: 3, eventPort: 40001, enabled: true },
    { name: "", serviceId: "0x1103", instanceId: "0x0001", eventgroupId: "0x0002", majorVersion: 1, ttl: 5, eventPort: 40002, enabled: false },
  ],
};

const STOPPED: SdClientStatus = {
  running: false,
  localIp: null,
  sdPort: null,
  group: null,
  startedAtMs: null,
  stoppedAtMs: null,
  error: null,
  counters: { findsSent: 0, subscribesSent: 0, stopSubscribesSent: 0, sdReceived: 0, offersReceived: 0, malformed: 0, otherEvents: 0, sendErrors: 0 },
  rows: [],
  log: [],
  droppedLog: 0,
};

const row = (over: Partial<SdClientStatus["rows"][number]>) => ({
  index: 0,
  name: "radar",
  serviceId: "0x1102",
  instanceId: "0x0001",
  eventgroupId: "0x0001",
  majorVersion: 1,
  ttl: 3,
  eventPort: 40001,
  enabled: true,
  state: "acked" as const,
  reason: "Ack from 192.168.0.12, TTL 3 s",
  server: "192.168.0.12:30490",
  acks: 4,
  nacks: 0,
  ttlLeftS: 2.46,
  ackedAgoS: 0.5,
  events: 1234,
  eventsShared: false,
  eventBytes: 50_000,
  lastEventAgoS: 0.02,
  ...over,
});

const RUNNING: SdClientStatus = {
  ...STOPPED,
  running: true,
  localIp: "192.168.0.100",
  sdPort: 30490,
  group: "224.244.224.245",
  startedAtMs: 1,
  counters: { ...STOPPED.counters, findsSent: 2, subscribesSent: 5, sdReceived: 9, offersReceived: 9 },
  rows: [row({}), row({ index: 1, state: "off", reason: "disabled", server: null, acks: 0, ttlLeftS: null, events: 0, lastEventAgoS: null })],
};

async function render() {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => {
    root.render(createElement(SdClientPanel, { active: true }));
  });
  const q = (id: string) => container.querySelector<HTMLElement>(`[data-testid="${id}"]`);
  const input = (id: string) => q(id) as HTMLInputElement;
  return { root, q, input, container };
}

/** React's controlled input: set the native value, then fire input. */
async function type(el: HTMLInputElement, value: string) {
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
    setter?.call(el, value);
    el.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

describe("SdClientPanel (SC-001..SC-008)", () => {
  afterEach(() => {
    vi.useRealTimers();
    core.calls = [];
    sdClientStore.applyForTest({ config: null, status: null, error: null, busy: null, savedAtMs: null });
  });

  it("shows the saved list and saves an edit once every field reads (SC-001, SC-002)", async () => {
    vi.useFakeTimers();
    core.config = CONFIG;
    core.status = STOPPED;
    const { root, q, input } = await render();
    expect(input("sd-client-localIp").value).toBe("192.168.0.100");
    expect(input("sd-client-serviceId-0").value).toBe("0x1102");
    expect(input("sd-client-instanceId-0").value).toBe("any");
    expect(input("sd-client-majorVersion-0").value).toBe("any");
    expect(input("sd-client-instanceId-1").value).toBe("0x0001");
    expect(q("sd-client-saved")?.textContent).toBe("Saved with your settings.");
    expect(q("sd-client-caption")?.textContent).toContain("Stopped.");
    // A field that does not read is not saved.
    await type(input("sd-client-eventPort-0"), "70000");
    await act(async () => vi.advanceTimersByTimeAsync(1000));
    expect(core.calls.filter((c) => c.method === "sd_client_set")).toHaveLength(0);
    expect(q("sd-client-saved")?.textContent).toContain("Not saved");
    expect((q("sd-client-start") as HTMLButtonElement).disabled).toBe(true);
    // Fixed: saved after the delay, with hex ids.
    await type(input("sd-client-eventPort-0"), "40005");
    await act(async () => vi.advanceTimersByTimeAsync(1000));
    const sets = core.calls.filter((c) => c.method === "sd_client_set");
    expect(sets).toHaveLength(1);
    const sent = sets[0]!.params["config"] as SdClientConfig;
    expect(sent.subscriptions[0]).toEqual({ ...CONFIG.subscriptions[0], eventPort: 40005 });
    expect(q("sd-client-saved")?.textContent).toBe("Saved with your settings.");
    // Add a row: it starts empty and blocks saving until filled.
    await act(async () => q("sd-client-add")?.click());
    expect(input("sd-client-ttl-2").value).toBe("3");
    await type(input("sd-client-serviceId-2"), "0x2201");
    await type(input("sd-client-eventgroupId-2"), "7");
    await type(input("sd-client-eventPort-2"), "40003");
    await act(async () => vi.advanceTimersByTimeAsync(1000));
    const last = core.calls.filter((c) => c.method === "sd_client_set").at(-1)!.params["config"] as SdClientConfig;
    expect(last.subscriptions[2]).toMatchObject({ serviceId: "0x2201", eventgroupId: "0x0007", instanceId: "0xFFFF", majorVersion: 255 });
    await act(async () => q("sd-client-remove-2")?.click());
    await act(async () => vi.advanceTimersByTimeAsync(1000));
    expect((core.config as SdClientConfig).subscriptions).toHaveLength(2);
    await act(async () => root.unmount());
  });

  it("starts, shows each row's state and locks editing while running (SC-003..SC-007)", async () => {
    core.config = CONFIG;
    core.status = STOPPED;
    const { root, q, input } = await render();
    await act(async () => q("sd-client-start")?.click());
    expect(core.calls.some((c) => c.method === "sd_client_start")).toBe(true);
    await act(async () => sdClientStore.applyForTest({ status: RUNNING }));
    expect(q("sd-client-row-0")?.dataset["state"]).toBe("acked");
    expect(q("sd-client-state-0")?.textContent).toBe("acked");
    expect(q("sd-client-row-0")?.textContent).toContain("Ack from 192.168.0.12, TTL 3 s");
    expect(q("sd-client-ttl-left-0")?.textContent).toBe("2.5 s left");
    expect(q("sd-client-events-0")?.textContent).toBe("1,234");
    expect(q("sd-client-events-detail-0")?.textContent).toBe("<1 s ago");
    expect(q("sd-client-row-1")?.dataset["state"]).toBe("off");
    expect(input("sd-client-serviceId-0").disabled).toBe(true);
    expect(input("sd-client-localIp").disabled).toBe(true);
    expect(q("sd-client-saved")?.textContent).toBe("Saved. Stop the client to edit.");
    expect(q("sd-client-caption")?.textContent).toBe(
      "Running on 192.168.0.100, SD port 30490, group 224.244.224.245. 2 finds, 5 subscribes, 0 stop-subscribes sent, 9 offers in 9 SD messages received.",
    );
    await act(async () => q("sd-client-stop")?.click());
    expect(core.calls.some((c) => c.method === "sd_client_stop")).toBe(true);
    expect(input("sd-client-serviceId-0").disabled).toBe(false);
    await act(async () => root.unmount());
  });

  it("shows a client that an agent started (SC-008)", async () => {
    vi.useFakeTimers();
    core.config = CONFIG;
    core.status = STOPPED;
    const { root, q, input } = await render();
    expect(q("sd-client-start")).not.toBeNull();
    // sd_client_set + sd_client_start on the automation port.
    core.config = { ...CONFIG, subscriptions: [{ ...CONFIG.subscriptions[0]!, name: "by agent" }, CONFIG.subscriptions[1]!] };
    core.status = RUNNING;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(SD_CLIENT_POLL_MS);
    });
    expect(q("sd-client-stop")).not.toBeNull();
    expect(q("sd-client-start")).toBeNull();
    expect(q("sd-client-state-0")?.textContent).toBe("acked");
    expect(input("sd-client-name-0").value).toBe("by agent");
    await act(async () => root.unmount());
  });

  it("start needs a local address and an enabled row", async () => {
    core.config = { ...CONFIG, localIp: "" };
    core.status = STOPPED;
    const { root, q } = await render();
    expect((q("sd-client-start") as HTMLButtonElement).disabled).toBe(true);
    await act(async () => root.unmount());
    core.config = { ...CONFIG, subscriptions: [] };
    const again = await render();
    expect(again.q("sd-client-none")?.textContent).toContain("No subscription yet");
    expect((again.q("sd-client-start") as HTMLButtonElement).disabled).toBe(true);
    await act(async () => again.root.unmount());
  });
});

const SERVICES: CatalogService[] = [
  {
    serviceId: 0x1103,
    name: "LidarService",
    instanceId: 1,
    majorVersion: 1,
    methods: [],
    events: [{ eventId: 0x8001, name: "PointCloud", signals: [] }],
    eventgroups: [{ eventgroupId: 1, name: "AllEvents", eventIds: [0x8001, 0x8009] }],
  },
  {
    serviceId: 0x1102,
    name: "RadarService",
    instanceId: 1,
    majorVersion: 2,
    methods: [],
    events: [],
    eventgroups: [
      { eventgroupId: 2, name: "Diag", eventIds: [] },
      { eventgroupId: 1, name: "Objects", eventIds: [] },
    ],
  },
  { serviceId: 0x1200, name: "Old", instanceId: 1, methods: [], events: [] },
];

describe("SdClientPanel sets and start with capture (SC-011..SC-014)", () => {
  afterEach(() => {
    core.calls = [];
    core.sets = {};
    core.options = { startWithSession: false, defaultPreset: null };
    sdClientStore.applyForTest({ config: null, status: null, error: null, busy: null, savedAtMs: null, options: null, presets: [], info: null });
  });

  it("loads a set into the list, marks the default and switches start with capture", async () => {
    core.config = CONFIG;
    core.status = STOPPED;
    core.sets = { bench: { ...CONFIG, localIp: "", subscriptions: [CONFIG.subscriptions[1]!] } };
    core.options = { startWithSession: false, defaultPreset: "bench" };
    const { root, q, input } = await render();
    // The default set is the one shown.
    expect(input("sd-set-select").value).toBe("bench");
    expect(q("sd-sets")?.textContent).toContain("1 subscription");
    expect(q("sd-set-default")?.getAttribute("aria-pressed")).toBe("true");
    await act(async () => q("sd-set-load")?.click());
    expect(core.calls.some((c) => c.method === "sd_client_preset_load" && c.params["name"] === "bench")).toBe(true);
    // The list is the set's, the address this PC's.
    expect(input("sd-client-serviceId-0").value).toBe("0x1103");
    expect(q("sd-client-row-1")).toBeNull();
    expect(input("sd-client-localIp").value).toBe("192.168.0.100");
    expect(q("sd-client-info")?.textContent).toContain('Loaded "bench": 1 subscriptions');
    // The star takes the default off.
    await act(async () => q("sd-set-default")?.click());
    expect(core.options.defaultPreset).toBeNull();
    expect(q("sd-set-default")?.getAttribute("aria-pressed")).toBe("false");
    // Start with capture is an option of the core.
    const sw = q("sd-client-with-capture")?.querySelector("input") as HTMLInputElement;
    expect(sw.checked).toBe(false);
    await act(async () => sw.click());
    expect(core.options.startWithSession).toBe(true);
    expect(sw.checked).toBe(true);
    await act(async () => root.unmount());
  });

  it("shows why a capture did not start the client, and who started it", async () => {
    core.config = CONFIG;
    core.status = { ...STOPPED, sessionNote: "Not started with the capture: set the local address" };
    const { root, q } = await render();
    expect(q("sd-client-session-note")?.textContent).toContain("set the local address");
    expect(sdClientCaption({ ...RUNNING, startedBySession: true })).toMatch(/^Started with the capture\. Running on/);
    await act(async () => root.unmount());
  });
});

describe("SdClientPanel picker (SC-010)", () => {
  afterEach(() => {
    core.calls = [];
    catalogStore.applyModelForTest({ loaded: false, source: "", services: [] });
    sdClientStore.applyForTest({ config: null, status: null, error: null, busy: null, savedAtMs: null });
  });

  it("is closed without a description, and adds a filled row from one", async () => {
    vi.useFakeTimers();
    core.config = CONFIG;
    core.status = STOPPED;
    const { root, input } = await render();
    expect(input("sd-client-pick").disabled).toBe(true);
    expect(input("sd-client-pick").placeholder).toBe("Load an ARXML to pick eventgroups by name");
    await act(async () => catalogStore.applyModelForTest({ loaded: true, source: "net.arxml", services: SERVICES }));
    const pick = input("sd-client-pick");
    expect(pick.disabled).toBe(false);
    await act(async () => {
      pick.focus();
      pick.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
    });
    await type(pick, "Lidar");
    const option = document.querySelector<HTMLElement>('[data-testid="sd-client-pick-option-4355:1:1"]');
    expect(option?.textContent).toContain("PointCloud, 0x8009");
    await act(async () => option?.click());
    expect(input("sd-client-name-2").value).toBe("LidarService.AllEvents");
    expect(input("sd-client-serviceId-2").value).toBe("0x1103");
    expect(input("sd-client-instanceId-2").value).toBe("any");
    expect(input("sd-client-eventgroupId-2").value).toBe("0x0001");
    expect(input("sd-client-majorVersion-2").value).toBe("1");
    expect(input("sd-client-eventPort-2").value).toBe("40003");
    await act(async () => vi.advanceTimersByTimeAsync(1000));
    const last = core.calls.filter((c) => c.method === "sd_client_set").at(-1)!.params["config"] as SdClientConfig;
    expect(last.subscriptions[2]).toMatchObject({ serviceId: "0x1103", eventgroupId: "0x0001", majorVersion: 1, eventPort: 40003 });
    vi.useRealTimers();
    await act(async () => root.unmount());
  });
});

describe("sdClientStore helpers", () => {
  it("lists the description's eventgroups and fills a row from one (SC-010)", () => {
    const opts = catalogEventgroupOptions(SERVICES);
    expect(opts.map(catalogOptionLabel)).toEqual([
      "RadarService 0x1102 › Objects 0x0001",
      "RadarService 0x1102 › Diag 0x0002",
      "LidarService 0x1103 › AllEvents 0x0001",
    ]);
    expect(opts[2]!.events).toEqual(["PointCloud", "0x8009"]);
    const rows = formFromConfig(CONFIG).rows;
    expect(nextFreeEventPort(rows)).toBe("40003");
    expect(rowFromCatalog(opts[0]!, rows)).toEqual({
      ...NEW_ROW,
      name: "RadarService.Objects",
      serviceId: "0x1102",
      eventgroupId: "0x0001",
      majorVersion: "2",
      eventPort: "40003",
    });
    expect(rowFromCatalog({ ...opts[0]!, majorVersion: null }, []).majorVersion).toBe("any");
    // Already subscribed (any instance or the same one): picking again would be a duplicate.
    expect(optionInRows(opts[0]!, [rowFromCatalog(opts[0]!, [])])).toBe(true);
    expect(optionInRows(opts[0]!, [{ ...rowFromCatalog(opts[0]!, []), instanceId: "0x0002" }])).toBe(false);
    expect(optionInRows(opts[1]!, rows)).toBe(false);
    const set = { name: "a", path: "", subscriptions: 1, modifiedMs: Date.UTC(2026, 11, 17, 23, 40), error: null };
    expect(presetSummary(set, "en-GB")).toMatch(/^1 subscription · 1[78] Dec 2026/);
    expect(presetSummary({ ...set, error: "not JSON" })).toBe("does not load");
  });

  it("round-trips a config through the form and names what does not read", () => {
    const form = formFromConfig(CONFIG);
    expect(sameConfig(configFromForm(form), CONFIG)).toBe(true);
    // Numbers from an agent read the same as hex strings.
    expect(sameConfig({ ...CONFIG, subscriptions: [{ ...CONFIG.subscriptions[0]!, serviceId: 0x1102 }, CONFIG.subscriptions[1]!] }, CONFIG)).toBe(true);
    const bad = { ...form, localIp: "1.2.3", rows: [{ ...NEW_ROW, serviceId: "0x10000", majorVersion: "255", ttl: "0" }] };
    expect(Object.keys(formProblems(bad)).sort()).toEqual(
      ["localIp", "rows.0.eventPort", "rows.0.eventgroupId", "rows.0.majorVersion", "rows.0.serviceId", "rows.0.ttl"].sort(),
    );
    expect(configFromForm(bad)).toBeNull();
    // An empty local address may be saved (start asks for it).
    expect(configFromForm({ ...form, localIp: "" })?.localIp).toBe("");
  });

  it("reads states, TTL, events and the caption", () => {
    expect(sdClientTone("acked")).toBe("ok");
    expect(sdClientTone("subscribing")).toBe("pending");
    expect(sdClientTone("nacked")).toBe("fault");
    expect(sdClientTone("off")).toBe("neutral");
    expect(ttlLeftText({ state: "acked", ttlLeftS: null })).toBe("no expiry");
    expect(ttlLeftText({ state: "expired", ttlLeftS: null })).toBe("—");
    expect(eventsText({ events: 1234 })).toBe("1,234");
    expect(eventsDetail({ events: 0, lastEventAgoS: null })).toBe("");
    expect(eventsDetail({ events: 12, lastEventAgoS: 4.2 })).toBe("4 s ago");
    expect(eventsDetail({ events: 12, eventsShared: true, lastEventAgoS: 0.2 })).toBe("<1 s ago · shared port");
    expect(sdClientCaption(null)).toContain("Stopped.");
    expect(sdClientCaption({ ...RUNNING, running: false, counters: { ...RUNNING.counters, otherEvents: 3, sendErrors: 1 } })).toBe(
      "Stopped (last run). 2 finds, 5 subscribes, 0 stop-subscribes sent, 9 offers in 9 SD messages received, 3 events for no subscription, 1 send errors.",
    );
  });
});
