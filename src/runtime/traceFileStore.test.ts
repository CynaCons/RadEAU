// TR-025: Trace file mode store — pages, placeholders, whole-file filters.
import { describe, expect, it, vi } from "vitest";
import type { FilePage, FileFilter } from "./desktop";
import type { FrameBatchRaw } from "./frameModel";
import { FILE_PAGE_ROWS, FILE_WINDOW_ROWS, TraceFileStore, toFileFilter } from "./traceFileStore";
import { EMPTY_FILTER } from "./traceFilter";

vi.mock("./desktop", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./desktop")>()),
  onReplayOpened: () => () => {},
}));

function batch(numbers: number[]): FrameBatchRaw {
  const n = numbers.length;
  const fill = <T,>(v: T) => Array.from({ length: n }, () => v);
  return {
    seq: 0,
    i: numbers,
    t: numbers.map((x) => x / 1000),
    d: fill(1),
    s: fill(0),
    p: fill(0),
    sv: fill(0x1104),
    m: fill(0x8001),
    ty: fill(2),
    se: fill(1),
    l: fill(100),
    pb: fill([]),
    sa: fill(0),
    da: fill(0),
    sm: fill(0),
    vl: fill(-1),
    po: fill(42),
  };
}

const INFO = {
  path: "/tmp/x.pcapng",
  frames: 1_000,
  firstTsNs: 1_700_000_000_000_000_000,
  lastTsNs: 0,
  durationNs: 0,
  interfaces: ["any"],
  comment: null,
  cut: false,
};

function fakeReader(total: number, matches?: number[]) {
  const calls: { start: number; count: number; filter: FileFilter | null }[] = [];
  const read = (q: { path: string; start: number; count: number; filter: FileFilter | null }) => {
    calls.push(q);
    const listed = q.filter && matches ? matches : Array.from({ length: total }, (_, k) => k + 1);
    const slice = listed.slice(q.start, q.start + q.count);
    const page: FilePage = {
      path: q.path,
      frames: total,
      total: listed.length,
      start: q.start,
      batch: batch(slice),
      endpoints: [{ name: "Fusion", ip: "10.0.0.1" }],
      firstTsNs: 0,
    };
    return Promise.resolve(page);
  };
  return { read, calls };
}

const flush = () => new Promise((r) => setTimeout(r, 0));

describe("traceFileStore (TR-025)", () => {
  it("lists every frame numbered from 1, reading pages on demand", async () => {
    const { read, calls } = fakeReader(1_000);
    const store = new TraceFileStore(read, false);
    store.open(INFO);
    expect(store.getSnapshot().path).toBe(INFO.path);
    await flush();
    let rows = store.rows();
    expect(rows.length).toBe(1_000);
    expect(rows.get(0).id).toBe(1);
    expect(rows.get(0).source).toBe("Fusion");
    // A row of an unread page is a placeholder and asks for its page once.
    expect(rows.get(650).name).toBe("reading…");
    rows.get(651);
    expect(calls.filter((c) => c.start === 3 * FILE_PAGE_ROWS)).toHaveLength(1);
    await flush();
    rows = store.rows();
    expect(rows.get(650).id).toBe(651);
    expect(store.getSnapshot().version).toBeGreaterThan(1);
  });

  it("runs the column filters in the core and lists its matches", async () => {
    const { read, calls } = fakeReader(1_000, [3, 40, 999]);
    const store = new TraceFileStore(read, false);
    store.open(INFO);
    await flush();
    store.setFilter({ ...EMPTY_FILTER, protocols: new Set([1]) });
    expect(store.getSnapshot().filtering).toBe(true);
    await flush();
    const rows = store.rows();
    expect(rows.length).toBe(3);
    expect([0, 1, 2].map((k) => rows.get(k).id)).toEqual([3, 40, 999]);
    expect(calls[calls.length - 1]!.filter).toEqual({
      services: null,
      names: null,
      protocols: [1],
      dirs: null,
      expr: null,
    });
    // The same filter again reads nothing new.
    const before = calls.length;
    store.setFilter({ ...EMPTY_FILTER, protocols: new Set([1]) });
    expect(calls.length).toBe(before);
    // TR-027: the expression goes to the core with the columns, and a new
    // expression is a new whole-file pass.
    store.setFilter({ ...EMPTY_FILTER, protocols: new Set([1]), expr: "len > 60" });
    expect(store.getSnapshot().filtering).toBe(true);
    expect(store.getSnapshot().filterProgress).toBeNull();
    await flush();
    expect(calls[calls.length - 1]!.filter).toMatchObject({ protocols: [1], expr: "len > 60" });
  });

  it("goes back to the ring and returns to the file", async () => {
    const { read } = fakeReader(10);
    const store = new TraceFileStore(read, false);
    store.open({ ...INFO, frames: 10 });
    store.close();
    expect(store.getSnapshot().path).toBeNull();
    expect(store.getSnapshot().lastPath).toBe(INFO.path);
    store.reopen();
    expect(store.getSnapshot().path).toBe(INFO.path);
  });

  it("drops pages of a file that is no longer listed", async () => {
    const { read } = fakeReader(10);
    const store = new TraceFileStore(read, false);
    store.open({ ...INFO, frames: 10 });
    store.close();
    await flush();
    expect(store.getSnapshot().version).toBe(2);
  });

  it("lists a file longer than a window in windows; Go to No. finds its window (TR-026)", async () => {
    const { read, calls } = fakeReader(1_200_000);
    const store = new TraceFileStore(read, false);
    store.open({ ...INFO, frames: 1_200_000 });
    await flush();
    expect(store.rows().length).toBe(FILE_WINDOW_ROWS);
    expect(store.goToFrame(1_100_000)).toBe(true);
    const snap = store.getSnapshot();
    expect(snap.windowStart).toBe(1_000_000);
    expect(snap.jump?.index).toBe(99_999);
    expect(store.rows().length).toBe(200_000);
    store.rows().get(99_999);
    await flush();
    expect(store.rows().get(99_999).id).toBe(1_100_000);
    expect(calls.some((c) => c.start === 1_099_800)).toBe(true);
    expect(store.goToFrame(1_300_000)).toBe(false);
    store.setWindow(0);
    expect(store.getSnapshot().windowStart).toBe(0);
  });

  it("maps no filter to null", () => {
    expect(toFileFilter(EMPTY_FILTER)).toBeNull();
    expect(toFileFilter({ ...EMPTY_FILTER, dirs: new Set(["tx"]) })?.dirs).toEqual(["tx"]);
  });
});
