// @vitest-environment happy-dom
/**
 * The plot component and chart host (SRS_graphing §1, §5–§8) rendered with
 * fake engines' contexts and a hand-driven animation-frame clock:
 * renderer fallback (GR-003), the recovery panel and log export (GR-008),
 * wheel zoom and clamping as wired in the pane (ZM-001, ZM-002), hover
 * through the throttle (ZM-003), locked Y (AS-001), one loop per plot that
 * reads refs (LM-001, LM-004), the frame budget and live-off cost (LM-002),
 * the shared X range and cursor across panes (MG-001, MG-002) and cursor
 * motion without re-rendering the chart, over one buffer per signal (MG-003).
 */
import { act, createElement, Profiler } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { signalId, signalSeries, type PlotSignal } from "../runtime/signalSeries";
import { ChartPane, HEAVY_POINTS } from "./ChartPane";
import { Canvas2DEngine } from "./engine/canvas2d";
import type { ChartData, ChartEngine } from "./engine/types";
import type { Range } from "./layout";
import { measureStore } from "./measure";
import { cursorStore, plotStore } from "./plotState";
import { MIN_X_SPAN } from "./viewport";

const W = 800;
const H = 400;

// ── A recording 2D context (engine canvas and cursor layer alike) ──────────

class Ctx2d {
  calls: Record<string, number> = {};
  vertices = 0;
  /** A method that throws once set (GR-008: an engine exception). */
  throwOn: string | null = null;
  /** Calls made while no engine handle method was running (LM-001). */
  outsideHandle = 0;
  lineWidth = 1;
  lineJoin = "";
  miterLimit = 0;
  strokeStyle = "";
  fillStyle = "";
  globalAlpha = 1;
  font = "";
  constructor(readonly engineCanvas: boolean) {}
  private hit(name: string): void {
    this.calls[name] = (this.calls[name] ?? 0) + 1;
    if (this.engineCanvas && handleDepth === 0) this.outsideHandle++;
    if (this.throwOn === name) throw new Error(`fake 2d: ${name} failed`);
  }
  setTransform(): void {
    this.hit("setTransform");
  }
  clearRect(): void {
    this.hit("clearRect");
  }
  save(): void {
    this.hit("save");
  }
  restore(): void {
    this.hit("restore");
  }
  beginPath(): void {
    this.hit("beginPath");
  }
  rect(): void {}
  clip(): void {}
  scale(): void {}
  moveTo(): void {
    this.vertices++;
  }
  lineTo(): void {
    this.vertices++;
  }
  stroke(): void {
    this.hit("stroke");
  }
  setLineDash(d: number[]): void {
    if (d.length > 0) this.hit("dashed");
  }
  arc(): void {}
  fill(): void {}
  fillRect(): void {}
  fillText(): void {}
  drawImage(): void {}
  putImageData(): void {}
}

let handleDepth = 0;
const contexts = new Map<HTMLCanvasElement, Ctx2d>();
let webgl: (canvas: HTMLCanvasElement) => unknown = () => null;

function ctxOf(el: Element | null): Ctx2d {
  const c = contexts.get(el as HTMLCanvasElement);
  if (!c) throw new Error("no 2d context on that canvas");
  return c;
}

/** A WebGL2 context: `fail` names a call that throws or answers false. */
function fakeWebgl(fail: "compile" | "draw" | null): WebGL2RenderingContext {
  let attrib = 0;
  const impl: Record<string, unknown> = {
    NO_ERROR: 0,
    getError: () => 0,
    isContextLost: () => false,
    getExtension: () => null,
    getAttribLocation: () => attrib++ % 5,
    getShaderParameter: () => fail !== "compile",
    getShaderInfoLog: () => "fake compile error",
    getProgramParameter: () => true,
    drawArraysInstanced: () => {
      if (fail === "draw") throw new Error("fake draw failure");
    },
  };
  return new Proxy(
    {},
    {
      get: (_t, prop) => {
        if (typeof prop !== "string") return undefined;
        if (prop in impl) return impl[prop];
        if (/^[A-Z0-9_]+$/.test(prop)) return prop.length;
        return () => ({});
      },
    },
  ) as WebGL2RenderingContext;
}

