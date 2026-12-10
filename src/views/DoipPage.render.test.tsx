// @vitest-environment happy-dom
// VU-034 / VU-036: the DoIP page against a mocked tester.
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const calls = vi.hoisted(() => ({ log: [] as { method: string; params: Record<string, unknown> }[] }));

const { T0 } = vi.hoisted(() => ({ T0: 1_796_531_202_816_000_000 }));
const rec = (id: number, hex: string, answer: string, positive: boolean) => ({
  id,
  conn: "default",
  target: "0x1001",
  targetName: "ECU",
  addressing: "physical",
  state: "done",
  outcome: positive ? "positive" : "negative",
  request: { hex, len: hex.length / 2, epochNs: T0, tNs: null },
  suppressPositiveResponse: false,
  ack: { code: 0, latencyMs: 0.1, epochNs: T0 + 100_000, tNs: null },
  nack: null,
  pending: [],
  responses: [
    positive
      ? { source: "0x1001", hex: answer, len: answer.length / 2, positive: true, latencyMs: 0.3, epochNs: T0 + 300_000, tNs: null }
      : { source: "0x1001", hex: answer, len: 3, positive: false, nrc: 0x31, nrcName: "requestOutOfRange", latencyMs: 0.3, epochNs: T0 + 300_000, tNs: null },
  ],
  latencyMs: 0.3,
  latencySource: "host",
  p2Exceeded: false,
  p2ExceededByMs: null,
  queuedAt: { epochNs: T0, tNs: null },
  doneAt: { epochNs: T0 + 300_000, tNs: null },
  tNsNote: "no capture session",
});

const tester = vi.hoisted(() => ({
  agentEvents: [] as { requestId: number; seq: number }[],
  /** DG-052: rows doip_trace_history answers. */
  console: [] as Record<string, unknown>[],
  consoleRev: 0,
}));

// VU-037: the database the core holds, and the diagdb:state listener.
const db = vi.hoisted(() => ({
  status: null as Record<string, unknown> | null,
  services: null as Record<string, unknown>[] | null,
  onState: null as null | ((s: unknown) => void),
}));

