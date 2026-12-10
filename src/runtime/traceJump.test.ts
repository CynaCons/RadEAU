import { describe, expect, it } from "vitest";
import { navigationStore } from "../shell/navigationStore";
import { findFrameIndex, missingFrameNote, planJump, traceJumpStore } from "./traceJump";

const rows = (first: number, n: number) => ({ length: n, get: (i: number) => ({ id: first + i }) });

describe("Trace jump to frame (TR-024)", () => {
  it("finds a frame in the middle of 50,000 rows", () => {
    const r = rows(1_000, 50_000);
    expect(findFrameIndex(r, 26_000)).toBe(25_000);
    expect(findFrameIndex(r, 1_000)).toBe(0);
    expect(findFrameIndex(r, 50_999)).toBe(49_999);
    expect(findFrameIndex(r, 999)).toBe(-1);
  });

  it("says why a frame is missing", () => {
    expect(missingFrameNote(5, rows(1_000, 10))).toMatch(/no longer in the Trace.*1000 to 1009/);
    expect(missingFrameNote(5_000, rows(1_000, 10))).toMatch(/another session or file/);
    expect(missingFrameNote(5, rows(0, 0))).toMatch(/holds no frames/);
  });

  it("sends the user to the Trace and numbers every request", () => {
    navigationStore.navigate("protocols");
    traceJumpStore.request(42);
    const a = traceJumpStore.getSnapshot();
    traceJumpStore.request(42);
    const b = traceJumpStore.getSnapshot();
    expect(navigationStore.getSnapshot()).toBe("trace");
    expect(a?.idx).toBe(42);
    expect(b!.nonce).toBeGreaterThan(a!.nonce);
  });
});

describe("planJump (TR-024 with the Trace file list, TR-025)", () => {
  it("shows a file console's frame in the listed file, numbered from 1", () => {
    expect(planJump({ idx: 41, nonce: 1, file: "/rec/a.pcapng" }, "/rec/a.pcapng")).toEqual({ kind: "file", frame: 42 });
  });
  it("uses the ring when no file is listed", () => {
    expect(planJump({ idx: 7, nonce: 1, file: null }, null)).toEqual({ kind: "ring" });
    expect(planJump({ idx: 7, nonce: 1, file: "/rec/a.pcapng" }, null)).toEqual({ kind: "ring" });
  });
  it("says so when the Trace lists another source", () => {
    const live = planJump({ idx: 7, nonce: 1, file: null }, "/rec/a.pcapng");
    expect(live.kind).toBe("note");
    expect(live.kind === "note" && live.note).toContain("a.pcapng");
    const other = planJump({ idx: 7, nonce: 1, file: "C:\\caps\\b.pcap" }, "/rec/a.pcapng");
    expect(other.kind === "note" && other.note).toContain("b.pcap");
  });
});
