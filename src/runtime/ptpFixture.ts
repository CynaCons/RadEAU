/**
 * NV-003: a PTP snapshot as the core reports it a few seconds into a
 * simulator session with a clock_step on the lidar, for the PTP page tests.
 */
import type { PtpClockRow, PtpSnapshot } from "./desktop";

const SWITCH = "02:52:41:ff:fe:44:ff:01";

function clock(over: Partial<PtpClockRow> & Pick<PtpClockRow, "identity" | "name">): PtpClockRow {
  return {
    mac: "02:52:41:44:00:00",
    role: "endStation",
    ports: [1],
    state: "synced",
    offsetNs: 3,
    ratePpm: 0.01,
    pathDelayNs: 500,
    lastS: 9.3,
    measurements: 9,
    upstream: null,
    series: { tS: [], offsetNs: [], ratePpm: [] },
    ...over,
  };
}

export const PTP_SNAPSHOT: PtpSnapshot = {
  source: "ring",
  path: null,
  live: true,
  nowS: 10,
  domain: 0,
  grandmaster: {
    identity: "02:52:41:ff:fe:44:00:05",
    mac: "02:52:41:44:00:05",
    name: "fusion",
    priority1: 246,
    priority2: 248,
    clockClass: 248,
    clockAccuracy: 254,
    timeSource: 160,
    stepsRemoved: 0,
    currentUtcOffset: 37,
    syncs: 81,
    announces: 10,
    syncIntervalMs: 125,
    lastSyncS: 10,
  },
  clocks: [
    clock({
      identity: "02:52:41:ff:fe:44:00:03",
      name: "lidar",
      state: "converging",
      offsetNs: 412_000,
      ratePpm: -88.5,
      upstream: { identity: SWITCH, port: 3 },
      series: { tS: [8.34, 9.34], offsetNs: [480_000, 412_000], ratePpm: [null, -88.5] },
    }),
    clock({
      identity: "02:52:41:ff:fe:44:00:01",
      name: "camera",
      upstream: { identity: SWITCH, port: 1 },
      series: { tS: [8.3, 9.3], offsetNs: [4, -2], ratePpm: [null, 0.02] },
    }),
    clock({
      identity: "02:52:41:ff:fe:44:00:05",
      name: "fusion",
      role: "grandmaster",
      state: "grandmaster",
      offsetNs: 0,
      upstream: { identity: SWITCH, port: 5 },
      series: { tS: [9.38], offsetNs: [0], ratePpm: [null] },
    }),
    clock({ identity: SWITCH, name: "RadEAU-Switch", role: "bridge", state: "bridge", ports: [1, 2, 3, 4, 5], offsetNs: null }),
    clock({ identity: "02:52:41:ff:fe:44:00:99", name: null, mac: "02:52:41:44:00:99", state: "measuring", offsetNs: null }),
  ],
  links: [],
  messages: { sync: 81, followUp: 80, pdelayReq: 100, pdelayResp: 100, pdelayRespFollowUp: 100, announce: 10, other: 0 },
  droppedKeys: 0,
};
