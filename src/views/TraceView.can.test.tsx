// @vitest-environment happy-dom
// CN-010, CN-011, CN-013: how CAN rows and their detail are rendered.
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import { TraceDetailBody } from "../components/TraceDetailPanel";
import type { FrameDetail } from "../runtime/desktop";
import { projectRow, setCanNames, type FrameBatchRaw, type TraceFrame } from "../runtime/frameModel";
import { CAN_SV_EXTENDED, CAN_TY_DATA, CAN_TY_FLAG_BRS, CAN_TY_FLAG_FD, PROTO_CAN } from "../runtime/wireCodes";
import { MemoTraceRowCells, type TraceTableContext } from "./TraceView";

/** Two frames of identifier 0x123 on can1: 11-bit classical, then 29-bit FD. */
function batch(): FrameBatchRaw {
  const two = <T,>(a: T, b: T): T[] => [a, b];
  return {
    seq: 1,
    i: two(0, 1),
    t: two(0.5, 0.51),
    d: two(0, 0),
    s: two(0, 0),
    p: two(PROTO_CAN, PROTO_CAN),
    sv: two(0, CAN_SV_EXTENDED),
    m: two(0x123, 0x123),
    ty: two(CAN_TY_DATA, CAN_TY_DATA | CAN_TY_FLAG_FD | CAN_TY_FLAG_BRS),
    se: two(-1, -1),
    l: two(2, 12),
    pb: two([0xde, 0xad], [0xab, 0xab]),
    sa: two(0, 0),
    da: two(0, 0),
    sm: two(0, 0),
    vl: two(-1, -1),
    po: two(8, 8),
    ch: two(1, 1),
  };
}

function rows(): TraceFrame[] {
  const channels = [{ channel: 1, name: "powertrain" }];
  return [0, 1].map((k) => projectRow(batch(), k, null, new Map(), [], channels));
}

async function cells(f: TraceFrame): Promise<string[]> {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  const row = document.createElement("tr");
  const root = createRoot(row);
  const context = {
    mode: "sequential",
    pinned: new Set<string>(),
    expansion: null,
    timeMode: "relative",
    sessionEpochMs: null,
  } as unknown as TraceTableContext;
  await act(async () => {
    root.render(createElement(MemoTraceRowCells, { f, context }));
  });
  const out = [...row.querySelectorAll("td")].map((td) => td.textContent ?? "");
  act(() => root.unmount());
  return out;
}

afterEach(() => setCanNames([]));

describe("CAN rows in the Trace", () => {
  it("CN-010: shows channel, protocol, identifier, message name, type, length and data", async () => {
    setCanNames([{ channels: null, names: new Map([[0x123, "MotorState"]]) }]);
    const [standard] = rows();
    const text = await cells(standard!);
    for (const want of ["powertrain", "CAN", "0x123", "MotorState", "Data", "2", "DE AD"]) {
      expect(text.map((t) => t.toUpperCase())).toContain(want.toUpperCase());
    }
    const fd = await cells(rows()[1]!);
    expect(fd).toContain("CAN FD");
    expect(fd).toContain("0x00000123");
    expect(fd).toContain("Data · BRS");
  });

  it("CN-011: an 11-bit and a 29-bit identifier of equal value are different rows", () => {
    const [standard, extended] = rows();
    expect(standard!.key).not.toBe(extended!.key);
  });

  it("CN-013: the detail shows the header fields and the signal table", () => {
    const detail: FrameDetail = {
      idx: 1,
      tS: 0.5,
      wireLen: 10,
      origLen: 10,
      payloadOffset: 8,
      layers: [
        {
          protocol: "CAN",
          summary: "0x123, 2 bytes",
          fields: [{ name: "Identifier", value: "0x123 (11-bit)", offset: 0, len: 4 }],
        },
      ],
      bytes: "0000012302000000dead",
      decoded: [{ name: "MotorSpeed", rawHex: "DEAD", rawDec: "57005", scaled: 5700.5, unit: "rpm" }],
    };
    const html = renderToStaticMarkup(<TraceDetailBody idx={1} state={{ status: "ready", detail }} />);
    expect(html).toContain("0x123, 2 bytes");
    expect(html).toContain("MotorSpeed");
    expect(html).toContain("rpm");
  });
});
