// @vitest-environment happy-dom
// TR-020: a detail that scrolled out of the virtual window and back comes back
// at full height with the same layers open (no "Loading…" line in between).
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";

import type { FrameDetail } from "../runtime/desktop";
import { resetRememberedTraceDetail, TraceDetailPanel } from "./TraceDetailPanel";

const DETAIL: FrameDetail = {
  idx: 7,
  tS: 1,
  wireLen: 46,
  origLen: 46,
  payloadOffset: 42,
  bytes: "00".repeat(46),
  decoded: null,
  layers: [
    { protocol: "Ethernet II", summary: "eth", fields: [{ name: "Type", value: "IPv4", offset: 12, len: 2 }] },
    { protocol: "SOME/IP", summary: "someip", fields: [{ name: "Service ID", value: "0x1101", offset: 42, len: 2 }] },
  ],
};

async function mount(loadDetail: (idx: number) => Promise<FrameDetail>) {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => {
    root.render(createElement(TraceDetailPanel, { idx: 7, loadDetail }));
  });
  return { host, root };
}

describe("TraceDetailPanel remount (TR-020)", () => {
  it("restores the detail and open layers immediately, then revalidates", async () => {
    (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
    resetRememberedTraceDetail();
    const load = vi.fn(() => Promise.resolve(DETAIL));
    const first = await mount(load);
    const toggle = first.host.querySelector<HTMLElement>('[data-testid="trace-detail-layer-toggle-1"]')!;
    await act(async () => toggle.click());
    expect(first.host.querySelector('[data-testid="trace-detail-field-1-0"]')).not.toBeNull();
    await act(async () => first.root.unmount());

    let release!: (d: FrameDetail) => void;
    const slow = vi.fn(() => new Promise<FrameDetail>((r) => (release = r)));
    const second = await mount(slow);
    expect(second.host.querySelector('[data-testid="trace-detail-loading"]')).toBeNull();
    expect(second.host.querySelector('[data-testid="trace-detail-field-1-0"]')).not.toBeNull();
    expect(second.host.querySelector('[data-testid="trace-detail-field-0-0"]')).toBeNull();
    expect(slow).toHaveBeenCalledWith(7);
    await act(async () => release(DETAIL));
    expect(second.host.querySelector('[data-testid="trace-detail-field-1-0"]')).not.toBeNull();
    await act(async () => second.root.unmount());
  });

  it("starts collapsed and loading for a different frame", async () => {
    resetRememberedTraceDetail();
    const prior = await mount(() => Promise.resolve(DETAIL));
    await act(async () => prior.root.unmount());
    const host = document.createElement("div");
    const root = createRoot(host);
    await act(async () => {
      root.render(createElement(TraceDetailPanel, { idx: 8, loadDetail: () => new Promise<FrameDetail>(() => {}) }));
    });
    expect(host.querySelector('[data-testid="trace-detail-loading"]')).not.toBeNull();
    await act(async () => root.unmount());
  });
});
