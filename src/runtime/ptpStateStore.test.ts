// NV-003: the PTP page's sync tree rows, chart blocks and number formats.
import { describe, expect, it } from "vitest";
import { PTP_SNAPSHOT } from "./ptpFixture";
import { chartedClocks, formatOffsetNs, formatPpm, ptpCaption, ptpChartBlock, ptpTone, ptpTreeRows } from "./ptpStateStore";

describe("PTP sync tree (NV-003)", () => {
  it("puts the grandmaster at the root, the bridge under it and the end stations by port", () => {
    const rows = ptpTreeRows(PTP_SNAPSHOT);
    expect(rows.map((r) => [r.clock.name ?? r.clock.mac, r.depth, r.via])).toEqual([
      ["fusion", 0, null],
      ["RadEAU-Switch", 1, "GM on port 5"],
      ["camera", 2, "port 1"],
      ["lidar", 2, "port 3"],
      ["02:52:41:44:00:99", 0, null],
    ]);
    expect(rows[0]?.testId).toBe("ptp-clock-fusion");
  });

  it("charts only measured clocks, interpolating between each clock's own samples", () => {
    const charted = chartedClocks(PTP_SNAPSHOT);
    expect(charted.map((c) => c.name)).toEqual(["fusion", "camera", "lidar"]);
    const block = ptpChartBlock(charted, "offset", 10, 120);
    expect(Array.from(block.x)).toEqual([8.3, 8.34, 9.3, 9.34, 9.38]);
    // lidar (index 2): its own samples marked, µs, NaN before its first.
    const lidar = block.ys[2] as Float64Array;
    expect(Number.isNaN(lidar[0])).toBe(true);
    expect(lidar[1]).toBeCloseTo(480);
    expect(lidar[2]).toBeCloseTo(480 - 68 * 0.96);
    expect(lidar[3]).toBeCloseTo(412);
    expect(Number.isNaN(lidar[4])).toBe(true);
    expect(Array.from(block.marks[2] as Uint8Array)).toEqual([0, 1, 0, 1, 0]);
    expect(block.xRange).toEqual({ min: 0, max: 10 });
    const rate = ptpChartBlock(charted, "rate", 10, 30);
    expect((rate.ys[2] as Float64Array)[3]).toBeCloseTo(-88.5);
    expect(Number.isNaN((rate.ys[2] as Float64Array)[1])).toBe(true);
  });

  it("windows the x range to the last N seconds", () => {
    const block = ptpChartBlock(chartedClocks(PTP_SNAPSHOT), "offset", 100, 30);
    expect(block.length).toBe(0);
    expect(block.xRange).toBeNull();
    const kept = ptpChartBlock(chartedClocks(PTP_SNAPSHOT), "offset", 30, 21);
    expect(kept.xRange).toEqual({ min: 9, max: 30 });
    // Samples up to 2 s before the window stay, so lines enter it from the left.
    expect(Array.from(kept.x)).toEqual([8.3, 8.34, 9.3, 9.34, 9.38]);
    expect(ptpChartBlock(chartedClocks(PTP_SNAPSHOT), "offset", 30, 19).length).toBe(3);
  });

  it("formats offsets, rates, tones and the caption", () => {
    expect(formatOffsetNs(3.4)).toBe("+3 ns");
    expect(formatOffsetNs(-412_000)).toBe("−412.0 µs");
    expect(formatOffsetNs(12_500_000)).toBe("+12.50 ms");
    expect(formatOffsetNs(null)).toBe("—");
    expect(formatPpm(-88.5)).toBe("−88.500 ppm");
    expect(ptpTone("synced")).toBe("ok");
    expect(ptpTone("converging")).toBe("pending");
    expect(ptpTone("silent")).toBe("fault");
    expect(ptpCaption(PTP_SNAPSHOT)).toBe(
      "grandmaster fusion · 1 of 3 end stations within ±5 µs · Sync every 125.0 ms · domain 0 · at 10.000 s",
    );
  });
});
