import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import type { FrameDetail } from "../runtime/desktop";
import { TraceDetailBody } from "./TraceDetailPanel";

const SOMEIP_DETAIL: FrameDetail = {
  idx: 42,
  tS: 1.25,
  wireLen: 60,
  origLen: 60,
  payloadOffset: 42,
  layers: [
    {
      protocol: "Ethernet II",
      summary: "Src: aa:bb:cc:dd:ee:ff, Dst: 11:22:33:44:55:66",
      fields: [
        { name: "Destination", value: "11:22:33:44:55:66", offset: 0, len: 6 },
        { name: "Source", value: "aa:bb:cc:dd:ee:ff", offset: 6, len: 6 },
        { name: "Type", value: "IPv4 (0x0800)", offset: 12, len: 2 },
      ],
    },
    {
      protocol: "Internet Protocol Version 4",
      summary: "Src: 10.42.0.11, Dst: 10.42.0.1",
      fields: [
        { name: "Version", value: "4", offset: 14, len: 1 },
        { name: "Source Address", value: "10.42.0.11", offset: 26, len: 4 },
      ],
    },
    {
      protocol: "User Datagram Protocol",
      summary: "Src Port: 30509, Dst Port: 30490",
      fields: [{ name: "Source Port", value: "30509", offset: 34, len: 2 }],
    },
    {
      protocol: "SOME/IP",
      summary: "Service 0x1101 Method 0x8001",
      fields: [
        { name: "Service ID", value: "0x1101", offset: 42, len: 2 },
        { name: "Method ID", value: "0x8001", offset: 44, len: 2 },
      ],
    },
  ],
  bytes: `${"00".repeat(42)}${"A1".repeat(16)}${"B2".repeat(2)}`,
  decoded: null,
};

const MALFORMED_DETAIL: FrameDetail = {
  ...SOMEIP_DETAIL,
  idx: 7,
  layers: [
    ...SOMEIP_DETAIL.layers.slice(0, 2),
    {
      protocol: "User Datagram Protocol",
      summary: "malformed: truncated UDP length",
      fields: [{ name: "Length", value: "4", offset: 38, len: 2 }],
    },
  ],
};

const DECODED_DETAIL: FrameDetail = {
  ...SOMEIP_DETAIL,
  decoded: [
    { name: "FrameCounter", rawHex: "000A", rawDec: "10", scaled: 10, unit: "" },
    { name: "VehicleSpeed", rawHex: "04D2", rawDec: "1234", scaled: 12.34, unit: "m/s" },
    { name: "ExposureTime", rawHex: "0064", rawDec: "100", scaled: 1.0, unit: "ms" },
  ],
};

const LABELLED_DETAIL: FrameDetail = {
  ...SOMEIP_DETAIL,
  decoded: [
    { name: "GearPosition", rawHex: "03", rawDec: "3", scaled: 3, unit: "", label: "Drive" },
    { name: "VehicleSpeed", rawHex: "04D2", rawDec: "1234", scaled: 12.34, unit: "m/s", label: null },
  ],
};

