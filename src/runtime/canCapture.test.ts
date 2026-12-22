import { describe, expect, it } from "vitest";
import {
  buildCaptureSource,
  CAN_LISTEN_NOTE,
  canInterfaceRows,
  canInterfaceSettings,
  type CanInterfaceInfo,
} from "./captureSource";

const can0: CanInterfaceInfo = {
  driver: "socketcan",
  id: "can0",
  up: true,
  virtualBus: false,
  fd: true,
  bitrate: 500_000,
  dataBitrate: 2_000_000,
  listenOnly: true,
};

describe("CAN bus source", () => {
  it("CN-044: the chosen interfaces become the channels of one capture", () => {
    expect(buildCaptureSource("can", { canChannels: ["can0", "vcan0"] })).toEqual({
      kind: "can",
      channels: [{ id: "can0" }, { id: "vcan0" }],
    });
  });

  it("CN-043: the bit rates are shown as the interface has them", () => {
    expect(canInterfaceSettings(can0)).toBe("500 kbit/s · data 2 Mbit/s · FD · listen-only");
    expect(
      canInterfaceSettings({ ...can0, virtualBus: true, bitrate: null, dataBitrate: null, fd: false, listenOnly: false }),
    ).toBe("virtual");
  });

  it("CN-044: a chosen interface that is gone stays listed", () => {
    expect(canInterfaceRows([can0], ["can0", "can1"])).toEqual([
      { id: "can0", info: can0 },
      { id: "can1", info: null },
    ]);
  });

  it("CN-061: the picker says that the system decides whether the adapter acknowledges", () => {
    expect(CAN_LISTEN_NOTE).toContain("system decides whether the adapter acknowledges");
  });
});
