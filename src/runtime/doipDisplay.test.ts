// VU-034 / VU-036: the DoIP page model.
import { describe, expect, it } from "vitest";
import {
  connectParams,
  DEFAULT_CONNECT_FORM,
  formFromConfig,
  historyRow,
  mergeHistory,
  parseRequestHex,
  rxAgeText,
  spacedHex,
  stampedMessages,
  stateTone,
  recoveryFacts,
  recoveryTimeline,
  testerPresentText,
  type RecoveryReport,
  type UdsRecord,
} from "./doipDisplay";

const T0 = 1_796_531_202_816_000_000;

function record(over: Partial<UdsRecord> = {}): UdsRecord {
  return {
    id: 1,
    conn: "default",
    target: "0x1001",
    targetName: "ECU",
    addressing: "physical",
    state: "done",
    outcome: "positive",
    request: { hex: "22F190", len: 3, epochNs: T0, tNs: 2_000_000_000, frameIdx: 41 },
    suppressPositiveResponse: false,
    ack: { code: 0, latencyMs: 0.17, epochNs: T0 + 173_000, tNs: 2_000_173_000 },
    nack: null,
    pending: [],
    responses: [
      {
        source: "0x1001",
        hex: "62F19052414445415553494D3030303030303031",
        len: 20,
        positive: true,
        latencyMs: 0.345,
        epochNs: T0 + 345_000,
        tNs: 2_000_345_000,
        frameIdx: 43,
      },
    ],
    latencyMs: 0.345,
    latencySource: "wire",
    p2Exceeded: false,
    p2ExceededByMs: null,
    queuedAt: { epochNs: T0 - 100_000, tNs: null },
    doneAt: { epochNs: T0 + 345_000, tNs: null },
    ...over,
  };
}

describe("parseRequestHex (VU-034, VU-036)", () => {
  it("takes spaces, commas and 0x prefixes", () => {
    expect(parseRequestHex("22 f1 90")).toEqual({ ok: true, hex: "22F190", bytes: 3 });
    expect(parseRequestHex("0x22, 0xF1, 0x90")).toEqual({ ok: true, hex: "22F190", bytes: 3 });
  });

  it("refuses odd digits, non-hex and an unfilled template placeholder", () => {
    expect(parseRequestHex("22F")).toEqual({ ok: false, error: "odd number of hex digits" });
    expect(parseRequestHex("22 G1")).toEqual({ ok: false, error: "hex digits only" });
    expect(parseRequestHex("27 02 {Key:4}")).toEqual({ ok: false, error: "fill {Key:4} first" });
    expect(parseRequestHex("  ").ok).toBe(false);
  });
});

describe("connection strip model (VU-034)", () => {
  it("builds doip_connect params and names the first wrong field", () => {
    const form = { ...DEFAULT_CONNECT_FORM, entity: "127.0.0.1", targetAddress: "0x1001", targetName: "ECU" };
    expect(connectParams(form)).toEqual({
      ok: true,
      params: {
        entity: "127.0.0.1",
        testerAddress: "0x0E80",
        functionalAddress: "0xE400",
        activationType: 0,
        protocolVersion: 3,
        targets: [{ address: "0x1001", name: "ECU" }],
      },
    });
    expect(connectParams({ ...form, entity: "" })).toMatchObject({ ok: false });
    expect(connectParams({ ...form, targetAddress: "0x10001" })).toEqual({ ok: false, error: "ECU address: 0x0000 to 0xFFFF" });
    expect(connectParams({ ...form, activationType: "0x1FF" })).toEqual({ ok: false, error: "activation type: 0x00 to 0xFF" });
  });

  it("refills the form from a connection's config", () => {
    const form = formFromConfig({
      entity: "10.0.0.5:13400",
      protocolVersion: 2,
      testerAddress: "0x0E81",
      functionalAddress: "0xE400",
      activationType: 0xe0,
      targets: [{ name: "BCM", address: "0x1001" }],
    });
    expect(form).toMatchObject({ entity: "10.0.0.5:13400", targetName: "BCM", activationType: "0xE0", protocolVersion: "2" });
  });

  it("colours the state and words the rx age", () => {
    expect(stateTone("active")).toBe("success");
    expect(stateTone("retrying")).toBe("warning");
    expect(stateTone("failed")).toBe("error");
    expect(stateTone(undefined)).toBe("idle");
    expect(rxAgeText(0.02)).toBe("last rx 0 ms ago");
    expect(rxAgeText(2500)).toBe("last rx 2.5 s ago");
    expect(rxAgeText(null)).toBe("nothing received yet");
  });
});

