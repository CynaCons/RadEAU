import { describe, expect, it } from "vitest";
import {
  buildCaptureSource,
  CAN_LISTEN_NOTE,
  canInterfaceRows,
  canInterfaceSettings,
  type CanInterfaceInfo, canChannelKey } from "./captureSource";

const can0: CanInterfaceInfo = {
  driver: "socketcan",
  id: "can0",
  up: true,
  virtualBus: false,
  fd: true,
  bitrate: 500_000,
  dataBitrate: 2_000_000,
  listenOnly: true,
  device: null,
  support: "Tested on virtual channels",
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

describe("adapter channels (CN-048)", () => {
  it("cn_048 sends a Kvaser channel with its rates and keeps SocketCAN names as they were", () => {
    const source = buildCaptureSource("can", {
      canChannels: ["can0", "kvaser:1000-0", "kvaser:virtual-1"],
      canRates: { "kvaser:1000-0": { bitrate: 1_000_000, dataBitrate: 4_000_000 } },
    });
    expect(source).toEqual({
      kind: "can",
      channels: [
        { id: "can0" },
        { driver: "kvaser", id: "1000-0", bitrate: 1_000_000, dataBitrate: 4_000_000 },
        { driver: "kvaser", id: "virtual-1", bitrate: 500_000 },
      ],
    });
    expect(canChannelKey("kvaser", "1000-0")).toBe("kvaser:1000-0");
    expect(canChannelKey("socketcan", "can0")).toBe("can0");
  });
});
