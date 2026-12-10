/**
 * GR-006: WebGL2 context-loss recovery against a fake GL context. A loss that
 * is not restored is re-initialised at 10 s on a new canvas (poisoned-canvas
 * replacement); three losses recover, the fourth falls back to Canvas2D; a
 * failed init is retried up to three times one frame apart; a silent loss is
 * found by the 30 s watchdog.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { graphStats } from "../../runtime/graphStats";
import type { ChartData } from "./types";
import { FORCED_REINIT_MS, INIT_ATTEMPTS, LOSS_BUDGET, LOSS_DECAY_MS, WATCHDOG_MS, WebGL2Engine } from "./webgl2";

class FakeParent {
  children: FakeCanvas[] = [];
  insertBefore(node: FakeCanvas, ref: FakeCanvas | null): void {
    node.parentNode = this;
    const at = ref === null ? this.children.length : this.children.indexOf(ref);
    this.children.splice(at < 0 ? this.children.length : at, 0, node);
  }
  visible(): FakeCanvas[] {
    return this.children.filter((c) => c.style.display !== "none");
  }
}

interface FakeGl {
  lost: boolean;
  calls: Record<string, number>;
  api: WebGL2RenderingContext;
}

class FakeCanvas extends EventTarget {
  width = 0;
  height = 0;
  style = { cssText: "position: absolute", display: "" };
  className = "layer";
  parentNode: FakeParent | null = null;
  attrs = new Map<string, string>([["data-testid", "pane-canvas"]]);
  gl: FakeGl | null = null;
  /** getContext answers null this many more times (a failed init). */
  failContexts = 0;

  getContext(type: string): WebGL2RenderingContext | null {
    if (type !== "webgl2") return null;
    if (this.failContexts > 0) {
      this.failContexts -= 1;
      return null;
    }
    this.gl ??= fakeGl(this);
    return this.gl.api;
  }
  getAttribute(name: string): string | null {
    return this.attrs.get(name) ?? null;
  }
  setAttribute(name: string, value: string): void {
    this.attrs.set(name, value);
  }
  removeAttribute(name: string): void {
    this.attrs.delete(name);
  }
  remove(): void {
    if (!this.parentNode) return;
    this.parentNode.children = this.parentNode.children.filter((c) => c !== this);
    this.parentNode = null;
  }
}

function fakeGl(canvas: FakeCanvas): FakeGl {
  const state: FakeGl = { lost: false, calls: {}, api: null as unknown as WebGL2RenderingContext };
  let attrib = 0;
  const impl: Record<string, unknown> = {
    NO_ERROR: 0,
    getError: () => 0,
    isContextLost: () => state.lost,
    getAttribLocation: () => attrib++ % 5,
    getExtension: (name: string) =>
      name === "WEBGL_lose_context"
        ? {
            loseContext: () => {
              state.lost = true;
              canvas.dispatchEvent(new Event("webglcontextlost", { cancelable: true }));
            },
            restoreContext: () => {
              state.lost = false;
              canvas.dispatchEvent(new Event("webglcontextrestored"));
            },
          }
        : null,
  };
  state.api = new Proxy(
    {},
    {
      get(_t, prop) {
        if (typeof prop !== "string") return undefined;
        if (prop in impl) return impl[prop];
        if (/^[A-Z0-9_]+$/.test(prop)) return prop.length; // any GLenum
        return () => {
          state.calls[prop] = (state.calls[prop] ?? 0) + 1;
          return {};
        };
      },
    },
  ) as WebGL2RenderingContext;
  return state;
}

const DATA: ChartData = {
  x: [0, 1, 2, 3],
  ys: [[0, 1, 0, 1]],
  length: 4,
  series: [{ color: "", visible: true }],
};

function setup(made: FakeCanvas[] = []) {
  const parent = new FakeParent();
  const host = new FakeCanvas();
  parent.insertBefore(host, null);
  const reasons: string[] = [];
  const engine = new WebGL2Engine(
    host as unknown as HTMLCanvasElement,
    { onUnavailable: (r) => reasons.push(r) },
    {
      createCanvas: () => {
        const c = made.shift() ?? new FakeCanvas();
        return c as unknown as HTMLCanvasElement;
      },
    },
  );
  engine.resize(400, 300);
  engine.update(DATA, null);
  /** The canvas the engine currently draws into. */
  const current = (): FakeCanvas => {
    const shown = parent.visible();
    expect(shown).toHaveLength(1);
    return shown[0] as FakeCanvas;
  };
  const instancedDraws = () => current().gl?.calls["drawArraysInstanced"] ?? 0;
  const lose = () => current().gl?.api.getExtension("WEBGL_lose_context")?.loseContext();
  const log = () => engine.getDiagnostics().entries.map((e) => e.message);
  return { parent, host, engine, reasons, current, instancedDraws, lose, log };
}

