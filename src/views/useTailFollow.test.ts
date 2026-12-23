// @vitest-environment happy-dom
// TR-004: the sequential Trace follows until the user scrolls up.
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";

import { useTailFollow } from "./useTailFollow";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe("useTailFollow (TR-004)", () => {
  it("scrolls to each new last row, stops on a wheel up and resumes on follow", async () => {
    const scrollToIndex = vi.fn();
    const wrap = document.body.appendChild(document.createElement("div"));
    const virtuoso = { current: { scrollToIndex } as never };
    const wrapRef = { current: wrap };
    let api: ReturnType<typeof useTailFollow> | null = null;
    function Probe({ length }: { length: number }) {
      api = useTailFollow(true, virtuoso, wrapRef, { length }, null);
      return null;
    }
    const root = createRoot(document.body.appendChild(document.createElement("div")));
    await act(async () => root.render(createElement(Probe, { length: 10 })));
    expect(scrollToIndex).toHaveBeenLastCalledWith({ index: 9, align: "end" });

    await act(async () => {
      wrap.dispatchEvent(new WheelEvent("wheel", { deltaY: -100 }));
    });
    scrollToIndex.mockClear();
    await act(async () => root.render(createElement(Probe, { length: 20 })));
    expect(scrollToIndex).not.toHaveBeenCalled();
    expect(api!.following).toBe(false);

    await act(async () => api!.follow());
    expect(scrollToIndex).toHaveBeenLastCalledWith({ index: 19, align: "end" });
    await act(async () => root.unmount());
  });
});