vi.mock("../runtime/desktop", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../runtime/desktop")>();
  const status = {
    conn: "default",
    state: "active",
    routingCodeName: "routingSuccessfullyActivated",
    lastRxAgeMs: 12,
    localAddr: "127.0.0.1:49338",
    peerAddr: "127.0.0.1:13400",
    entityAddress: "0x1000",
    silent: false,
    reconnect: true,
    testerPresent: null,
    recovering: [],
    lastRecovery: {
      "0x1001": {
        target: "0x1001",
        targetName: "BCM",
        armedBy: "ecuReset",
        outcome: "recovered",
        probe: "3E00",
        anchors: [
          { name: "resetTx", epochNs: T0, tNs: 23_323_126_760, frameIdx: 229 },
          { name: "resetRx", epochNs: T0 + 3_988_000, tNs: 23_327_114_876, frameIdx: 232 },
          { name: "tcpDown", epochNs: T0 + 4_120_000, tNs: 23_327_247_117, detail: { reason: "closed by the entity (FIN)" } },
          { name: "tcpUp", epochNs: T0 + 2_015_756_000, tNs: 25_338_883_000 },
          { name: "routingActive", epochNs: T0 + 2_016_384_000, tNs: 25_339_511_000 },
          { name: "firstPositive", epochNs: T0 + 2_017_283_000, tNs: 25_340_410_028, frameIdx: 271, detail: { sid: "0x3E" } },
        ],
        afterEcuReset: true,
        connectAttempts: 11,
        probes: 1,
        probeTimeouts: 0,
        nrcs: [],
        nacks: [{ code: 6, name: "targetUnreachable", count: 4 }],
        resetToFirstPositiveMs: 2017.3,
        tcpDownToFirstPositiveMs: 2013.2,
        tcpUpToFirstPositiveMs: 1.5,
        armedToFirstPositiveMs: 2017.3,
        resolutionMs: 1000,
      },
    },
    config: {
      entity: "127.0.0.1:13400",
      protocolVersion: 3,
      testerAddress: "0x0E80",
      functionalAddress: "0xE400",
      activationType: 0,
      targets: [{ name: "ECU", address: "0x1001" }],
    },
  };
  return {
    ...actual,
    isDesktop: () => true,
    doipCall: async (method: string, params: Record<string, unknown> = {}) => {
      calls.log.push({ method, params });
      switch (method) {
        case "doip_status":
          return { connections: [status], saved: ["default"], allowRemoteClients: false };
        case "doip_events": {
          const after = Number(params["afterSeq"] ?? 0);
          const events = tester.agentEvents.filter((e) => e.seq > after);
          return { conn: "default", events, nextSeq: Math.max(after, ...events.map((e) => e.seq)) };
        }
        case "uds_result":
          return rec(Number(params["id"]), "1003", "500300321F4", true);
        case "doip_tester_present":
          return { conn: "default", testerPresent: null };
        case "doip_silent":
          return status;
        case "uds_request":
          return rec(7, String(params["hex"]), "7F2231", false);
        case "doip_trace_history": {
          const since = Number(params["changedSince"] ?? 0);
          return {
            rows: tester.console.filter((r) => Number(r["rev"]) > since),
            more: false,
            rev: tester.consoleRev,
            total: tester.console.length,
            generation: 1,
            counters: { frames: 900, doipFrames: 12, messages: 12, gaps: 1, resyncs: 0, retransmittedBytes: 0, evictedConns: 0, droppedRows: 0, unmatched: 0 },
            source: { kind: "ring", running: true },
          };
        }
        default:
          throw new Error(`unexpected ${method}`);
      }
    },
    onDiagDbState: (cb: (s: unknown) => void) => {
      db.onState = cb;
      return () => {
        if (db.onState === cb) db.onState = null;
      };
    },
    diagDbStatus: async () => db.status ?? ({
      loaded: true,
      kind: "odx",
      source: "/x/synthetic-bcm.pdx",
      version: "2.2.0",
      ecus: [{ id: "BCM", name: "BCM", logicalAddress: 0x1a01 }, { id: "BCM_HW2_SW5", name: "BCM", logicalAddress: 0x1a01 }],
      serviceCount: 2,
      errors: 0,
      warnings: 0,
      lastError: null,
    }),
    diagServices: async () => db.services ? { total: db.services.length, truncated: false, services: db.services } : ({
      total: 2,
      truncated: false,
      services: [
        { ecu: "BCM", name: "VIN_Read", longName: "Read VIN", sid: 0x22, subfunction: null, did: 0xf190, rid: null, addressing: "physical", requestTemplate: "22 F1 90", sessions: [], security: [] },
        { ecu: "BCM", name: "SecurityAccess_SendKey_Level1", longName: "Send Key Level 1", sid: 0x27, subfunction: 2, did: null, rid: null, addressing: "physical", requestTemplate: "27 02 {Key:4}", sessions: ["Extended"], security: [] },
      ],
    }),
  };
});

import { doipStore } from "../runtime/doipStore";
import { traceJumpStore } from "../runtime/traceJump";
import { navigationStore } from "../shell/navigationStore";
import { DoipPage } from "./DoipPage";

async function renderPage() {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => {
    root.render(createElement(DoipPage, { active: true }));
  });
  await act(async () => {
    await vi.advanceTimersByTimeAsync(200);
  });
  const q = <T extends HTMLElement = HTMLElement>(id: string) => container.querySelector<T>(`[data-testid="${id}"]`);
  return { container, root, q };
}

function typeInto(el: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
  setter?.call(el, value);
  el.dispatchEvent(new Event("input", { bubbles: true }));
}