// ── A hand-driven animation-frame clock ─────────────────────────────────

let queue = new Map<number, FrameRequestCallback>();
let nextId = 1;
let cancels = 0;
let clock = 0;
/** Callbacks run per frame, by frame. */
let perFrame: number[] = [];
let callbackMs = 0;

async function frame(dt = 1000 / 60): Promise<void> {
  clock += dt;
  const due = [...queue.values()];
  queue = new Map();
  perFrame.push(due.length);
  await act(async () => {
    const t0 = performance.now();
    for (const cb of due) cb(clock);
    callbackMs += performance.now() - t0;
  });
}

async function frames(n: number, dt?: number): Promise<void> {
  for (let i = 0; i < n; i++) await frame(dt);
}

// ── Data and panes ───────────────────────────────────────────────────────

const sig = (name: string): PlotSignal => ({
  id: signalId(1, 2, name),
  service: 1,
  event: 2,
  signal: name,
  name,
  unit: "",
  eventName: "E",
  serviceName: "S",
});
const A = sig("a");
const B = sig("b");

let generation = 1;
let rows = 0;
/** Appends `n` rows `dt` apart to every plotted signal; `f(i)` is row i's value. */
function append(signals: readonly PlotSignal[], n: number, dt: number, f: (i: number) => number): void {
  const t: number[] = [];
  const values = signals.map(() => [] as number[]);
  const t0 = signalSeries.length > 0 ? (signalSeries.x[signalSeries.length - 1] as number) + dt : 0;
  for (let k = 0; k < n; k++) {
    t.push(t0 + k * dt);
    values.forEach((v, s) => v.push(f(rows + k) + s));
  }
  rows += n;
  act(() => {
    signalSeries.apply(
      { t, values, next: rows, generation, reset: false, more: false, unknown: [] },
      signals.map((s) => s.id),
    );
  });
}

function load(signals: readonly PlotSignal[], n: number, dt: number, f: (i: number) => number): void {
  generation += 1;
  rows = 0;
  signalSeries.setSignals([...signals]);
  append(signals, n, dt, f);
}

let root: Root | null = null;
let container: HTMLElement;
const renderers: [string, string][] = [];
let commits = 0;
let updateSpy: ReturnType<typeof vi.spyOn>;
const engineCalls: { engine: ChartEngine; data: ChartData | null; at: number }[] = [];

async function mount(
  panes: readonly { id: string; signals: readonly PlotSignal[] }[],
  rendererPref: "auto" | "canvas" = "auto",
): Promise<void> {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  const onRenderer = (id: string, k: string): void => {
    renderers.push([id, k]);
  };
  await act(async () => {
    root?.render(
      createElement(
        Profiler,
        { id: "panes", onRender: () => commits++ },
        panes.map((p) =>
          createElement(ChartPane, {
            key: p.id,
            paneId: p.id,
            signals: p.signals,
            rendererPref,
            resetToken: 0,
            active: true,
            onRenderer,
            emptyTestId: `${p.id}-empty`,
            testId: p.id,
          }),
        ),
      ),
    );
  });
}

const pane = (id: string) => container.querySelector<HTMLElement>(`[data-testid="${id}"]`) as HTMLElement;
const engineCanvas = (id: string) => container.querySelector(`[data-testid="${id}-canvas"]`);
/** The pane's crosshair layer: the last canvas in it. */
const cursorLayer = (id: string) => [...pane(id).querySelectorAll("canvas")].pop() ?? null;

/** The live engine drawing into a pane's canvas. */
function engineOf(id: string): ChartEngine {
  const canvas = engineCanvas(id);
  const found = [...engineCalls].reverse().find((c) => (c.engine as unknown as { canvas: unknown }).canvas === canvas);
  if (!found) throw new Error(`no engine for ${id}`);
  return found.engine;
}

