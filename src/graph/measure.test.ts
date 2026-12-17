import { describe, expect, it } from "vitest";
import { formatDelta, formatTime, formatValue, measureReadout, MeasureStore } from "./measure";

// Two signals on one shared axis, zero-order held like the series store:
// a is captured at rows 0, 2, 4; b at rows 1, 3.
const x = [10.0, 10.01, 10.02, 10.03, 10.04];
const a = [1, 1, 3, 3, 7];
const b = [NaN, 20, 20, 25, 25];

describe("measurement cursors (GR-015)", () => {
  it("sets cursor 1 on press, cursor 2 on drag, and clears both", () => {
    const store = new MeasureStore();
    let calls = 0;
    store.subscribe(() => calls++);
    store.set(10.01, null);
    expect(store.getSnapshot()).toEqual({ t1: 10.01, t2: null });
    store.set(10.01, 10.04);
    store.set(10.01, 10.04); // unchanged: no notification
    expect(store.getSnapshot()).toEqual({ t1: 10.01, t2: 10.04 });
    store.clear();
    expect(store.getSnapshot()).toEqual({ t1: null, t2: null });
    expect(calls).toBe(3);
  });

  it("snaps both cursors to the nearest row of the shared axis", () => {
    const r = measureReadout(x, x.length, [a], { t1: 10.0049, t2: 10.0351 });
    expect(r?.i1).toBe(0);
    expect(r?.i2).toBe(4);
    expect(r?.t1).toBe(10.0);
    expect(r?.t2).toBe(10.04);
  });
});

describe("measurement readout (GR-016)", () => {
  it("gives the time difference and each signal's value at both cursors", () => {
    const r = measureReadout(x, x.length, [a, b], { t1: 10.01, t2: 10.04 });
    expect(r?.dt).toBeCloseTo(0.03, 12);
    // At row 1, a holds its row-0 value (its latest frame at or before t1).
    expect(r?.values[0]).toEqual({ v1: 1, v2: 7, dv: 6 });
    expect(r?.values[1]).toEqual({ v1: 20, v2: 25, dv: 5 });
  });

  it("shows a signal with no sample yet as missing, and one cursor without a difference", () => {
    const r = measureReadout(x, x.length, [b], { t1: 10.0, t2: null });
    expect(r?.t2).toBeNull();
    expect(r?.dt).toBeNull();
    expect(r?.values[0]).toEqual({ v1: null, v2: null, dv: null });
  });

  it("is empty without a cursor or without data", () => {
    expect(measureReadout(x, x.length, [a], { t1: null, t2: null })).toBeNull();
    expect(measureReadout([], 0, [a], { t1: 1, t2: 2 })).toBeNull();
  });

  it("formats differences in µs, ms or s and values without float noise", () => {
    expect(formatDelta(0.03)).toBe("+30.000 ms");
    expect(formatDelta(-0.0000125)).toBe("−12.500 µs");
    expect(formatDelta(2.5)).toBe("+2.500000 s");
    expect(formatValue(0.1 + 0.2)).toBe("0.3");
    expect(formatValue(5, true)).toBe("+5");
    expect(formatValue(null)).toBe("—");
  });

  it("ZM-004: times and differences keep nanosecond digits when they have them", () => {
    expect(formatTime(12.345678)).toBe("12.345678 s");
    expect(formatTime(12.3456781)).toBe("12.3456781 s");
    expect(formatTime(12.345678125)).toBe("12.345678125 s");
    expect(formatTime(-0)).toBe("0.000000 s");
    expect(formatDelta(2.5e-7)).toBe("+250 ns");
    expect(formatDelta(1.25e-6)).toBe("+1.250 µs");
  });
});
