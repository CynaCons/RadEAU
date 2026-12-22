import { describe, expect, it } from "vitest";
import { CAN_SOURCE_BASE } from "./canServices";
import { catalogStore } from "./catalogStore";
import type { CatalogModel } from "./desktop";
import { renameCanRow, setCanNames, type TraceFrame } from "./frameModel";
import { PROTO_CAN } from "./wireCodes";

const signal = {
  name: "Speed",
  byteOffset: 0,
  byteLen: 2,
  base: "u16",
  factor: 1,
  offset: 0,
  unit: "km/h",
};

const model: CatalogModel = {
  loaded: true,
  source: "vehicle.arxml",
  services: [],
  databases: [
    {
      id: 1,
      name: "chassis",
      source: "chassis.dbc",
      channels: [2],
      messages: [{ frame: 0x123, name: "WheelSpeeds", length: 8, signals: [signal] }],
    },
    {
      id: 2,
      name: "body",
      source: "body.dbc",
      channels: null,
      messages: [
        { frame: 0x123, name: "DoorState", length: 8, signals: [] },
        { frame: 0x8000_0000 + 0x18fef100, name: "Cruise", length: 8, signals: [] },
      ],
    },
  ],
};

const row = (ch: number, sv: number, m: number): TraceFrame =>
  ({ proto: PROTO_CAN, ch, sv, m, ty: 0, name: "" }) as TraceFrame;

describe("CAN databases in the UI", () => {
  it("cn_030 each database is a group of messages beside the ARXML services", () => {
    catalogStore.applyModelForTest(model);
    const { services } = catalogStore.getSnapshot();
    expect(services.map((s) => [s.serviceId, s.name])).toEqual([
      [CAN_SOURCE_BASE + 1, "chassis"],
      [CAN_SOURCE_BASE + 2, "body"],
    ]);
    expect(services[0]!.events[0]).toEqual({
      eventId: 0x123,
      name: "WheelSpeeds",
      signals: [signal],
    });
  });

  it("cn_024 the first database that applies to the channel names a row", () => {
    catalogStore.applyModelForTest(model);
    expect(renameCanRow(row(2, 0, 0x123)).name).toBe("WheelSpeeds");
    expect(renameCanRow(row(1, 0, 0x123)).name).toBe("DoorState");
    // A 29-bit identifier: `sv` bit 15 marks it (wireCodes CAN_SV_EXTENDED).
    expect(renameCanRow(row(1, 0x8000 | 0x18fe, 0xf100)).name).toBe("Cruise");
    setCanNames([]);
    expect(renameCanRow(row(2, 0, 0x123)).name).toBe("");
  });
});