function lastData(id: string): ChartData {
  const canvas = engineCanvas(id);
  const found = [...engineCalls]
    .reverse()
    .find((c) => c.data !== null && (c.engine as unknown as { canvas: unknown }).canvas === canvas);
  if (!found?.data) throw new Error(`no data fed to ${id}`);
  return found.data;
}

function wheel(id: string, px: number, deltaY: number): void {
  const { rect } = engineOf(id).getLayout();
  const ev = new WheelEvent("wheel", { deltaY, bubbles: true, cancelable: true });
  // happy-dom's WheelEvent carries no pointer position.
  Object.defineProperty(ev, "clientX", { value: rect.x + px });
  Object.defineProperty(ev, "clientY", { value: rect.y + rect.h / 2 });
  act(() => {
    pane(id).dispatchEvent(ev);
  });
}

function hover(id: string, px: number): void {
  const { rect } = engineOf(id).getLayout();
  pane(id).dispatchEvent(
    new PointerEvent("pointermove", { clientX: rect.x + px, clientY: rect.y + rect.h / 2, bubbles: true }),
  );
}

const span = (r: Range | null) => (r ? r.max - r.min : NaN);

// ── Setup ────────────────────────────────────────────────────────────────

const WRAPPED = ["update", "setData", "setViewport", "setOptions", "resize", "redraw"] as const;
const originals = new Map<string, unknown>();
const sizeProps = ["clientWidth", "clientHeight"] as const;

beforeEach(() => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  delete window.__RADEAU_RENDERER__;
  contexts.clear();
  webgl = () => null; // WebGL2 disabled unless a test says otherwise
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation(function (
    this: HTMLCanvasElement,
    type: string,
  ) {
    if (type === "webgl2") return webgl(this);
    if (type !== "2d") return null;
    let c = contexts.get(this);
    if (!c) {
      c = new Ctx2d((this.getAttribute("data-testid") ?? "").endsWith("-canvas"));
      contexts.set(this, c);
    }
    return c;
  } as never);
  Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, get: () => W });
  Object.defineProperty(HTMLElement.prototype, "clientHeight", { configurable: true, get: () => H });
  queue = new Map();
  nextId = 1;
  cancels = 0;
  clock = 0;
  perFrame = [];
  callbackMs = 0;
  vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => {
    const id = nextId++;
    queue.set(id, cb);
    return id;
  });
  vi.stubGlobal("cancelAnimationFrame", (id: number) => {
    cancels++;
    queue.delete(id);
  });
  // Engine handle calls, and whether a draw happens outside one (LM-001).
  const proto = Canvas2DEngine.prototype as unknown as Record<string, (...a: unknown[]) => unknown>;
  for (const m of WRAPPED) {
    const orig = proto[m] as (...a: unknown[]) => unknown;
    originals.set(m, orig);
    proto[m] = function (this: ChartEngine, ...args: unknown[]) {
      handleDepth++;
      try {
        return orig.apply(this, args);
      } finally {
        handleDepth--;
      }
    };
  }
  engineCalls.length = 0;
  updateSpy = vi.spyOn(Canvas2DEngine.prototype, "update").mockImplementation(function (
    this: ChartEngine,
    data: ChartData | null,
    viewport,
  ) {
    engineCalls.push({ engine: this, data, at: clock });
    handleDepth++;
    try {
      (originals.get("update") as (d: unknown, v: unknown) => void).call(this, data, viewport);
    } finally {
      handleDepth--;
    }
  });
  renderers.length = 0;
  commits = 0;
});

afterEach(async () => {
  await act(async () => root?.unmount());
  root = null;
  container?.remove();
  updateSpy.mockRestore();
  const proto = Canvas2DEngine.prototype as unknown as Record<string, unknown>;
  for (const [m, f] of originals) proto[m] = f;
  originals.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  for (const p of sizeProps) delete (HTMLElement.prototype as unknown as Record<string, unknown>)[p];
  for (const p of plotStore.getSnapshot().panes) for (const s of p.signals) plotStore.remove(s.id);
  plotStore.setSplit(false);
  plotStore.setPaused(false);
  plotStore.setZoomMode("x");
  plotStore.setAutoscale(true);
  plotStore.setLive(false);
  plotStore.setLive(true);
  cursorStore.set(null, null);
  measureStore.clear();
  signalSeries.setSignals([]);
});

