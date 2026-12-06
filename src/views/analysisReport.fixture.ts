/** One AN-008 analysis report with a row in every table, for view tests. */

import type { AnalysisReport } from "../runtime/desktop";

export const fixtureReport: AnalysisReport = {
  source: { kind: "ring" },
  generatedAtMs: new Date("2026-10-13T15:29:04Z").getTime(),
  overview: {
    frames: 4200,
    bytes: 512000,
    durationNs: 5_000_000_000,
    firstNs: 0,
    lastNs: 5_000_000_000,
    protocols: [{ protocol: "SOME/IP", frames: 3000, bytes: 360000, share: 0.714 }],
    endpoints: [
      {
        endpoint: "10.42.0.11",
        kind: "ipv4",
        framesSent: 1400,
        bytesSent: 168000,
        protocols: ["SOME/IP", "SD"],
      },
    ],
    conversations: [
      {
        a: "10.42.0.11",
        b: "10.42.0.21",
        transport: "UDP",
        frames: 1200,
        bytes: 144000,
        firstNs: 1_000_000,
        lastNs: 4_001_000_000,
      },
    ],
  },
  someip: {
    services: [
      {
        service: 0x1101,
        method: 0x8001,
        serviceName: "CameraObjects",
        methodName: "ObjectList",
        counts: {
          request: 0,
          requestNoReturn: 0,
          notification: 151,
          response: 0,
          error: 0,
        },
        senders: [
          {
            sender: "10.42.0.11",
            count: 151,
            period: {
              count: 150,
              meanNs: 33_000_000,
              minNs: 32_900_000,
              maxNs: 33_100_000,
              p50Ns: 33_000_000,
              p99Ns: 33_100_000,
              stddevNs: 50_000,
            },
            gaps: [],
            gapsTotal: 0,
          },
        ],
        latency: {
          count: 0,
          meanNs: 0,
          minNs: 0,
          maxNs: 0,
          p50Ns: 0,
          p99Ns: 0,
          stddevNs: 0,
        },
        unanswered: 0,
        errors: 0,
      },
    ],
  },
  sd: {
    instances: [
      {
        service: 0x1101,
        instance: 1,
        sender: "10.42.0.11",
        offers: 5,
        stopOffers: 0,
        firstNs: 0,
        lastNs: 4_000_000_000,
        period: {
          count: 4,
          meanNs: 1_000_000_000,
          minNs: 1_000_000_000,
          maxNs: 1_000_000_000,
          p50Ns: 1_000_000_000,
          p99Ns: 1_000_000_000,
          stddevNs: 0,
        },
        lastTtl: 3,
        reboots: 0,
      },
    ],
    eventgroups: [],
  },
  ptp: {
    senders: [
      {
        sender: "02:52:41:44:00:01",
        sync: 40,
        followUp: 40,
        pdelayReq: 10,
        pdelayResp: 10,
        announce: 1,
        syncPeriod: {
          count: 39,
          meanNs: 125_000_000,
          minNs: 124_900_000,
          maxNs: 125_100_000,
          p50Ns: 125_000_000,
          p99Ns: 125_100_000,
          stddevNs: 10_000,
        },
        grandmaster: "02:52:41:44:00:01",
      },
    ],
  },
  overflow: { keysDropped: 0 },
};
