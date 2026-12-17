/** GR-024: compu scale labels of plotted values. */
import { describe, expect, it } from "vitest";
import type { CatalogService, CatalogSignal } from "../runtime/desktop";
import {
  filterValueTableRows,
  formatLabelled,
  rawOf,
  rowKeysFor,
  valueLabel,
  valueTableOf,
  valueTableRows,
} from "./valueLabels";

const signal = (name: string, extra: Partial<CatalogSignal> = {}): CatalogSignal => ({
  name,
  byteOffset: 0,
  byteLen: 1,
  base: "uint8",
  factor: 1,
  offset: 0,
  unit: "",
  ...extra,
});

const services: CatalogService[] = [
  {
    serviceId: 0x1234,
    name: "Chassis",
    instanceId: 1,
    methods: [],
    events: [
      {
        eventId: 0x8001,
        name: "Status",
        signals: [
          signal("Gear", { valueTable: { "0": "Park", "1": "Reverse", "2": "Neutral", "3": "Drive" } }),
          // SCALE_LINEAR_AND_TEXTTABLE: raw 255 = "Invalid", otherwise 0.5 × raw − 40.
          signal("Temp", { factor: 0.5, offset: -40, unit: "°C", valueTable: { "255": "Invalid" } }),
          signal("Faults", {
            bitfield: [
              { mask: 1, value: 1, label: "Overheat" },
              { mask: 2, value: 2, label: "Undervoltage" },
              { mask: 12, value: 4, label: "Mode A" },
            ],
          }),
          signal("Speed", { factor: 0.01, unit: "m/s" }),
        ],
      },
    ],
  },
];
const key = (name: string) => ({ service: 0x1234, event: 0x8001, signal: name });

describe("compu scale labels (GR-024)", () => {
  it("finds a signal's table in the catalog, and none for a plain or unknown signal", () => {
    expect(valueTableOf(services, key("Gear"))?.entries).toEqual([
      [0, "Park"],
      [1, "Reverse"],
      [2, "Neutral"],
      [3, "Drive"],
    ]);
    expect(valueTableOf(services, key("Speed"))).toBeNull();
    expect(valueTableOf(services, key("Nope"))).toBeNull();
    expect(valueTableOf([], key("Gear"))).toBeNull();
  });

  it("labels a TEXTTABLE value, and leaves a value outside the table as a number", () => {
    const vt = valueTableOf(services, key("Gear"));
    expect(valueLabel(vt, 3)).toBe("Drive");
    expect(valueLabel(vt, 0)).toBe("Park");
    expect(valueLabel(vt, 7)).toBeNull();
    expect(valueLabel(vt, 1.5)).toBeNull();
    expect(valueLabel(vt, null)).toBeNull();
    expect(valueLabel(vt, Number.NaN)).toBeNull();
    expect(formatLabelled(vt, 3)).toBe("Drive (3)");
    expect(formatLabelled(vt, 7)).toBe("7");
    expect(formatLabelled(null, 3)).toBe("3");
  });

  it("finds the raw value behind a scaled physical value", () => {
    const vt = valueTableOf(services, key("Temp"));
    expect(vt).not.toBeNull();
    if (!vt) return;
    // 255 × 0.5 − 40 = 87.5 is the physical value the chart holds for raw 255.
    expect(rawOf(vt, 87.5)).toBe(255);
    expect(valueLabel(vt, 87.5)).toBe("Invalid");
    expect(valueLabel(vt, 20)).toBeNull();
    expect(valueLabel(vt, 20.25)).toBeNull();
  });

  it("joins the labels of every bitfield entry that matches", () => {
    const vt = valueTableOf(services, key("Faults"));
    expect(valueLabel(vt, 0b0111)).toBe("Overheat | Undervoltage | Mode A");
    expect(valueLabel(vt, 0b1000)).toBeNull();
    expect(valueLabel(vt, 2)).toBe("Undervoltage");
    expect(valueLabel(vt, -1)).toBeNull();
  });

  it("gives the panel every row, filters by words, and finds the rows a value lands on (GR-026)", () => {
    const vt = valueTableOf(services, key("Gear"));
    const temp = valueTableOf(services, key("Temp"));
    const bits = valueTableOf(services, key("Faults"));
    expect(vt && temp && bits).toBeTruthy();
    if (!vt || !temp || !bits) return;
    const rows = valueTableRows(vt);
    expect(rows.map((r) => [r.key, r.physical, r.raw, r.text])).toEqual([
      ["v0", 0, "0", "Park"],
      ["v1", 1, "1", "Reverse"],
      ["v2", 2, "2", "Neutral"],
      ["v3", 3, "3", "Drive"],
    ]);
    expect(valueTableRows(temp)).toEqual([{ key: "v255", physical: 87.5, raw: "255", text: "Invalid" }]);
    expect(valueTableRows(bits).map((r) => [r.key, r.physical, r.raw])).toEqual([
      ["b0", null, "0x1/0x1"],
      ["b1", null, "0x2/0x2"],
      ["b2", null, "0xC/0x4"],
    ]);
    expect(filterValueTableRows(rows, "").length).toBe(4);
    expect(filterValueTableRows(rows, "  DRI ").map((r) => r.text)).toEqual(["Drive"]);
    expect(filterValueTableRows(rows, "rse re").map((r) => r.text)).toEqual(["Reverse"]);
    expect(filterValueTableRows(valueTableRows(temp), "87.5").map((r) => r.text)).toEqual(["Invalid"]);
    expect(filterValueTableRows(rows, "zzz")).toEqual([]);
    expect([...rowKeysFor(vt, 3)]).toEqual(["v3"]);
    expect([...rowKeysFor(vt, 9)]).toEqual([]);
    expect([...rowKeysFor(vt, null)]).toEqual([]);
    expect([...rowKeysFor(temp, 87.5)]).toEqual(["v255"]);
    expect([...rowKeysFor(bits, 0b0111)]).toEqual(["b0", "b1", "b2"]);
  });

  it("caches per catalog model and rebuilds for a new one", () => {
    const a = valueTableOf(services, key("Gear"));
    expect(valueTableOf(services, key("Gear"))).toBe(a);
    const copy = structuredClone(services);
    expect(valueTableOf(copy, key("Gear"))).not.toBe(a);
    expect(valueTableOf(copy, key("Gear"))).toEqual(a);
  });
});
