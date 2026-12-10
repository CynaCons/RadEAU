// DG-052: the DoIP console's rows, filters and wording.
import { describe, expect, it } from "vitest";
import {
  EMPTY_CONSOLE_FILTER,
  consoleRowView,
  countersNote,
  ecusSeen,
  matchesFilter,
  mergeRows,
  sourceText,
  transferText,
  type ConsoleRow,
  type ConsoleTransfer,
} from "./doipConsole";

const row = (seq: number, extra: Partial<ConsoleRow> = {}): ConsoleRow => ({
  seq,
  kind: "request",
  tNs: 2_500_000_000,
  conn: "10.0.0.1:50000 → 10.0.0.2:13400",
  transport: "tcp",
  tester: 0x0e80,
  target: 0x1001,
  functional: false,
  sid: 0x22,
  service: "VIN_Read",
  requestHex: "22 F1 90",
  requestLen: 3,
  outcome: "positive",
  pendings: 0,
  latencyMs: 4.25,
  open: false,
  messages: [],
  rev: seq,
  ...extra,
});

describe("DoIP console (DG-052)", () => {
  it("replaces a changed row in place and keeps seq order", () => {
    const a = [row(1, { outcome: "pending", open: true }), row(2)];
    const b = mergeRows(a, [row(1, { rev: 5 }), row(3)]);
    expect(b.map((r) => r.seq)).toEqual([1, 2, 3]);
    expect(b[0]!.outcome).toBe("positive");
  });

  it("words a row: NRC, functional responders, pending count", () => {
    expect(consoleRowView(row(1))).toMatchObject({
      time: "2.500000",
      tester: "0x0E80",
      ecu: "0x1001",
      service: "VIN_Read",
      outcome: "positive",
      tone: "success",
      latency: "4.250 ms",
    });
    const neg = consoleRowView(row(2, { outcome: "negative", nrc: 0x33, nrcName: "securityAccessDenied", pendings: 2 }));
    expect(neg.outcome).toBe("NRC 0x33 securityAccessDenied");
    expect(neg.tone).toBe("error");
    expect(neg.pendings).toBe("2");
    const fn = consoleRowView(row(3, { target: 0xe400, functional: true, responders: [0x1001, 0x1002] }));
    expect(fn.ecu).toBe("0xE400");
    expect(fn.responders).toBe("→ 0x1001, 0x1002");
    expect(fn.outcome).toBe("positive (2 ECUs)");
    const long = consoleRowView(row(4, { requestHex: Array(40).fill("AA").join(" "), requestLen: 300 }));
    expect(long.request).toMatch(/… \(300 bytes\)$/);
  });

  it("filters by ECU (target or responder), outcome, words and events", () => {
    const rows = [
      row(1),
      row(2, { outcome: "negative", nrc: 0x31, nrcName: "requestOutOfRange", target: 0x1002 }),
      row(3, { outcome: "noResponse", open: false }),
      (({ outcome: _o, ...r }) => r)(row(4, { kind: "event", event: "Routing activation response 0x10" })),
      row(5, { functional: true, target: 0xe400, responders: [0x1003] }),
    ];
    const keep = (f: Partial<typeof EMPTY_CONSOLE_FILTER>) =>
      rows.filter((r) => matchesFilter(r, { ...EMPTY_CONSOLE_FILTER, ...f })).map((r) => r.seq);
    expect(keep({})).toEqual([1, 2, 3, 5]);
    expect(keep({ events: true })).toEqual([1, 2, 3, 4, 5]);
    expect(keep({ ecu: "0x1003" })).toEqual([5]);
    expect(keep({ outcome: "problems" })).toEqual([2, 3]);
    expect(keep({ text: "outofrange 0x1002" })).toEqual([2]);
    expect(ecusSeen(rows)).toEqual(["0x1001", "0x1002", "0x1003", "0xE400"]);
  });

  it("says where the rows come from and what was lost", () => {
    const base = { rows: [], counters: null, error: null };
    expect(sourceText({ ...base, source: { kind: "ring", running: true }, progress: null })).toBe("from the running capture");
    expect(
      sourceText({
        ...base,
        source: { kind: "file", path: "/x/bench.pcapng" },
        progress: { frames: 10, bytes: 50, totalBytes: 200, done: false, error: null },
      }),
    ).toBe("from bench.pcapng, reading 25%");
    expect(
      countersNote({ frames: 1, doipFrames: 1, messages: 1, gaps: 2, resyncs: 0, retransmittedBytes: 0, evictedConns: 0, droppedRows: 0, unmatched: 1 }),
    ).toBe("2 TCP gaps skipped · 1 answer without a request");
  });

  it("shows the decoded content of a row and finds it by words (DG-055, DG-057)", () => {
    const r = row(1, { detail: 'VIN = "WVWZZZ1KZ6W000001" · ECUSerialNumber = "SN-0042"' });
    expect(consoleRowView(r).detail).toBe('VIN = "WVWZZZ1KZ6W000001" · ECUSerialNumber = "SN-0042"');
    expect(matchesFilter(r, { ...EMPTY_CONSOLE_FILTER, text: "sn-0042" })).toBe(true);
    expect(consoleRowView(row(2)).detail).toBe("");
  });

  it("words a transfer: blocks, bytes against announced, throughput, counter problems (DG-056)", () => {
    const t: ConsoleTransfer = {
      direction: "download",
      state: "complete",
      dataFormat: 0,
      addressBytes: 4,
      sizeBytes: 4,
      memoryAddress: 0x80000,
      memorySize: 16_384,
      maxBlockLength: 258,
      blocks: 64,
      bytes: 16_384,
      firstCounter: 1,
      lastCounter: 0x40,
      wraps: 0,
      repeats: 0,
      skips: 0,
      sizeMatches: true,
      durationMs: 652,
      bytesPerSecond: 25_128.8,
      messagesNotListed: 0,
    };
    const r = row(1, { sid: 0x34, transfer: t, detail: "0x00080000, 16384 bytes" });
    expect(consoleRowView(r).detail).toBe("download complete · 64 blocks · 16.4 kB of 16.4 kB · 25.1 kB/s");
    expect(
      transferText({ ...t, state: "aborted", blocks: 300, bytes: 2400, memorySize: 2400, wraps: 1, skips: 1, repeats: 2, sizeMatches: false }),
    ).toBe("download aborted · 300 blocks · 2,400 B of 2,400 B · 25.1 kB/s · counter wrapped 1× · counter: 1 skipped, 2 repeated · size differs from announced");
  });
});
