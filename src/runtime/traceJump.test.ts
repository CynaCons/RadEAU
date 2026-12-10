import { describe, expect, it } from "vitest";
import { navigationStore } from "../shell/navigationStore";
import { findFrameIndex, missingFrameNote, traceJumpStore } from "./traceJump";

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