describe("history (VU-034)", () => {
  it("shows outcome, NRC name, latency, pendings and the timing source", () => {
    const neg = historyRow(
      record({
        id: 2,
        outcome: "negative",
        latencySource: "host",
        pending: [{ source: "0x1001", epochNs: T0 + 50_000_000, tNs: null }],
        responses: [
          { source: "0x1001", hex: "7F2231", len: 3, positive: false, nrc: 0x31, nrcName: "requestOutOfRange", latencyMs: 120.5, epochNs: T0 + 120_500_000, tNs: null },
        ],
        latencyMs: 120.5,
        p2Exceeded: true,
      }),
    );
    expect(neg).toMatchObject({
      outcome: "negative",
      tone: "error",
      nrc: "requestOutOfRange (0x31)",
      latency: "120.5 ms · P2 exceeded",
      pendings: 1,
      timing: "host",
      target: "ECU 0x1001",
      request: "22 F1 90",
    });
    expect(historyRow(record({ state: "pending", outcome: null })).outcome).toBe("waiting");
    expect(historyRow(record({ addressing: "functional", target: "0xE400" })).target).toBe("0xE400 (functional)");
  });

  it("lists every stamped message in time order with capture time and frame", () => {
    const msgs = stampedMessages(
      record({ pending: [{ source: "0x1001", epochNs: T0 + 200_000, tNs: 2_000_200_000 }] }),
    );
    expect(msgs.map((m) => m.label)).toEqual([
      "request",
      "diagnostic ACK 0x00",
      "response pending (78) from 0x1001",
      "positive response from 0x1001",
    ]);
    expect(msgs[0]).toMatchObject({ dir: "tx", hex: "22 F1 90", axis: "2.000000 s", fromRequestMs: 0, frameIdx: 41 });
    expect(msgs[3]?.fromRequestMs).toBeCloseTo(0.345, 6);
    expect(msgs[3]?.frameIdx).toBe(43);
  });

  it("keeps one entry per request id, newest first, the later state winning", () => {
    const merged = mergeHistory([record({ id: 1 }), record({ id: 3, state: "pending", outcome: null })], [record({ id: 3 }), record({ id: 2 })]);
    expect(merged.map((r) => [r.id, r.state])).toEqual([[3, "done"], [2, "done"], [1, "done"]]);
    expect(mergeHistory([], Array.from({ length: 5 }, (_, i) => record({ id: i })), 3).map((r) => r.id)).toEqual([4, 3, 2]);
  });

  it("cuts long hex with its byte count", () => {
    expect(spacedHex("00".repeat(40), 4)).toBe("00 00 00 00 … (40 bytes)");
  });
});

describe("TesterPresent and recovery (DG-024, DG-031)", () => {
  it("words the cadence line", () => {
    expect(testerPresentText(null)).toBeNull();
    expect(
      testerPresentText({
        enabled: true,
        periodMs: 2000,
        addressing: "functional",
        address: "0xE400",
        suppressResponse: true,
        sent: 10,
        periods: { n: 9, minMs: 1999.7, meanMs: 2000.1, maxMs: 2000.5 },
        positiveAnswers: 0,
        negativeAnswers: 0,
      }),
    ).toBe("every 2000 ms functional 0xE400 · 10 sent · gaps 1999.7 / 2000.1 / 2000.5 ms (min / mean / max of 9)");
  });

  const report: RecoveryReport = {
    target: "0x1001",
    armedBy: "connectionLost",
    outcome: "recovered",
    probe: "22F190",
    anchors: [
      { name: "tcpDown", epochNs: T0, tNs: 1_000_000_000, detail: { reason: "reset by peer" } },
      { name: "tcpUp", epochNs: T0 + 3_000_000_000, tNs: 4_000_000_000 },
      { name: "firstPositive", epochNs: T0 + 4_000_000_000, tNs: 5_000_000_000, frameIdx: 9, detail: { sid: "0x22" } },
    ],
    afterEcuReset: false,
    connectAttempts: 16,
    probes: 2,
    probeTimeouts: 1,
    nrcs: [{ code: 0x22, name: "conditionsNotCorrect", count: 1 }],
    nacks: [],
    resetToFirstPositiveMs: null,
    tcpDownToFirstPositiveMs: 4000,
    tcpUpToFirstPositiveMs: 1000,
    armedToFirstPositiveMs: 4000,
    resolutionMs: 1000,
  };

  it("places the anchors on one bar from the first", () => {
    expect(recoveryTimeline(report)).toEqual([
      { name: "tcpDown", label: "TCP down", atMs: 0, pos: 0, axis: "1.000000 s", frameIdx: null, note: "reset by peer" },
      { name: "tcpUp", label: "TCP up", atMs: 3000, pos: 0.75, axis: "4.000000 s", frameIdx: null, note: "" },
      { name: "firstPositive", label: "first positive", atMs: 4000, pos: 1, axis: "5.000000 s", frameIdx: 9, note: "answer to 0x22" },
    ]);
  });

  it("lists the figures that exist and leaves absent durations out", () => {
    const facts = Object.fromEntries(recoveryFacts(report).map((f) => [f.label, f.value]));
    expect(facts).toEqual({
      Outcome: "recovered",
      "Armed by": "connectionLost",
      "TCP down → first positive": "4000.0 ms",
      "TCP up → first positive": "1000.0 ms",
      "Armed → first positive": "4000.0 ms",
      Probes: "2 of 22 F1 90, 1 timed out",
      "Connect attempts": "16",
      NRCs: "conditionsNotCorrect ×1",
      Resolution: "1000 ms",
    });
  });
});