// ── GR-003 ───────────────────────────────────────────────────────────────

describe("renderer fallback (GR-003)", () => {
  it("with WebGL2 disabled the chart renders with Canvas2D within 1 s of mount, no error, and reports canvas2d", async () => {
    load([A], 1000, 0.01, (i) => Math.sin(i / 10));
    await mount([{ id: "p1", signals: [A] }]);
    expect(pane("p1").getAttribute("data-renderer")).toBe("canvas2d");
    expect(renderers).toEqual([["p1", "canvas2d"]]);
    let drawnAt = -1;
    for (let k = 0; k < 60 && drawnAt < 0; k++) {
      await frame();
      if (ctxOf(engineCanvas("p1")).vertices > 0) drawnAt = clock;
    }
    expect(drawnAt).toBeGreaterThan(0);
    expect(drawnAt).toBeLessThanOrEqual(1000);
    expect(container.querySelector('[data-testid="p1-error"]')).toBeNull();
    expect(document.querySelector('[role="dialog"]')).toBeNull();
  });

  it("a WebGL2 engine that fails to initialise hands the pane to Canvas2D and reports it", async () => {
    webgl = () => fakeWebgl("compile");
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    load([A], 1000, 0.01, (i) => Math.sin(i / 10));
    await mount([{ id: "p1", signals: [A] }]);
    await frames(3);
    expect(renderers.map((r) => r[1])).toEqual(["webgl2", "canvas2d"]);
    expect(pane("p1").getAttribute("data-renderer")).toBe("canvas2d");
    expect(ctxOf(engineCanvas("p1")).vertices).toBeGreaterThan(0);
    expect(container.querySelector('[data-testid="p1-error"]')).toBeNull();
    expect(warn).toHaveBeenCalled();
  });

  it("a WebGL2 engine that fails while drawing falls back at run time, without an error panel", async () => {
    webgl = () => fakeWebgl("draw");
    vi.spyOn(console, "warn").mockImplementation(() => {});
    load([A], 1000, 0.01, (i) => Math.sin(i / 10));
    await mount([{ id: "p1", signals: [A] }]);
    expect(renderers).toEqual([["p1", "webgl2"]]);
    for (let k = 0; k < 6; k++) {
      append([A], 10, 0.01, (i) => Math.sin(i / 10));
      await frame();
    }
    expect(renderers.map((r) => r[1])).toEqual(["webgl2", "canvas2d"]);
    await frames(2);
    expect(ctxOf(engineCanvas("p1")).vertices).toBeGreaterThan(0);
    expect(container.querySelector('[data-testid="p1-error"]')).toBeNull();
  });
});

// ── GR-008 ───────────────────────────────────────────────────────────────