describe("WebGL2 context-loss recovery (GR-006)", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("re-initialises each of three unrestored losses at 10 s on a new canvas; the fourth falls back", () => {
    const t = setup();
    const before = graphStats();
    expect(t.instancedDraws()).toBe(1);
    expect(t.current()).toBe(t.host);

    for (let k = 1; k <= LOSS_BUDGET; k++) {
      const poisoned = t.current();
      t.lose();
      t.engine.redraw(); // nothing to draw into while lost
      expect(poisoned.gl?.calls["drawArraysInstanced"] ?? 0).toBe(1);
      vi.advanceTimersByTime(FORCED_REINIT_MS - 1);
      expect(t.current()).toBe(poisoned);
      vi.advanceTimersByTime(1);
      // Recovered within 10 s: a fresh canvas in the poisoned one's place,
      // same test id and style, drawing with WebGL2 again.
      const fresh = t.current();
      expect(fresh).not.toBe(poisoned);
      expect(fresh.getAttribute("data-testid")).toBe("pane-canvas");
      expect(fresh.style.cssText).toBe("position: absolute");
      expect(fresh.width).toBe(400);
      expect(t.instancedDraws()).toBe(1);
      expect(t.reasons).toEqual([]);
      expect(t.engine.kind).toBe("webgl2");
    }
    // Host stays (React owns it) but hidden; earlier replacements are gone.
    expect(t.parent.children).toHaveLength(2);
    expect(t.host.style.display).toBe("none");
    expect(t.log().filter((m) => m === "replaced the poisoned canvas")).toHaveLength(3);
    expect(t.log()).toContain("no restore within 10 s: forced re-init on a new canvas");

    t.lose();
    expect(t.reasons).toEqual(["context lost more than 3 times"]);
    vi.advanceTimersByTime(FORCED_REINIT_MS * 2);
    expect(t.reasons).toHaveLength(1);
    const after = graphStats();
    expect(after.contextLosses - before.contextLosses).toBe(4);
    expect(after.contextRecoveries - before.contextRecoveries).toBe(3);
    expect(after.fallbacks - before.fallbacks).toBe(1);
    t.engine.dispose();
    expect(t.parent.children).toEqual([t.host]);
    expect(t.host.style.display).toBe("");
  });

  it("re-initialises on the same canvas when the context is restored before 10 s", () => {
    const t = setup();
    t.lose();
    vi.advanceTimersByTime(2_000);
    t.host.gl?.api.getExtension("WEBGL_lose_context")?.restoreContext();
    expect(t.current()).toBe(t.host);
    expect(t.instancedDraws()).toBe(2);
    expect(t.log()).toContain(`webgl2 re-initialised (restored context, attempt 1/${INIT_ATTEMPTS})`);
    // The forced re-init timer was cancelled.
    vi.advanceTimersByTime(FORCED_REINIT_MS);
    expect(t.current()).toBe(t.host);
    expect(t.reasons).toEqual([]);
    t.engine.dispose();
  });

  it("retries a failed init up to three times, one frame apart, then falls back", () => {
    const flaky = new FakeCanvas();
    flaky.failContexts = 1;
    const flaky2 = new FakeCanvas();
    flaky2.failContexts = 1;
    const ok = setup([flaky, flaky2]);
    ok.lose();
    vi.advanceTimersByTime(FORCED_REINIT_MS);
    expect(ok.log()).toContain(`re-init attempt 1/${INIT_ATTEMPTS} failed`);
    vi.advanceTimersByTime(16);
    expect(ok.log()).toContain(`re-init attempt 2/${INIT_ATTEMPTS} failed`);
    vi.advanceTimersByTime(16);
    expect(ok.log()).toContain(`webgl2 re-initialised (new canvas, attempt 3/${INIT_ATTEMPTS})`);
    expect(ok.reasons).toEqual([]);
    expect(ok.instancedDraws()).toBe(1);
    ok.engine.dispose();

    const dead = Array.from({ length: INIT_ATTEMPTS }, () => {
      const c = new FakeCanvas();
      c.failContexts = 1;
      return c;
    });
    const bad = setup(dead);
    bad.lose();
    vi.advanceTimersByTime(FORCED_REINIT_MS + 16 * INIT_ATTEMPTS);
    expect(bad.reasons).toEqual([`re-init failed ${INIT_ATTEMPTS} times`]);
    bad.engine.dispose();
  });

  it("finds a silent loss within 30 s and recovers it", () => {
    const t = setup();
    const gl = t.host.gl as FakeGl;
    gl.lost = true; // no event dispatched
    vi.advanceTimersByTime(WATCHDOG_MS);
    expect(t.log()).toContain("silent context loss detected");
    vi.advanceTimersByTime(FORCED_REINIT_MS);
    expect(t.current()).not.toBe(t.host);
    expect(t.instancedDraws()).toBe(1);
    t.engine.dispose();
  });
  it("forgives one loss per 60 s of stable rendering, not per minute since mount", () => {
    const t = setup();
    const forgiven = () => t.log().filter((m) => m.startsWith("stable for 60 s")).length;
    // Lost at 59 s after mount, recovered on a new canvas at 69 s.
    vi.advanceTimersByTime(LOSS_DECAY_MS - 1_000);
    t.lose();
    vi.advanceTimersByTime(FORCED_REINIT_MS);
    // 120 s after mount, 51 s after the recovery: a fixed timer from mount
    // would forgive the loss here; 51 s of stable rendering does not.
    vi.advanceTimersByTime(2 * LOSS_DECAY_MS - (LOSS_DECAY_MS - 1_000 + FORCED_REINIT_MS));
    t.engine.redraw();
    expect(forgiven()).toBe(0);
    vi.advanceTimersByTime(FORCED_REINIT_MS - 1_000 - 1);
    t.engine.redraw();
    expect(forgiven()).toBe(0);
    vi.advanceTimersByTime(1); // 60 s after the recovery
    t.engine.redraw();
    expect(t.log()).toContain(`stable for 60 s: one loss forgiven (0/${LOSS_BUDGET})`);
    // With the loss forgiven, three more losses recover and only a fourth falls back.
    for (let k = 1; k <= LOSS_BUDGET; k++) {
      t.lose();
      vi.advanceTimersByTime(FORCED_REINIT_MS);
    }
    expect(t.reasons).toEqual([]);
    t.lose();
    expect(t.reasons).toEqual([`context lost more than ${LOSS_BUDGET} times`]);
    t.engine.dispose();
  });

  it("LM-001: with a host loop (onRecovered) a recovered engine repaints only through a handle call", () => {
    const parent = new FakeParent();
    const host = new FakeCanvas();
    parent.insertBefore(host, null);
    let recovered = 0;
    const engine = new WebGL2Engine(host as unknown as HTMLCanvasElement, {
      onUnavailable: () => {},
      onRecovered: () => recovered++,
    });
    engine.resize(400, 300);
    engine.update(DATA, null);
    const draws = () => host.gl?.calls["drawArraysInstanced"] ?? 0;
    expect(draws()).toBe(1);
    host.gl?.api.getExtension("WEBGL_lose_context")?.loseContext();
    vi.advanceTimersByTime(1_000);
    host.gl?.api.getExtension("WEBGL_lose_context")?.restoreContext();
    expect(recovered).toBe(1);
    expect(draws()).toBe(1); // no draw from the restore event itself
    engine.redraw(); // the host's next frame
    expect(draws()).toBe(2);
    engine.dispose();
  });

  it("records the plot's feed decisions in the engine diagnostics (LM-003)", () => {
    const t = setup();
    t.engine.count("feed.skip.unchanged");
    t.engine.gauge("feed.rows", 3451);
    t.engine.note("info", "feed", "skip: unchanged");
    const d = t.engine.getDiagnostics();
    expect(d.counters["feed.skip.unchanged"]).toBe(1);
    expect(d.counters["feed.rows"]).toBe(3451);
    expect(t.log()).toContain("skip: unchanged");
    t.engine.dispose();
  });
});
