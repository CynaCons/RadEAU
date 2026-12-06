// @vitest-environment happy-dom
// VU-034 / VU-036: the DoIP page against a mocked tester.
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const calls = vi.hoisted(() => ({ log: [] as { method: string; params: Record<string, unknown> }[] }));

const T0 = 1_796_531_202_816_000_000;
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
        case "uds_request":
          return rec(7, String(params["hex"]), "7F2231", false);
        default:
          throw new Error(`unexpected ${method}`);
      }
    },
    diagDbStatus: async () => ({
      loaded: true,
      kind: "odx",
      source: "/x/synthetic-bcm.pdx",
      version: "2.2.0",
      ecus: ["BCM"],
      serviceCount: 2,
      errors: 0,
      warnings: 0,
      lastError: null,
    }),
    diagServices: async () => ({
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
    doipStore.resetForTest();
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
    // TesterPresent and Silent are shown, disabled, until v0.1.33.
    expect(q("doip-tester-present-switch")?.querySelector("input")?.disabled).toBe(true);
    expect(q("doip-silent-switch")?.querySelector("input")?.disabled).toBe(true);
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

  it("fills the request with a picked service's template and refuses an unfilled placeholder (VU-036)", async () => {
    const { root, q } = await renderPage();
    expect(q("doip-db-status")?.textContent).toContain("BCM");
    expect(q("doip-db-count")?.textContent).toBe("2 services");

    await act(async () => q("doip-db-service-VIN_Read")!.click());
    expect(q<HTMLInputElement>("doip-request-input")?.value).toBe("22 F1 90");
    expect(q<HTMLButtonElement>("doip-send-btn")?.disabled).toBe(false);

    await act(async () => q("doip-db-service-SecurityAccess_SendKey_Level1")!.click());
    expect(q<HTMLInputElement>("doip-request-input")?.value).toBe("27 02 {Key:4}");
    expect(q<HTMLButtonElement>("doip-send-btn")?.disabled).toBe(true);
    expect(q("doip-console-panel")?.textContent).toContain("fill {Key:4} first");
    await act(async () => root.unmount());
  });
});
