// DM-004: files dropped on the window open by kind; drags inside the app pass.
import { beforeEach, describe, expect, it, vi } from "vitest";

const h = vi.hoisted(() => ({
  calls: [] as string[],
  importOk: true,
  running: false,
}));

vi.mock("./desktop", () => ({
  droppedFileSave: vi.fn(async (f: File) => {
    h.calls.push(`save:${f.name}`);
    return `/data/dropped/${f.name}`;
  }),
}));
vi.mock("./catalogStore", () => ({
  catalogStore: {
    importPath: vi.fn(async (p: string) => {
      h.calls.push(`import:${p}`);
      return h.importOk;
    }),
    getSnapshot: () => ({ lastError: "no services found" }),
  },
}));
vi.mock("./replayStore", () => ({
  replayStore: { open: vi.fn(async (p: string) => h.calls.push(`open:${p}`)) },
}));
vi.mock("./sessionStore", () => ({
  sessionStore: {
    getSnapshot: () => ({ running: h.running }),
    stop: vi.fn(async () => h.calls.push("stop")),
  },
}));
vi.mock("../shell/navigationStore", () => ({
  navigationStore: { navigate: (v: string) => h.calls.push(`view:${v}`) },
}));

import { baseName, dragHasFiles, dropKind, openDroppedFiles, openDroppedPaths } from "./fileDrop";

const file = (name: string) => new File(["x"], name);

beforeEach(() => {
  h.calls = [];
  h.importOk = true;
  h.running = false;
});

describe("dropKind", () => {
  it("CN-007: CAN logs, also gzip-compressed, open like captures", () => {
    for (const name of ["a.asc", "b.BLF", "candump.log", "a.asc.gz"]) {
      expect(dropKind(name)).toBe("capture");
    }
    expect(dropKind("a.txt")).toBeNull();
  });

  it("dm_004 knows captures and network descriptions by name", () => {
    for (const n of ["a.pcap", "B.PCAPNG", "c.cap", "d.pcapng.gz", "e.pcap.gz"]) {
      expect(dropKind(n)).toBe("capture");
    }
    expect(dropKind("system.arxml")).toBe("arxml");
    expect(dropKind("notes.txt")).toBeNull();
    expect(dropKind("archive.gz")).toBeNull();
  });

  it("dm_004 reacts to file drags only, not to signals dragged in the app", () => {
    expect(dragHasFiles(["Files"])).toBe(true);
    expect(dragHasFiles(["application/x-radeau-signal", "text/plain"])).toBe(false);
    expect(dragHasFiles(null)).toBe(false);
  });
});

describe("openDroppedFiles", () => {
  it("dm_004 imports the ARXML before opening the capture in the Trace", async () => {
    h.running = true;
    const out = await openDroppedFiles([file("trace.pcapng"), file("net.arxml")]);
    expect(h.calls).toEqual([
      "save:net.arxml",
      "import:/data/dropped/net.arxml",
      "save:trace.pcapng",
      "stop",
      "open:/data/dropped/trace.pcapng",
      "view:trace",
    ]);
    expect(out).toEqual({ ok: true, message: "net.arxml is the network description · trace.pcapng opened" });
  });

  it("dm_004 names files it cannot open and import errors", async () => {
    expect(await openDroppedFiles([file("notes.txt")])).toEqual({
      ok: false,
      message: "notes.txt: drop a .pcap, .pcapng, .arxml or .dbc file",
    });
    h.importOk = false;
    const out = await openDroppedFiles([file("bad.arxml"), file("t.pcap")]);
    expect(out).toEqual({ ok: false, message: "bad.arxml: no services found" });
    expect(h.calls).not.toContain("open:/data/dropped/t.pcap");
  });

  it("dm_004 opens native drops (Linux) from their own paths, with no copy", async () => {
    expect(baseName("C:\\caps\\run 1.pcapng")).toBe("run 1.pcapng");
    const out = await openDroppedPaths(["/home/u/caps/run.pcap"]);
    expect(h.calls).toEqual(["open:/home/u/caps/run.pcap", "view:trace"]);
    expect(out).toEqual({ ok: true, message: "run.pcap opened" });
  });
});

describe("dropKind: CAN database", () => {
  it("cn_020 a dropped .dbc is a CAN database", () => {
    expect(dropKind("chassis.DBC")).toBe("dbc");
  });
});
