import { describe, expect, it } from "vitest";
import {
  EMPTY_RESTBUS_STATUS,
  formatCycle,
  formatLate,
  isHexPayload,
  parseCycle,
  restbusSummary,
  targetFromKey,
  targetKey,
  virtualBusWarning,
  flagsSet,
  formatSignalValue,
  isOnOff,
  layoutText,
  parseSignalValue,
  payloadFromSignals,
  sliderSpec,
  tableEntries,
  toggleFlag,
  type RestbusSignal,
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
  signals: 0,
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

describe("restbus signal editor model RB-023", () => {
  const sig: RestbusSignal = {
    name: "Speed",
    byteOffset: 1,
    byteLen: 2,
    bitPosition: null,
    bitLength: 16,
    encoding: "unsigned",
    byteOrder: "big",
    factor: 0.01,
    offset: 0,
    unit: "m/s",
    min: 0,
    max: 655.35,
    step: 0.01,
    value: 12.5,
    raw: "0x04E2",
    label: null,
    source: "signal",
  };

  it("formats at the signal resolution and parses the authoritative field", () => {
    expect(formatSignalValue(sig)).toBe("12.5");
    expect(formatSignalValue(sig, 3)).toBe("3");
    expect(parseSignalValue(sig, "42.42")).toEqual({ value: 42.42 });
    expect(parseSignalValue(sig, "700")).toEqual({ error: "0..655.35" });
    expect(parseSignalValue(sig, "abc")).toEqual({ error: "not a number" });
  });

  it("bounds the slider and drops it for unbounded floats", () => {
    expect(sliderSpec(sig)).toEqual({ min: 0, max: 655.35, step: 0.01 });
    expect(sliderSpec({ ...sig, encoding: "float", min: -3.4e38, max: 3.4e38, step: 0 })).toBeNull();
  });

  it("orders value-table entries and toggles bitfield flags", () => {
    const gear = { ...sig, factor: 1, step: 1, value: 0, valueTable: { "3": "Drive", "0": "Park" } };
    expect(tableEntries(gear)).toEqual([
      { value: 0, label: "Park" },
      { value: 3, label: "Drive" },
    ]);
    const cbv = {
      ...sig,
      factor: 1,
      value: 0x40,
      bitfield: [
        { mask: 0x10, value: 0x10, label: "Active Wakeup" },
        { mask: 0x40, value: 0x40, label: "Partial Network Information" },
      ],
    };
    expect([...flagsSet(cbv)]).toEqual(["Partial Network Information"]);
    expect(toggleFlag(cbv, cbv.bitfield[0]!, true)).toBe(0x50);
    expect(toggleFlag(cbv, cbv.bitfield[1]!, false)).toBe(0);
  });

  it("describes layout and which payloads come from signals", () => {
    expect(layoutText(sig)).toBe("byte 1..2 BE");
    expect(layoutText({ ...sig, byteLen: 1, bitPosition: 4, bitLength: 2 })).toBe("byte 1 bit 4+2");
    expect(payloadFromSignals({ ...msg, type: "someipEvent", signals: 3 })).toBe(true);
    expect(payloadFromSignals({ ...msg, type: "udpNm", signals: 2 })).toBe(false);
    expect(isOnOff({ ...sig, encoding: "bool", bitLength: 1 })).toBe(true);
    expect(isOnOff(sig)).toBe(false);
  });
});