describe("error boundary and log export (GR-008)", () => {
  it("an engine exception shows retry / switch / copy logs, the app stays interactive, the export holds the last 500 entries and the fatal stack", async () => {
    const error = vi.spyOn(console, "error").mockImplementation(() => {});
    load([A], 1000, 0.01, (i) => Math.sin(i / 10));
    await mount([{ id: "p1", signals: [A] }], "canvas");
    await frames(2);
    const engine = engineOf("p1");
    for (let k = 0; k < 600; k++) engine.note("info", "test", `entry ${k}`);
    ctxOf(engineCanvas("p1")).throwOn = "clearRect";
    append([A], 10, 0.01, (i) => Math.sin(i / 10));
    await frame();
    expect(error).toHaveBeenCalled();
    const panel = container.querySelector('[data-testid="p1-error"]');
    expect(panel?.textContent).toContain("The chart renderer failed: fake 2d: clearRect failed");
    for (const b of ["retry", "switch", "copy-logs"]) expect(container.querySelector(`[data-testid="p1-${b}"]`)).not.toBeNull();

    let copied = "";
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: (t: string) => ((copied = t), Promise.resolve()) },
    });
    await act(async () => (container.querySelector('[data-testid="p1-copy-logs"]') as HTMLElement).click());
    const lines = copied.split("\n");
    const entries = lines.filter((l) => /^\d{4}-\d\d-\d\dT\S+ (info|warn|error|fatal) \[/.test(l));
    expect(entries).toHaveLength(500);
    const last = entries[entries.length - 1] as string;
    expect(last).toMatch(/ fatal \[render\] fake 2d: clearRect failed$/);
    const after = lines.slice(lines.indexOf(last) + 1);
    expect(after[0]).toContain("Error: fake 2d: clearRect failed");
    expect(after.some((l) => /^\s+at /.test(l))).toBe(true);

    // Still interactive: the store answers, and Retry brings the chart back.
    plotStore.setMarkers(true);
    expect(plotStore.getSnapshot().markers).toBe(true);
    plotStore.setMarkers(false);
    ctxOf(engineCanvas("p1")).throwOn = null;
    await act(async () => (container.querySelector('[data-testid="p1-retry"]') as HTMLElement).click());
    expect(container.querySelector('[data-testid="p1-error"]')).toBeNull();
    await frames(2);
    expect(ctxOf(engineCanvas("p1")).vertices).toBeGreaterThan(0);
  });
});

// ── ZM-001, ZM-002, AS-001 ──────────────────────────────────────────────

describe("wheel zoom in the pane (ZM-001, ZM-002, AS-001)", () => {
  // 0/1 square wave: the Y range (and so the plot rectangle) is the same in every window.
  const square = (i: number) => i % 2;

  it("ZM-001: a notch is ×0.85 within 0.1 %, anchored at the pointer: after 10 notches the value under it is within 1 px", async () => {
    load([A], 20_000, 0.001, square);
    await mount([{ id: "p1", signals: [A] }], "canvas");
    await frames(2);
    const engine = engineOf("p1");
    const px = 437;
    const before = engine.getViewport().xRange as Range;
    const anchor = engine.screenToData({ x: px, y: 0 }).x;
    wheel("p1", px, -100);
    await frame();
    expect(Math.abs(span(engine.getViewport().xRange) / span(before) - 0.85)).toBeLessThan(0.85e-3);
    for (let k = 1; k < 10; k++) {
      wheel("p1", px, k % 4 === 3 ? 100 : -100);
      await frame();
    }
    expect(Math.abs(engine.dataToScreen({ x: anchor, y: 0 }).x - px)).toBeLessThanOrEqual(1);
    expect(plotStore.getSnapshot().live).toBe(false);
  });

  it("ZM-002: zoom-in halts at 1 µs (ZM-004); wheeling out at the data bounds applies nothing and keeps live follow", async () => {
    load([A], 20_000, 0.001, square);
    await mount([{ id: "p1", signals: [A] }], "canvas");
    await frames(2);
    const engine = engineOf("p1");
    // Live, the whole 20 s shows (window 300 s): zooming out cannot widen it.
    expect(plotStore.getSnapshot().live).toBe(true);
    const revision = plotStore.revision;
    wheel("p1", 300, 100);
    await frame();
    expect(plotStore.getSnapshot().live).toBe(true);
    expect(plotStore.xRange).toBeNull();
    expect(plotStore.revision).toBe(revision);
    for (let k = 0; k < 150; k++) {
      wheel("p1", 300, -100);
      await frame();
    }
    expect(span(engine.getViewport().xRange)).toBeCloseTo(MIN_X_SPAN, 12);
    const at = plotStore.revision;
    const held = engine.getViewport().xRange;
    for (const px of [20, 300, 680]) wheel("p1", px, -100); // at the clamp: no-ops, no callback
    await frame();
    expect(plotStore.revision).toBe(at);
    expect(engine.getViewport().xRange).toEqual(held);
  });

  it("AS-001: a Y zoom locks the axis; locked bounds hold through 10,000 appends; Fit All returns to window-auto", async () => {
    load([A], 2_000, 0.01, (i) => Math.sin(i / 50));
    await mount([{ id: "p1", signals: [A] }], "canvas");
    await frames(2);
    const engine = engineOf("p1");
    act(() => {
      plotStore.setZoomMode("y");
    });
    wheel("p1", 300, -100);
    await frame();
    expect(plotStore.getSnapshot().autoscale).toBe(false);
    expect(engine.getViewport().yMode).toBe("manual_locked");
    const locked = engine.getViewport().yRange as Range;
    for (let k = 0; k < 100; k++) {
      append([A], 100, 0.01, (i) => i); // values far outside the locked range
      await frame();
      expect(engine.getViewport().yRange).toEqual(locked);
    }
    expect(signalSeries.length).toBe(12_000);
    act(() => {
      plotStore.fitAll();
    });
    await frame();
    expect(engine.getViewport().yMode).toBe("window_auto");
    expect((engine.getViewport().yRange as Range).max).toBeGreaterThanOrEqual(11_999);
  });
});