describe("TraceDetailBody", () => {
  // TR-019: an opened row shows each protocol layer as one collapsed line.
  it("TR-019 opens every protocol layer collapsed to one line by default", () => {
    const html = renderToStaticMarkup(
      <TraceDetailBody idx={42} state={{ status: "ready", detail: SOMEIP_DETAIL }} />,
    );
    for (const n of [0, 1, 2, 3]) {
      expect(html).toContain(`data-testid="trace-detail-layer-${n}"`);
      expect(html).toContain(`data-testid="trace-detail-layer-summary-${n}"`);
    }
    expect(html).toContain('aria-expanded="false"');
    expect(html).not.toContain('aria-expanded="true"');
    expect(html).not.toContain('data-testid="trace-detail-field-');
    // Summaries stay readable on the collapsed line.
    expect(html).toContain("Src Port: 30509, Dst Port: 30490");
  });

  it("TR-019 opens only the layer the user expanded", () => {
    const html = renderToStaticMarkup(
      <TraceDetailBody
        idx={42}
        expandedLayers={new Set([3])}
        state={{ status: "ready", detail: SOMEIP_DETAIL }}
      />,
    );
    expect(html).toContain('data-testid="trace-detail-field-3-0"');
    expect(html).not.toContain('data-testid="trace-detail-field-0-0"');
  });

  it("TR-019 keeps decoded signals open with the value-table label beside the value", () => {
    const html = renderToStaticMarkup(
      <TraceDetailBody idx={42} state={{ status: "ready", detail: LABELLED_DETAIL }} />,
    );
    expect(html).toContain('data-testid="trace-decoded-42"');
    expect(html).toContain('data-testid="trace-decoded-row-0"');
    expect(html).toContain('data-testid="trace-decoded-label-0"');
    expect(html).toContain("Drive");
    expect(html).not.toContain('data-testid="trace-decoded-label-1"');
    const scaled = html.indexOf('data-testid="trace-decoded-scaled-0"');
    expect(html.indexOf("Drive")).toBeGreaterThan(scaled);
  });

  it("renders layers in wire order with field extents when opened", () => {
    const html = renderToStaticMarkup(
      <TraceDetailBody
        idx={42}
        expandedLayers={new Set([0, 1, 2, 3])}
        state={{ status: "ready", detail: SOMEIP_DETAIL }}
      />,
    );
    expect(html).toContain('data-testid="trace-detail-42"');
    expect(html).toContain('data-testid="trace-detail-layer-0"');
    expect(html).toContain('data-testid="trace-detail-layer-3"');
    expect(html).toContain("Ethernet II");
    expect(html).toContain("SOME/IP");
    // Field rows: name + mono value + offset:len hint
    expect(html).toContain("Destination");
    expect(html).toContain("0:6");
    expect(html).toContain('data-testid="trace-detail-field-extent-0-0"');
    // Layer order: Ethernet before SOME/IP in the markup
    expect(html.indexOf("Ethernet II")).toBeLessThan(html.indexOf("SOME/IP"));
  });

  it("renders hex dump at 16 bytes/row with 4-digit offsets", () => {
    const html = renderToStaticMarkup(
      <TraceDetailBody idx={42} state={{ status: "ready", detail: SOMEIP_DETAIL }} />,
    );
    expect(html).toContain('data-testid="trace-detail-payload"');
    expect(html).toContain('data-testid="trace-detail-hex-002A"');
    expect(html).toContain("002A");
    expect(html).toContain("003A");
  });

  it("omits Payload when payloadOffset == wireLen", () => {
    const detail: FrameDetail = { ...SOMEIP_DETAIL, payloadOffset: 60, wireLen: 60 };
    const html = renderToStaticMarkup(
      <TraceDetailBody idx={1} state={{ status: "ready", detail }} />,
    );
    expect(html).not.toContain('data-testid="trace-detail-payload"');
  });

  it("styles malformed layer summaries with the error token", () => {
    const html = renderToStaticMarkup(
      <TraceDetailBody idx={7} state={{ status: "ready", detail: MALFORMED_DETAIL }} />,
    );
    expect(html).toContain("malformed: truncated UDP length");
    expect(html).toContain("var(--error)");
    expect(html).toContain('data-testid="trace-detail-layer-summary-2"');
  });

  it("shows captured #idx on the first layer in Fixed mode", () => {
    const html = renderToStaticMarkup(
      <TraceDetailBody
        idx={42}
        showCapturedIdx
        state={{ status: "ready", detail: SOMEIP_DETAIL }}
      />,
    );
    expect(html).toContain('data-testid="trace-detail-captured-idx"');
    expect(html).toContain("#42");
  });

  it("renders honest empty states for evicted / unknown / browser", () => {
    for (const message of [
      "frame no longer buffered",
      "unknown frame",
      "frame dissection is desktop-only",
    ] as const) {
      const html = renderToStaticMarkup(
        <TraceDetailBody idx={3} state={{ status: "error", message }} />,
      );
      expect(html).toContain('data-testid="trace-detail-3"');
      expect(html).toContain('data-testid="trace-detail-empty"');
      expect(html).toContain(message);
      expect(html).not.toContain("Ethernet II");
    }
  });

  it("renders a loading progress row", () => {
    const html = renderToStaticMarkup(
      <TraceDetailBody idx={9} state={{ status: "loading" }} />,
    );
    expect(html).toContain('data-testid="trace-detail-loading"');
  });

  it("renders the decoded five-column table above the hex dump", () => {
    const html = renderToStaticMarkup(
      <TraceDetailBody idx={42} state={{ status: "ready", detail: DECODED_DETAIL }} />,
    );
    expect(html).toContain('data-testid="trace-decoded-42"');
    expect(html).toContain("Name");
    expect(html).toContain("Raw hex");
    expect(html).toContain("Raw dec");
    expect(html).toContain("Scaled");
    expect(html).toContain("Unit");
    expect(html).toContain("FrameCounter");
    expect(html).toContain("VehicleSpeed");
    expect(html).toContain("12.34");
    expect(html).toContain("m/s");
    // Trailing zeros trimmed on scaled 1.0 → "1"
    expect(html).toContain('data-testid="trace-decoded-scaled-2"');
    expect(html).toMatch(/trace-decoded-scaled-2"[^>]*>1</);
    // Decoded table precedes the hex dump in markup
    expect(html.indexOf("trace-decoded-42")).toBeLessThan(html.indexOf("trace-detail-hex-002A"));
    expect(html).toContain('data-testid="trace-detail-hex-002A"');
  });

  it("omits the decoded table when decoded is null (hex dump only)", () => {
    const html = renderToStaticMarkup(
      <TraceDetailBody idx={42} state={{ status: "ready", detail: SOMEIP_DETAIL }} />,
    );
    expect(html).not.toContain("trace-decoded-");
    expect(html).toContain('data-testid="trace-detail-hex-002A"');
  });
});