describe("DoipPage", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    calls.log = [];
    tester.agentEvents = [];
    tester.console = [];
    tester.consoleRev = 0;
    doipStore.resetForTest();
    db.status = null;
    db.services = null;
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("shows the connection state and its config in the strip (VU-034)", async () => {
    const { root, q } = await renderPage();
    expect(q("doip-state-name")?.textContent).toBe("active");
    expect(q("doip-rx-age")?.textContent).toBe("last rx 12 ms ago");
    expect(q<HTMLInputElement>("doip-field-entity")?.value).toBe("127.0.0.1:13400");
    expect(q<HTMLInputElement>("doip-field-targetAddress")?.value).toBe("0x1001");
    expect(q("doip-disconnect-btn")).not.toBeNull();
    await act(async () => root.unmount());
  });

  it("switches TesterPresent and Silent through the tester methods (DG-020, DG-022)", async () => {
    const { root, q } = await renderPage();
    await act(async () => typeInto(q<HTMLInputElement>("doip-tp-period")!, "1500"));
    await act(async () => {
      q("doip-tester-present-switch")!.querySelector("input")!.click();
      await vi.advanceTimersByTimeAsync(10);
    });
    expect(calls.log.find((c) => c.method === "doip_tester_present")?.params).toEqual({
      conn: "default",
      enabled: true,
      periodMs: 1500,
      addressing: "functional",
      suppressResponse: true,
    });
    await act(async () => {
      q("doip-silent-switch")!.querySelector("input")!.click();
      await vi.advanceTimersByTimeAsync(10);
    });
    expect(calls.log.find((c) => c.method === "doip_silent")?.params).toEqual({ conn: "default", silent: true });
    await act(async () => root.unmount());
  });

  it("shows the last recovery per target with its anchors and durations (DG-031, DG-032)", async () => {
    const { root, q } = await renderPage();
    const anchors = q("doip-recovery-anchors")?.textContent ?? "";
    expect(anchors).toContain("+0.000 msreset sent");
    expect(anchors).toContain("closed by the entity (FIN)");
    expect(anchors).toContain("+2017.283 msfirst positive");
    expect(anchors).toContain("frame 271");
    const facts = q("doip-recovery-facts")?.textContent ?? "";
    expect(facts).toContain("Reset → first positive2017.3 ms");
    expect(facts).toContain("TCP up → first positive1.5 ms");
    expect(facts).toContain("targetUnreachable ×4");
    expect(facts).toContain("Resolution1000 ms");
    expect(q("doip-recovery-timeline")?.children.length).toBe(7);
    await act(async () => root.unmount());
  });

  it("sends a request and lists it with its NRC; an agent's request appears too (VU-034)", async () => {
    const { container, root, q } = await renderPage();
    expect(q("doip-history-empty")).not.toBeNull();

    await act(async () => typeInto(q<HTMLInputElement>("doip-request-input")!, "22 f1 00"));
    await act(async () => {
      q<HTMLButtonElement>("doip-send-btn")!.click();
      await vi.advanceTimersByTimeAsync(10);
    });
    const send = calls.log.find((c) => c.method === "uds_request");
    expect(send?.params).toMatchObject({ conn: "default", hex: "22F100", addressing: "physical", wait: true });
    expect(q("doip-history-outcome-7")?.textContent).toBe("negative");
    expect(q("doip-history-row-7")?.textContent).toContain("requestOutOfRange (0x31)");

    // An agent's request ends on the tester: the next poll brings it in.
    tester.agentEvents = [{ requestId: 9, seq: 30 }];
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1100);
    });
    expect(calls.log.some((c) => c.method === "uds_result" && c.params["id"] === 9)).toBe(true);
    expect(q("doip-history-outcome-9")?.textContent).toBe("positive");
    const order = Array.from(container.querySelectorAll('[data-testid^="doip-history-row-"]')).map((r) => r.getAttribute("data-testid"));
    expect(order).toEqual(["doip-history-row-9", "doip-history-row-7"]);

    // A row expands to every stamped message.
    await act(async () => q("doip-history-row-7")!.click());
    expect(q("doip-history-detail-7")?.textContent).toContain("negative response from 0x1001");
    expect(q("doip-history-detail-7")?.textContent).toContain("no capture session");
    await act(async () => root.unmount());
  });

  it("lists every request of the capture with its answers and jumps to a frame (DG-052, TR-024)", async () => {
    const msg = (kind: string, frameIdx: number, tNs: number, hex: string, source: number) => ({ kind, frameIdx, tNs, hex, len: hex.split(" ").length, source });
    const req = (seq: number, rev: number, extra: Record<string, unknown>) => ({
      seq, kind: "request", tNs: 1_500_000_000, conn: "10.0.0.1:50000 → 10.0.0.2:13400", transport: "tcp",
      tester: 0x0e81, target: 0x1001, functional: false, sid: 0x22, service: "ReadDataByIdentifier",
      requestHex: "22 F1 90", requestLen: 3, pendings: 0, open: false, rev, messages: [msg("request", 40, 1_500_000_000, "22 F1 90", 0x0e81)], ...extra,
    });
    tester.console = [
      req(1, 1, { outcome: "pending", open: true }),
      { seq: 2, kind: "event", tNs: 1_000_000, conn: "x", transport: "tcp", functional: false, requestHex: "", requestLen: 0, pendings: 0, open: false, rev: 2, event: "Routing activation response 0x10", messages: [msg("routingActivationResponse", 3, 1_000_000, "02 FD", 0x1001)] },
      req(3, 3, { sid: 0x27, service: "SecurityAccess", requestHex: "27 02 11 22", outcome: "negative", nrc: 0x35, nrcName: "invalidKey", latencyMs: 2.5 }),
    ];
    tester.consoleRev = 3;
    const { root, q } = await renderPage();
    expect(q("doip-trace-source")?.textContent).toContain("2 requests from the running capture");
    expect(q("doip-trace-outcome-1")?.textContent).toBe("waiting");
    expect(q("doip-trace-row-3")?.textContent).toContain("NRC 0x35 invalidKey");
    expect(q("doip-trace-row-2"), "events hidden by default (DG-054)").toBeNull();
    expect(q("doip-trace-counters")?.textContent).toBe("1 TCP gap skipped");

    // The answer lands later: the row is updated in place, by revision.
    tester.console[0] = { ...tester.console[0], outcome: "positive", rev: 4, latencyMs: 12, messages: [msg("request", 40, 1_500_000_000, "22 F1 90", 0x0e81), msg("positive", 44, 1_512_000_000, "62 F1 90 41", 0x1001)] };
    tester.consoleRev = 4;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1100);
    });
    const polls = calls.log.filter((c) => c.method === "doip_trace_history");
    expect(polls[polls.length - 1]!.params).toMatchObject({ changedSince: 3, events: true });
    expect(q("doip-trace-outcome-1")?.textContent).toBe("positive");

    // Filters: outcome, then the events switch.
    await act(async () => typeInto(q<HTMLInputElement>("doip-trace-search")!, "invalidkey"));
    expect(q("doip-trace-row-1")).toBeNull();
    expect(q("doip-trace-row-3")).not.toBeNull();
    await act(async () => typeInto(q<HTMLInputElement>("doip-trace-search")!, ""));
    await act(async () => q<HTMLInputElement>("doip-trace-events-switch")!.querySelector("input")!.click());
    expect(q("doip-trace-row-2")?.textContent).toContain("Routing activation response");

    // Expand, then Show in Trace on the positive response's frame.
    await act(async () => q("doip-trace-row-1")!.click());
    expect(q("doip-trace-detail-1")?.textContent).toContain("+12.000 ms");
    navigationStore.navigate("protocols");
    await act(async () => q<HTMLButtonElement>("doip-trace-show-1-1")!.click());
    expect(navigationStore.getSnapshot()).toBe("trace");
    expect(traceJumpStore.getSnapshot()?.idx).toBe(44);
    await act(async () => root.unmount());
  });

  it("shows decoded UDS content and a download as one transfer row (DG-055, DG-056, DG-057)", async () => {
    const msg = (kind: string, frameIdx: number, hex: string, source: number, decoded?: unknown) => ({ kind, frameIdx, tNs: 1_000_000, hex, len: hex.split(" ").length, source, decoded });
    tester.console = [
      {
        seq: 1, kind: "request", tNs: 1_000_000, conn: "c", transport: "tcp", tester: 0x0e80, target: 0x1a01, functional: false, sid: 0x19,
        service: "ReadDTCInformation", requestHex: "19 02 09", requestLen: 3, pendings: 0, open: false, rev: 11, outcome: "positive",
        detail: "reportDTCByStatusMask · P0123-45 [0x09 · testFailed, confirmedDTC]",
        messages: [
          msg("request", 1, "19 02 09", 0x0e80),
          msg("positive", 2, "59 02 FF 01 23 45 09", 0x1a01, { summary: "ReadDTCInformation positive response", detail: "reportDTCByStatusMask · P0123-45 [0x09 · testFailed, confirmedDTC]", fields: [] }),
        ],
      },
      {
        seq: 2, kind: "request", tNs: 2_000_000, conn: "c", transport: "tcp", tester: 0x0e80, target: 0x1a01, functional: false, sid: 0x34,
        service: "RequestDownload", requestHex: "34 00 44 00 08 00 00 00 00 06 00", requestLen: 11, pendings: 0, open: false, rev: 12, outcome: "positive",
        detail: "0x00080000, 1536 bytes",
        transfer: {
          direction: "download", state: "complete", dataFormat: 0, addressBytes: 4, sizeBytes: 4, memoryAddress: 0x80000, memorySize: 1536,
          maxBlockLength: 258, blocks: 7, bytes: 1536, firstCounter: 1, lastCounter: 6, wraps: 0, repeats: 1, skips: 0,
          counterIssues: [{ block: 4, kind: "repeat", expected: 4, seen: 3 }], sizeMatches: true, durationMs: 40, bytesPerSecond: 38_400, messagesNotListed: 0,
        },
        messages: [msg("request", 3, "34 00 44 00 08 00 00 00 00 06 00", 0x0e80)],
      },
    ];
    // Revisions above the previous test's: the console store is shared.
    tester.consoleRev = 12;
    const { root, q } = await renderPage();
    expect(q("doip-trace-detail-line-1")?.textContent).toBe("reportDTCByStatusMask · P0123-45 [0x09 · testFailed, confirmedDTC]");
    expect(q("doip-trace-detail-line-2")?.textContent).toBe(
      "download complete · 7 blocks · 1,536 B of 1,536 B · 38.4 kB/s · counter: 1 repeated",
    );
    await act(async () => q("doip-trace-row-1")!.click());
    expect(q("doip-trace-decoded-1-1")?.textContent).toContain("P0123-45");
    await act(async () => q("doip-trace-row-2")!.click());
    expect(q("doip-trace-transfer-2")?.textContent).toContain("address 0x00080000 · 1,536 bytes announced · 1,536 bytes moved");
    expect(q("doip-trace-transfer-2")?.textContent).toContain("block 4: repeated counter 0x03 (expected 0x04)");
    await act(async () => root.unmount());
  });

  it("fills the request with a picked service's template and refuses an unfilled placeholder (VU-036)", async () => {
    const { root, q } = await renderPage();
    expect(q("doip-db-status")?.textContent).toBe("ODX 2.2.0 · BCM, BCM_HW2_SW5 · 2 services");
    expect(q("doip-db-count")?.textContent).toBe("2 services");

    await act(async () => q("doip-db-service-BCM-VIN_Read")!.click());
    expect(q<HTMLInputElement>("doip-request-input")?.value).toBe("22 F1 90");
    expect(q<HTMLButtonElement>("doip-send-btn")?.disabled).toBe(false);

    await act(async () => q("doip-db-service-BCM-SecurityAccess_SendKey_Level1")!.click());
    expect(q<HTMLInputElement>("doip-request-input")?.value).toBe("27 02 {Key:4}");
    expect(q<HTMLButtonElement>("doip-send-btn")?.disabled).toBe(true);
    expect(q("doip-console-panel")?.textContent).toContain("fill {Key:4} first");
    await act(async () => root.unmount());
  });

  it("follows a database restored at start or imported by an agent without a page switch (VU-037)", async () => {
    db.status = { loaded: false, kind: null, source: null, version: null, ecus: [], serviceCount: 0, errors: 0, warnings: 0, lastError: null };
    const { root, q } = await renderPage();
    expect(q("doip-db-status")?.textContent).toBe("no database loaded");
    expect(db.onState).not.toBeNull();

    // The restore at start finishes after the page is open.
    db.status = { loaded: true, kind: "dext", source: "/x/ecu.arxml", version: "AUTOSAR_00049.xsd", ecus: [{ id: "BCM", name: "BCM", logicalAddress: 0x1a01 }], serviceCount: 1, errors: 0, warnings: 0, lastError: null };
    db.services = [{ ecu: "BCM", name: "Reset", longName: "Hard Reset", sid: 0x11, subfunction: 1, did: null, rid: null, addressing: "physical", requestTemplate: "11 01", sessions: [], security: [] }];
    await act(async () => {
      db.onState?.(db.status);
      await vi.advanceTimersByTimeAsync(200);
    });
    expect(q("doip-db-status")?.textContent).toBe("DEXT AUTOSAR_00049.xsd · BCM · 1 services");
    expect(q("doip-db-service-BCM-Reset")).not.toBeNull();
    expect(q("doip-db-count")?.textContent).toBe("1 services");

    // An agent imports another database while one is loaded: the list follows.
    db.status = { ...db.status, source: "/x/other.arxml", serviceCount: 1 };
    db.services = [{ ecu: "BCM", name: "VIN", longName: "Read VIN", sid: 0x22, subfunction: null, did: 0xf190, rid: null, addressing: "physical", requestTemplate: "22 F1 90", sessions: [], security: [] }];
    await act(async () => {
      db.onState?.(db.status);
      await vi.advanceTimersByTimeAsync(200);
    });
    expect(q("doip-db-service-BCM-VIN")).not.toBeNull();
    expect(q("doip-db-service-BCM-Reset")).toBeNull();

    // A file that did not come back: the panel says why.
    db.status = { loaded: false, kind: null, source: null, version: null, ecus: [], serviceCount: 0, errors: 0, warnings: 0, lastError: "/x/gone.pdx: No such file or directory (os error 2)" };
    await act(async () => {
      db.onState?.(db.status);
      await vi.advanceTimersByTimeAsync(200);
    });
    expect(q("doip-db-restore-error")?.textContent).toContain("/x/gone.pdx");
    await act(async () => root.unmount());
    expect(db.onState).toBeNull();
  });
});
