// @vitest-environment happy-dom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";

const update = vi.hoisted(() => vi.fn(async () => ({ running: true, messages: [] })));

vi.mock("../runtime/desktop", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../runtime/desktop")>()),
  restbusUpdate: update,
}));

import type { RestbusMessageStatus } from "../runtime/restbusDisplay";
import { MessageRow } from "./RestbusPage";

const message: RestbusMessageStatus = {
  name: "Alive",
  node: "gw",
  type: "udp",
  enabled: true,
  cycleMs: 10,
  frameLen: 64,
  payload: "00 01",
  signals: 0,
  sent: 0,
  errors: 0,
  missed: 0,
  lateMaxUs: 0,
  lateMeanUs: 0,
  lastError: null,
};

function typeInto(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  setter.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

describe("Rest-bus message row (RB-017)", () => {
  it("RB-017: a cycle or payload edit applies on Enter, without leaving the field", async () => {
    (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    await act(async () => {
      root.render(
        createElement("table", null,
          createElement("tbody", null,
            createElement(MessageRow, { m: message, running: true, onStatus: () => {}, onError: () => {} }),
          ),
        ),
      );
    });
    const cycle = container.querySelector<HTMLInputElement>('[data-testid="restbus-row-Alive-cycle"] input')!;
    await act(async () => typeInto(cycle, "25"));
    await act(async () => {
      cycle.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(update).toHaveBeenCalledWith({ name: "Alive", cycleMs: 25 });
    const payload = container.querySelector<HTMLInputElement>('[data-testid="restbus-row-Alive-payload"] input')!;
    await act(async () => typeInto(payload, "00 02"));
    await act(async () => {
      payload.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(update).toHaveBeenCalledWith({ name: "Alive", payload: "00 02" });
    expect(update).toHaveBeenCalledTimes(2);
    await act(async () => root.unmount());
    container.remove();
  });
});