// ── ZM-003, MG-002 ──────────────────────────────────────────────────────

describe("hover and the shared cursor (ZM-003, MG-002)", () => {
  it("pane A's cursor is in pane B within one frame, one publish per gesture; travel without an index change publishes nothing", async () => {
    load([A, B], 20_000, 0.001, (i) => Math.sin(i / 100));
    act(() => {
      plotStore.setSplit(true);
    });
    await mount([
      { id: "pane-1", signals: [A] },
      { id: "pane-2", signals: [B] },
    ]);
    await frames(2);
    let publishes = 0;
    const off = cursorStore.subscribe(() => publishes++);
    const layer2 = ctxOf(cursorLayer("pane-2"));
    const dashed = layer2.calls["dashed"] ?? 0;
    // A row's centre and width on screen (20 s over ~700 px: ~28 rows a px).
    const e1 = engineOf("pane-1");
    const t = signalSeries.x[Math.round(e1.screenToData({ x: 300, y: 0 }).x / 0.001)] as number;
    const centre = e1.dataToScreen({ x: t, y: 0 }).x;
    const rowPx = e1.dataToScreen({ x: t + 0.001, y: 0 }).x - centre;
    // One gesture: many events before the frame.
    for (let k = 0; k < 20; k++) hover("pane-1", centre + rowPx * (k / 100 - 0.1));
    expect(publishes).toBe(0);
    await frame();
    expect(publishes).toBe(1);
    expect(cursorStore.getSnapshot()).toEqual({ t, origin: "pane-1" });
    // Drawn in pane B in the same frame (its dashed cursor line).
    expect(layer2.calls["dashed"] ?? 0).toBeGreaterThan(dashed);
    // Travel that keeps the snapped row: zero notifications.
    for (let k = 0; k < 30; k++) {
      hover("pane-1", centre + rowPx * 0.4 * Math.sin(k));
      await frame();
    }
    expect(publishes).toBe(1);
    off();
  });

  it("ZM-003: 1 kHz pointer input on a 144 Hz display publishes the cursor at most 60 times in a second, once a frame at most", async () => {
    load([A], 20_000, 0.001, (i) => Math.sin(i / 100));
    await mount([{ id: "p1", signals: [A] }]);
    await frames(2);
    const times: number[] = [];
    const off = cursorStore.subscribe(() => times.push(clock));
    const frameMs = 1000 / 144;
    const start = clock;
    let next = clock + frameMs;
    for (let ms = 0; ms < 1000; ms++) {
      hover("p1", 50 + ((ms * 0.7) % 600)); // a new row on every event
      if (start + ms + 1 >= next) {
        await frame(next - clock);
        next += frameMs;
      }
    }
    off();
    const perFrameCounts = new Map<number, number>();
    for (const t of times) perFrameCounts.set(t, (perFrameCounts.get(t) ?? 0) + 1);
    expect(Math.max(...perFrameCounts.values())).toBe(1);
    expect(times.length).toBeLessThanOrEqual(60);
    expect(times.length).toBeGreaterThan(50);
  });
});

