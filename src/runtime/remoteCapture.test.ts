import { describe, expect, it } from "vitest";

import {
  buildCaptureSource,
  captureButtonLabel,
  DEFAULT_RELAY_ADDR,
  parseRuleLines,
  remoteCountersLines,
  remoteLost,
  showDegradedLinkChip,
  showRemoteFields,
  sourceKindLabel,
  type RemoteCaptureCounters,
} from "./captureSource";
import { connectionPanelModel } from "./networkDisplay";

function counters(over: Partial<RemoteCaptureCounters> = {}): RemoteCaptureCounters {
  return {
    elapsedS: 10,
    captured: 1_000_000,
    capturedBytes: 500_000_000,
    forwarded: 400_000,
    forwardedBytes: 40_000_000,
    droppedByRule: 600_000,
    cut: 300_000,
    queueDropped: 0,
    kernelDropped: 0,
    ifDropped: 0,
    linkBytes: 100_000_000,
    wireMbps: 400,
    wireMbpsPeak: 401.25,
    linkMbps: 52.5,
    linkMbpsPeak: 60,
    rules: [{ rule: "drop udp dport 50000", packets: 600_000, wireBytes: 400_000_000 }],
    ...over,
  };
}

describe("remote relay capture source (CP-030..CP-032)", () => {
  it("builds the tagged source with the relay default, trimmed fields and one rule per line", () => {
    // CP-030, CP-031
    expect(buildCaptureSource("remote")).toEqual({
      kind: "remote",
      address: DEFAULT_RELAY_ADDR,
      interface: "",
      filter: null,
      rules: [],
    });
    expect(
      buildCaptureSource("remote", {
        relayAddr: " 10.0.0.2:47800 ",
        relayInterface: " eth1 ",
        relayFilter: "  udp ",
        relayRules: "drop udp dport 50000\n\n  # comment\r\nheaders avtp  \n",
      }),
    ).toEqual({
      kind: "remote",
      address: "10.0.0.2:47800",
      interface: "eth1",
      filter: "udp",
      rules: ["drop udp dport 50000", "headers avtp"],
    });
    expect(parseRuleLines("")).toEqual([]);
  });

  it("labels the source and shows its fields and degraded link chip", () => {
    // CP-030
    expect(sourceKindLabel("remote")).toBe("Remote relay");
    expect(captureButtonLabel(false, "remote")).toBe("Start capture · remote relay");
    expect(showRemoteFields("remote")).toBe(true);
    expect(showRemoteFields("live")).toBe(false);
    expect(showDegradedLinkChip(true, "remote", "error")).toBe(true);
    expect(
      connectionPanelModel({
        running: true,
        sourceKind: "remote",
        simAddr: "",
        relayAddr: "127.0.0.1:47800",
        relayInterface: "eth1",
        linkStatus: null,
        sessionInfo: null,
      }).address,
    ).toBe("eth1 on 127.0.0.1:47800");
  });

  it("reports what the relay saw, sent, left out and lost", () => {
    // CP-032
    const ok = remoteCountersLines(counters());
    expect(ok.map((l) => l.id)).toEqual(["captured", "sent", "rules", "lost"]);
    expect(ok[0]?.value).toBe("1,000,000 packets · 400.0 Mbit/s now · peak 401.3 on the wire");
    expect(ok[1]?.value).toBe("400,000 packets · 52.5 Mbit/s now · peak 60.0 on the link");
    expect(ok[2]?.value).toBe("600,000 dropped · 300,000 cut to headers");
    expect(ok[3]).toMatchObject({ value: "0", fault: false });
    const bad = counters({ queueDropped: 5, kernelDropped: 2, ifDropped: 1 });
    expect(remoteLost(bad)).toBe(8);
    expect(remoteCountersLines(bad)[3]).toMatchObject({
      value: "8 (link 5 · kernel 2 · interface 1)",
      fault: true,
    });
  });
});
