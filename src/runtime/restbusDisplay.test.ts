import { describe, expect, it } from "vitest";
import {
  EMPTY_RESTBUS_STATUS,
  formatCycle,
  formatLate,
  isHexPayload,
  isRelayAddress,
  parseCycle,
  relaySummary,
  restbusSummary,
  targetFromKey,
  targetKey,
  virtualBusWarning,
  type RestbusStatus,
} from "./restbusDisplay";

const msg = {
  name: "m",
  node: "n",
  type: "udp" as const,
  enabled: true,
  cycleMs: 10,
  frameLen: 60,
  payload: "01",
  sent: 5,
  errors: 0,
  missed: 0,
  lateMaxUs: 12,
  lateMeanUs: 3,
  lastError: null,
};

describe("restbus display RB-017", () => {
  it("round-trips the target picker key", () => {
    expect(targetFromKey(targetKey({ kind: "virtual" }))).toEqual({ kind: "virtual" });
    expect(targetFromKey(targetKey({ kind: "interface", interfaceId: "\\Device\\NPF_{A}" }))).toEqual({
      kind: "interface",
      interfaceId: "\\Device\\NPF_{A}",
    });
  });

  it("parses cycles and payloads like the core", () => {
    expect(parseCycle("")).toBe(0);
    expect(parseCycle("2.5")).toBe(2.5);
    expect(parseCycle("0.05")).toBeNull();
    expect(parseCycle("-1")).toBeNull();
    expect(isHexPayload("01 02:0a")).toBe(true);
    expect(isHexPayload("0x0102")).toBe(true);
    expect(isHexPayload("012")).toBe(false);
    expect(isHexPayload("zz")).toBe(false);
    expect(formatCycle(0)).toBe("on demand");
    expect(formatLate(12)).toBe("12 µs");
    expect(formatLate(1500)).toBe("1.5 ms");
  });

  it("summarises totals and warns about an unobserved virtual bus", () => {
    expect(restbusSummary(EMPTY_RESTBUS_STATUS)).toBe("No rest-bus loaded");
    const s: RestbusStatus = {
      ...EMPTY_RESTBUS_STATUS,
      loaded: true,
      running: true,
      target: { kind: "virtual" },
      sent: 1234,
      frameRate: 812.4,
      missed: 2,
      messages: [msg, { ...msg, name: "b", enabled: false }],
    };
    expect(restbusSummary(s)).toBe("2 messages (1 enabled) · 1,234 sent · 812 frames/s · 2 missed slots");
    expect(virtualBusWarning(s)).toMatch(/No capture is reading/);
    expect(virtualBusWarning({ ...s, virtualObserved: true })).toBeNull();
    expect(virtualBusWarning({ ...s, virtualObserved: true, virtualDropped: 3 })).toMatch(/3 frames dropped/);
    expect(virtualBusWarning({ ...s, target: { kind: "interface", interfaceId: "x" } })).toBeNull();
  });
});

describe("restbus remote relay RB-037", () => {
  const remote = {
    address: "127.0.0.1:47800",
    mode: "udp" as const,
    description: "udp from 0.0.0.0",
    connected: true,
    disconnect: null,
    warnings: [],
    errors: 0,
    lastError: null,
  };
  const running: RestbusStatus = {
    ...EMPTY_RESTBUS_STATUS,
    loaded: true,
    running: true,
    target: { kind: "remote", address: "127.0.0.1:47800" },
    messages: [msg],
    remote,
  };

  it("keeps the relay address beside the picker key", () => {
    expect(targetKey({ kind: "remote", address: "10.0.0.5:9" })).toBe("remote");
    expect(targetFromKey("remote", " relay.lab:47800 ")).toEqual({ kind: "remote", address: "relay.lab:47800" });
    expect(targetFromKey("remote")).toEqual({ kind: "remote", address: "127.0.0.1:47800" });
  });

  it("validates relay addresses", () => {
    expect(isRelayAddress("127.0.0.1:47800")).toBe(true);
    expect(isRelayAddress("relay-host.lab:1")).toBe(true);
    expect(isRelayAddress("[::1]:47800")).toBe(true);
    expect(isRelayAddress("127.0.0.1")).toBe(false);
    expect(isRelayAddress("host:0")).toBe(false);
    expect(isRelayAddress("host:70000")).toBe(false);
  });

  it("summarises the session, its warnings and a dropped link", () => {
    expect(relaySummary(EMPTY_RESTBUS_STATUS)).toBeNull();
    expect(relaySummary(running)).toEqual({
      text: "Relay 127.0.0.1:47800 · udp from 0.0.0.0 (UDP, no VLAN or source MAC)",
      severity: "info",
    });
    const warned = relaySummary({ ...running, remote: { ...remote, warnings: ["Raw: not IPv4/UDP"], errors: 2, lastError: "bad" } });
    expect(warned?.severity).toBe("warning");
    expect(warned?.text).toMatch(/Raw: not IPv4\/UDP\n2 relay errors, last: bad/);
    const dropped = relaySummary({ ...running, remote: { ...remote, connected: false, disconnect: "relay closed the connection" } });
    expect(dropped?.severity).toBe("error");
    expect(dropped?.text).toMatch(/disconnected: relay closed the connection/);
  });
});