// ── LM-001, LM-002, LM-004 ──────────────────────────────────────────────

describe("render loop (LM-001, LM-002, LM-004)", () => {
  it("LM-001: one frame callback per mounted plot; the engine draws only inside handle calls", async () => {
    load([A, B], 5_000, 0.01, (i) => Math.sin(i / 50));
    act(() => {
      plotStore.setSplit(true);
    });
    await mount([
      { id: "pane-1", signals: [A] },
      { id: "pane-2", signals: [B] },
    ]);
    for (let k = 0; k < 30; k++) {
      append([A, B], 20, 0.01, (i) => Math.sin(i / 50));
      await frame();
    }
    expect(perFrame.slice(1).every((n) => n === 2)).toBe(true);
    for (const id of ["pane-1", "pane-2"]) {
      const c = ctxOf(engineCanvas(id));
      expect(c.calls["clearRect"] ?? 0).toBeGreaterThan(10);
      expect(c.outsideHandle).toBe(0);
    }
  });

  it("LM-002: crossing 200k visible points × series halves the frame rate to 33 ± 2 ms and never the drawn count", async () => {
    const step = 0.001;
    load([A], HEAVY_POINTS - 30 * 400, step, (i) => Math.sin(i / 300));
    await mount([{ id: "p1", signals: [A] }]);
    const draws: { at: number; drawn: number; rows: number }[] = [];
    for (let k = 0; k < 60; k++) {
      append([A], 400, step, (i) => Math.sin(i / 300));
      const n = engineCalls.length;
      await frame();
      if (engineCalls.length > n) {
        const engine = engineOf("p1");
        draws.push({
          at: clock,
          drawn: engine.getDiagnostics().counters["lastDrawnVertices"] ?? 0,
          rows: signalSeries.length,
        });
      }
    }
    // Every row is inside the 300 s live window: drawn = all rows on every draw.
    for (const d of draws) expect(d.drawn).toBeLessThanOrEqual(d.rows);
    for (const d of draws) expect(d.drawn).toBeGreaterThanOrEqual(d.rows - 400);
    const light = draws.filter((d) => d.rows < HEAVY_POINTS);
    const heavy = draws.filter((d) => d.rows >= HEAVY_POINTS + 400);
    expect(light.length).toBeGreaterThan(10);
    expect(heavy.length).toBeGreaterThan(5);
    const gaps = (ds: typeof draws) => ds.slice(1).map((d, i) => d.at - (ds[i] as { at: number }).at);
    for (const g of gaps(light)) expect(g).toBeCloseTo(1000 / 60, 3);
    for (const g of gaps(heavy)) expect(Math.abs(g - 33)).toBeLessThanOrEqual(2);
  });

  it("LM-002: with live off (paused) a frame costs < 0.1 ms, and resuming shows every row received meanwhile", async () => {
    load([A], 150_000, 0.001, (i) => Math.sin(i / 300));
    await mount([{ id: "p1", signals: [A] }]);
    await frames(3);
    act(() => {
      plotStore.setPaused(true, signalSeries.x[signalSeries.length - 1]);
    });
    await frame();
    const fed = engineCalls.length;
    callbackMs = 0;
    for (let k = 0; k < 600; k++) {
      if (k % 6 === 0) append([A], 100, 0.001, (i) => Math.sin(i / 300)); // acquisition goes on
      await frame();
    }
    expect(engineCalls.length).toBe(fed); // no chart work
    expect(callbackMs / 600).toBeLessThan(0.1);
    expect(engineOf("p1").getDiagnostics().counters["feed.skip.live off"]).toBeGreaterThan(500);
    act(() => {
      plotStore.setPaused(false);
    });
    await frame();
    const data = lastData("p1");
    expect(data.x[data.length - 1]).toBe(signalSeries.x[signalSeries.length - 1]);
    // Contiguous: no gap across the pause.
    let worst = 0;
    for (let i = 1; i < data.length; i++) worst = Math.max(worst, (data.x[i] as number) - (data.x[i - 1] as number));
    expect(worst).toBeCloseTo(0.001, 9);
  });

  it("LM-004: 100 wheel notches during streaming restart no loop and never revert the viewport", async () => {
    load([A], 100_000, 0.01, (i) => Math.sin(i / 50));
    await mount([{ id: "p1", signals: [A] }], "canvas");
    await frames(2);
    const engine = engineOf("p1");
    const startCancels = cancels;
    let reversions = 0;
    let prev: Range | null = null;
    for (let k = 0; k < 100; k++) {
      append([A], 20, 0.01, (i) => Math.sin(i / 50));
      wheel("p1", 100 + ((k * 37) % 500), k % 2 === 0 ? -100 : 100);
      const wanted = plotStore.xRange;
      await frame();
      const shown = engine.getViewport().xRange;
      if (wanted === null || shown === null || Math.abs(shown.min - wanted.min) > 1e-9 || Math.abs(shown.max - wanted.max) > 1e-9) {
        reversions++;
      }
      if (prev !== null && shown !== null && shown.min === prev.min && shown.max === prev.max && wanted !== prev) reversions++;
      prev = shown;
    }
    expect(reversions).toBe(0);
    expect(cancels - startCancels).toBe(0);
    expect(perFrame.every((n) => n <= 1)).toBe(true);
    expect(engineOf("p1")).toBe(engine);
  });
});

