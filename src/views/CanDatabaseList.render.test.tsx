// @vitest-environment happy-dom
// CN-024: the channel picker of each CAN database.
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import { catalogStore } from "../runtime/catalogStore";
import { CanDatabaseList } from "./CanDatabaseList";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe("CanDatabaseList", () => {
  it("cn_024 shows each database with its channels and takes one out", () => {
    const remove = vi.spyOn(catalogStore, "removeDatabase").mockResolvedValue();
    const host = document.createElement("div");
    document.body.appendChild(host);
    const root = createRoot(host);
    act(() =>
      root.render(
        createElement(CanDatabaseList, {
          databases: [
            { id: 1, name: "chassis", source: "", channels: [1], messages: [] },
            { id: 2, name: "body", source: "", channels: null, messages: [] },
          ],
        }),
      ),
    );
    expect(host.textContent).toContain("can1");
    expect(host.textContent).toContain("All channels");
    act(() => host.querySelector<HTMLButtonElement>('[aria-label="Remove body"]')!.click());
    expect(remove).toHaveBeenCalledWith(2);
    act(() => root.unmount());
    remove.mockRestore();
  });
});