// ── MG-001, MG-003 ──────────────────────────────────────────────────────

describe("panes (MG-001, MG-003)", () => {
  it("MG-001: a zoom in pane 1 shows in both panes in the same frame", async () => {
    load([A, B], 20_000, 0.001, (i) => Math.sin(i / 100));
    act(() => {
      plotStore.setSplit(true);
    });
    await mount([
      { id: "pane-1", signals: [A] },
      { id: "pane-2", signals: [B] },
    ]);
    await frames(2);
    wheel("pane-1", 200, -100);
    await frame();
    const shared = plotStore.xRange;
    expect(shared).not.toBeNull();
    expect(engineOf("pane-1").getViewport().xRange).toEqual(shared);
    expect(engineOf("pane-2").getViewport().xRange).toEqual(shared);
  });

  it("MG-003: 100 cursor moves re-render no chart; both panes draw from the one buffer per signal", async () => {
    load([A, B], 20_000, 0.001, (i) => Math.sin(i / 100));
    act(() => {
      plotStore.setSplit(true);
    });
    await mount([
      { id: "pane-1", signals: [A] },
      { id: "pane-2", signals: [B] },
    ]);
    await frames(3);
    // The store publishes loaded data to React at most every 100 ms of real
    // time, the rest from a timer. Let that publish land before counting, or
    // on a slow runner it falls among the cursor moves and reads as a re-render.
    await act(async () => {
      await new Promise((r) => setTimeout(r, 150));
    });
    const before = commits;
    for (let k = 0; k < 100; k++) {
      await act(async () => cursorStore.set(signalSeries.x[k * 100] as number, "pane-1"));
    }
    await frames(2);
    expect(commits).toBe(before);
    // The panes' data are views of the store's buffers: no per-pane copy.
    const d1 = lastData("pane-1");
    const d2 = lastData("pane-2");
    expect((d1.ys[0] as Float64Array).buffer).toBe(signalSeries.column(A.id)?.buffer);
    expect((d2.ys[0] as Float64Array).buffer).toBe(signalSeries.column(B.id)?.buffer);
    expect((d1.x as Float64Array).buffer).toBe((d2.x as Float64Array).buffer);
    expect((d1.x as Float64Array).buffer).toBe(signalSeries.x.buffer);
  });
});
