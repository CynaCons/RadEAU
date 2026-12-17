/**
 * Engine conformance (SRS_graphing §1–§3). One suite runs unmodified against
 * both engines (GR-002) over fakes: a recording WebGL2 context and a
 * recording 2D context. It covers no decimation (GR-001), the shared plot
 * rectangle and ticks (GR-002), the bounds-uniform projection and the clip to
 * the plot rectangle (GR-004), the allocation policy over an hour of frames
 * (GR-005) and thick strokes from triangles (GR-007).
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { deviceRect, type Range } from "../layout";
import type { Viewport } from "../viewport";
import { Canvas2DEngine, CLIP_BAND_PX, clipSegment } from "./canvas2d";
import {
  FLOATS_PER_POINT,
  LINE_TEMPLATE,
  MARKER_TEMPLATE,
  MAX_FLOATS,
  nextCapacity,
  segmentVertex,
  VERTS_PER_MARKER,
  type LinePoint,
} from "./pack";
import type { ChartData, ChartEngine } from "./types";
import { originHolds, ORIGIN_SPANS, WebGL2Engine } from "./webgl2";
import tokens from "../../theme/tokens.json";

const C1 = tokens.series[0] as string;
const C2 = tokens.series[1] as string;

// ── Fakes ────────────────────────────────────────────────────────────────

interface GlCall {
  readonly name: string;
  readonly args: readonly unknown[];
}

/** A WebGL2 context that accepts everything and records each call with its arguments. */
class FakeGl {
  calls: GlCall[] = [];
  /** Float32Array copies of the data each bufferSubData wrote. */
  uploads: Float32Array[] = [];
  /** Lean: record only bufferData (an hour of frames would hold millions of calls). */
  lean = false;
  readonly api: WebGL2RenderingContext;
  constructor() {
    let attrib = 0;
    const impl: Record<string, unknown> = {
      NO_ERROR: 0,
      getError: () => 0,
      isContextLost: () => false,
      getExtension: () => null,
      getAttribLocation: () => attrib++ % 5,
      getUniformLocation: (_p: unknown, name: string) => name,
      getShaderParameter: () => true,
      getProgramParameter: () => true,
      bufferSubData: (...args: unknown[]) => {
        if (this.lean) return;
        this.calls.push({ name: "bufferSubData", args });
        const src = args[2] as Float32Array;
        const len = args[4] as number;
        this.uploads.push(src.slice(0, len));
      },
    };
    this.api = new Proxy(
      {},
      {
        get: (_t, prop) => {
          if (typeof prop !== "string") return undefined;
          if (prop in impl) return impl[prop];
          if (/^[A-Z0-9_]+$/.test(prop)) return prop; // GLenums by name
          return (...args: unknown[]) => {
            if (!this.lean || prop === "bufferData") this.calls.push({ name: prop, args });
            return {};
          };
        },
      },
    ) as WebGL2RenderingContext;
  }
  named(name: string): GlCall[] {
    return this.calls.filter((c) => c.name === name);
  }
  uniform(name: string): readonly unknown[] | undefined {
    const all = this.calls.filter((c) => c.name.startsWith("uniform") && c.args[0] === name);
    return all[all.length - 1]?.args.slice(1);
  }
}

class FakeGlCanvas extends EventTarget {
  width = 0;
  height = 0;
  style = { cssText: "", display: "" };
  readonly gl = new FakeGl();
  getContext(type: string): WebGL2RenderingContext | null {
    return type === "webgl2" ? this.gl.api : null;
  }
}

/** A 2D context that records the path the engine strokes and the clip it sets. */
class Fake2d {
  vertices = 0;
  minY = Infinity;
  maxY = -Infinity;
  ys: number[] = [];
  /** Device (x, y) of each path vertex, kept with `keepYs` (ZM-004). */
  points: [number, number][] = [];
  keepYs = false;
  clipRect: [number, number, number, number] | null = null;
  pendingRect: [number, number, number, number] | null = null;
  /** Path vertices placed before any clip was set: none may be. */
  unclipped = 0;
  strokes = 0;
  lineWidth = 1;
  lineJoin = "";
  miterLimit = 0;
  strokeStyle = "";
  fillStyle = "";
  setTransform(): void {}
  clearRect(): void {}
  save(): void {}
  restore(): void {
    this.clipRect = null;
  }
  beginPath(): void {}
  rect(x: number, y: number, w: number, h: number): void {
    this.pendingRect = [x, y, w, h];
  }
  clip(): void {
    this.clipRect = this.pendingRect;
  }
  private vertex(y: number, x = NaN): void {
    this.vertices++;
    if (this.keepYs) this.points.push([x, y]);
    if (this.clipRect === null) this.unclipped++;
    if (y < this.minY) this.minY = y;
    if (y > this.maxY) this.maxY = y;
    if (this.keepYs) this.ys.push(y);
  }
  moveTo(x: number, y: number): void {
    this.vertex(y, x);
  }
  lineTo(x: number, y: number): void {
    this.vertex(y, x);
  }
  stroke(): void {
    this.strokes++;
  }
  reset(): void {
    this.vertices = 0;
    this.minY = Infinity;
    this.maxY = -Infinity;
    this.ys = [];
    this.points = [];
    this.unclipped = 0;
  }
}

class Fake2dCanvas {
  width = 0;
  height = 0;
  readonly ctx = new Fake2d();
  getContext(type: string): Fake2d | null {
    return type === "2d" ? this.ctx : null;
  }
}

interface Harness {
  readonly engine: ChartEngine;
  /** Sample vertices the engine drew in its last draw (line points, gaps excluded). */
  drawnSamples(): number;
  /** Every Y value the engine drew in its last draw, in data units. */
  drawnYs(): Float64Array;
}

const W = 800;
const H = 400;

function webglHarness(): Harness & { gl: FakeGl } {
  const canvas = new FakeGlCanvas();
  const engine = new WebGL2Engine(canvas as unknown as HTMLCanvasElement, { onUnavailable: () => {} });
  const gl = canvas.gl;
  // The packed point buffer of the last upload holds (x, y, valid) per point;
  // a valid point is a sample vertex of the drawn line.
  const lastPoints = () => gl.uploads[gl.uploads.length - 1] ?? new Float32Array(0);
  return {
    engine,
    gl,
    drawnSamples: () => {
      const p = lastPoints();
      let n = 0;
      for (let i = 2; i < p.length; i += FLOATS_PER_POINT) if (p[i] === 1) n++;
      return n;
    },
    drawnYs: () => {
      const p = lastPoints();
      const out: number[] = [];
      for (let i = 1; i < p.length; i += FLOATS_PER_POINT) if (p[i + 1] === 1) out.push(p[i] as number);
      return Float64Array.from(out);
    },
  };
}

function canvasHarness(): Harness & { ctx: Fake2d } {
  const canvas = new Fake2dCanvas();
  const engine = new Canvas2DEngine(canvas as unknown as HTMLCanvasElement);
  const ctx = canvas.ctx;
  ctx.keepYs = true;
  return {
    engine,
    ctx,
    drawnSamples: () => ctx.vertices,
    drawnYs: () => {
      // Device Y back to data Y through the engine's own layout.
      const { rect, yRange } = engine.getLayout();
      return Float64Array.from(ctx.ys, (py) => yRange.max - ((py - rect.y) / rect.h) * (yRange.max - yRange.min));
    },
  };
}

const ENGINES = [
  ["webgl2", webglHarness],
  ["canvas2d", canvasHarness],
] as const;

function series(n: number, f: (i: number) => number, dt = 1e-3): ChartData {
  return {
    x: Float64Array.from({ length: n }, (_, i) => i * dt),
    ys: [Float64Array.from({ length: n }, (_, i) => f(i))],
    length: n,
    series: [{ color: C1, visible: true }],
  };
}

const auto = (xRange: Range | null): Viewport => ({ xRange, yRange: null, yMode: "window_auto", isLive: false });

afterEach(() => {
  vi.unstubAllGlobals();
});

// ── The suite, unmodified for both engines ─────────────────────────────

describe.each(ENGINES)("engine conformance: %s (GR-002)", (_name, make) => {
  it("GR-001: 1,000,000 in-window samples draw 1,000,000 vertices (no decimation)", () => {
    const h = make();
    h.engine.resize(W, H);
    const n = 1_000_000;
    h.engine.update(series(n, (i) => Math.sin(i * 0.01) + i * 1e-6), auto(null));
    expect(h.drawnSamples()).toBe(n);
    h.engine.dispose();
  });

  it("GR-001: a single-sample spike is drawn at full amplitude at every zoom level containing it", () => {
    const h = make();
    h.engine.resize(W, H);
    const n = 200_000;
    const spikeAt = 123_457;
    const data = series(n, (i) => (i === spikeAt ? 1000 : Math.sin(i * 0.37)));
    const t = spikeAt * 1e-3;
    // From the whole 200 s down to the 0.1 s minimum span, spike off-centre.
    for (const span of [200, 50, 10, 1, 0.1]) {
      const xRange = span >= 200 ? null : { min: t - span * 0.3, max: t + span * 0.7 };
      h.engine.update({ ...data, dirty: true }, auto(xRange));
      const ys = h.drawnYs();
      let max = -Infinity;
      for (const v of ys) max = Math.max(max, v);
      expect(max, `span ${span} s`).toBeCloseTo(1000, 3);
      expect(h.engine.getLayout().yRange.max).toBeGreaterThanOrEqual(1000);
    }
    h.engine.dispose();
  });

  it("GR-002: identical input gives the identical plot rectangle, ticks, viewport and coordinate mapping", () => {
    const h = make();
    const ref = canvasHarness();
    for (const e of [h.engine, ref.engine]) {
      e.resize(640, 360);
      e.update(series(5000, (i) => 20 + 5 * Math.cos(i / 300)), auto({ min: 1, max: 3.5 }));
    }
    const a = h.engine.getLayout();
    const b = ref.engine.getLayout();
    for (const k of ["x", "y", "w", "h"] as const) expect(Math.abs(a.rect[k] - b.rect[k])).toBeLessThanOrEqual(1);
    expect(a.xTicks).toEqual(b.xTicks);
    expect(a.yTicks).toEqual(b.yTicks);
    expect(h.engine.getViewport()).toEqual(ref.engine.getViewport());
    const p = { x: 123.4, y: 56.7 };
    expect(h.engine.screenToData(p)).toEqual(ref.engine.screenToData(p));
    const d = h.engine.screenToData(p);
    const back = h.engine.dataToScreen(d);
    expect(back.x).toBeCloseTo(p.x, 6);
    expect(back.y).toBeCloseTo(p.y, 6);
    h.engine.dispose();
    ref.engine.dispose();
  });

  it("GR-002: the handle owns no policy: a locked Y range is kept, window-auto fits the window, hidden series are skipped", () => {
    const h = make();
    h.engine.resize(W, H);
    const data: ChartData = {
      x: [0, 1, 2, 3, 4],
      ys: [
        [1, 2, 3, 4, 5],
        [100, 100, 100, 100, 100],
      ],
      length: 5,
      series: [
        { color: C1, visible: true },
        { color: C2, visible: false },
      ],
    };
    h.engine.update(data, { xRange: { min: 1, max: 3 }, yRange: { min: -7, max: 7 }, yMode: "manual_locked", isLive: false });
    expect(h.engine.getViewport().yRange).toEqual({ min: -7, max: 7 });
    expect(h.engine.getViewport().yMode).toBe("manual_locked");
    h.engine.setViewport(auto({ min: 1, max: 3 }));
    const y = h.engine.getViewport().yRange as Range;
    // In-window rows 1..3 of the visible series only: 2..4 padded 10 %.
    expect(y.min).toBeCloseTo(1.8, 9);
    expect(y.max).toBeCloseTo(4.2, 9);
    h.engine.setCursor({ x: 10, y: 10 });
    h.engine.count("probe");
    h.engine.gauge("rows", 5);
    h.engine.note("info", "probe", "hello");
    const diag = h.engine.getDiagnostics();
    expect(diag.counters["probe"]).toBe(1);
    expect(diag.counters["rows"]).toBe(5);
    expect(diag.entries.map((e) => e.message)).toContain("hello");
    expect(Object.keys(diag.phases).sort()).toEqual(["draw", "overlay", "pack", "upload"]);
    h.engine.dispose();
  });
});

// ── GPU-specific acceptance ─────────────────────────────────────────────

describe("bounds-uniform projection and plot-rect clip (GR-004)", () => {
  it("a viewport change with unchanged data uploads nothing: pan and zoom are one uniform write", () => {
    const h = webglHarness();
    h.engine.resize(W, H);
    // As the plot feeds it (LM-003): the shown window plus its guard band.
    h.engine.update(series(10_000, (i) => Math.sin(i / 50)), auto({ min: 1, max: 9 }));
    const uploads = () => h.gl.named("bufferSubData").length + h.gl.named("bufferData").length;
    const before = uploads();
    const draws = h.gl.named("drawArraysInstanced").length;
    const bounds: unknown[] = [];
    const views = [
      { min: 2.5, max: 8.5 }, // pan
      { min: 3, max: 7 }, // zoom in
      { min: 0, max: 10 }, // zoom out to the whole data
      { min: 0.001, max: 0.101 }, // the minimum span at the first sample
    ];
    for (const r of views) {
      h.engine.setViewport(auto(r));
      bounds.push(h.gl.uniform("uBounds"));
    }
    expect(h.gl.named("drawArraysInstanced").length - draws).toBe(views.length);
    expect(uploads()).toBe(before);
    // Each draw wrote a different bounds uniform: that is the whole change.
    expect(new Set(bounds.map((b) => JSON.stringify(b))).size).toBe(views.length);
    expect(h.engine.getDiagnostics().counters["cacheHits"]).toBe(views.length);
    h.engine.dispose();
  });

  it("with more history than the window, a pan or zoom inside the ±15 % guard band uploads nothing", () => {
    const h = webglHarness();
    h.engine.resize(W, H);
    h.engine.update(series(100_000, (i) => Math.sin(i / 50)), auto({ min: 40, max: 50 }));
    const uploads = () => h.gl.named("bufferSubData").length + h.gl.named("bufferData").length;
    const before = uploads();
    for (const r of [
      { min: 41, max: 51 },
      { min: 39, max: 49 },
      { min: 42, max: 48 },
    ]) {
      h.engine.setViewport(auto(r));
    }
    expect(uploads()).toBe(before);
    h.engine.dispose();
  });

  it.each([1, 1.25, 1.5, 2])("no series pixel outside the plot rectangle at DPR %s", (dpr) => {
    vi.stubGlobal("window", { devicePixelRatio: dpr });
    const gl = webglHarness();
    const cv = canvasHarness();
    for (const h of [gl, cv]) {
      h.engine.resize(733, 411);
      // Data well beyond the shown window on every side.
      h.engine.update(series(2000, (i) => (i % 2 === 0 ? -50 : 50)), {
        xRange: { min: 0.5, max: 1.5 },
        yRange: { min: -10, max: 10 },
        yMode: "manual_locked",
        isLive: false,
      });
    }
    const { rect } = gl.engine.getLayout();
    const total = Math.round(411 * dpr);
    // WebGL2: every series draw is scissored to the device plot rectangle,
    // whose pixels all touch the CSS rectangle.
    const dev = deviceRect(rect, 411, dpr);
    const scissors = gl.gl.named("scissor").map((c) => c.args);
    expect(scissors).toEqual([[dev.x, dev.y, dev.w, dev.h]]);
    const enables = gl.gl.calls.filter((c) => c.name === "enable" && c.args[0] === "SCISSOR_TEST");
    expect(enables.length).toBeGreaterThan(0);
    const draw = gl.gl.calls.findIndex((c) => c.name === "drawArraysInstanced");
    const scissorAt = gl.gl.calls.findIndex((c) => c.name === "scissor");
    expect(scissorAt).toBeGreaterThanOrEqual(0);
    expect(scissorAt).toBeLessThan(draw);
    expect(dev.x).toBeGreaterThanOrEqual(Math.floor(rect.x * dpr));
    expect(dev.x + dev.w).toBeLessThanOrEqual(Math.ceil((rect.x + rect.w) * dpr));
    const topRow = total - (dev.y + dev.h); // GL origin is bottom-left
    expect(topRow).toBeGreaterThanOrEqual(Math.floor(rect.y * dpr));
    expect(total - dev.y).toBeLessThanOrEqual(Math.ceil((rect.y + rect.h) * dpr));
    // Canvas2D: the path is clipped to the same rectangle before any vertex.
    expect(cv.ctx.unclipped).toBe(0);
    expect(cv.ctx.vertices).toBeGreaterThan(0);
    const c = cv.engine.getLayout().rect;
    expect(c).toEqual(rect);
    gl.engine.dispose();
    cv.engine.dispose();
  });
});

describe("allocation policy over an hour of frames (GR-005)", () => {
  it("1 h at 60 Hz: after warm-up, reallocations equal capacity changes and GPU memory grows < 10 %", () => {
    const h = webglHarness();
    h.gl.lean = true;
    h.engine.resize(W, H);
    const frames = 60 * 60 * 60;
    const warmup = 60 * 60; // the first minute
    const dt = 0.01; // 100 Hz signal
    // A live window whose row count wanders between 900 and 1,100 rows.
    const maxRows = 1100;
    const x = new Float64Array(maxRows);
    const y = new Float64Array(maxRows);
    let expectedCap = 64;
    let capChanges = 0;
    let reallocsAtWarmup = 0;
    let bytesAtWarmup = 0;
    const gpuBytes = () => {
      const sizes = h.gl.named("bufferData").map((c) => c.args[1]).filter((v): v is number => typeof v === "number");
      return sizes[sizes.length - 1] ?? 0;
    };
    for (let f = 0; f < frames; f++) {
      const rows = 1000 + Math.round(100 * Math.sin(f / 997) * Math.cos(f / 61));
      const t0 = f * (1 / 60);
      for (let i = 0; i < rows; i++) {
        x[i] = t0 + i * dt;
        y[i] = Math.sin(x[i] as number);
      }
      h.engine.update(
        { x, ys: [y], length: rows, series: [{ color: C1, visible: true }], dirty: true },
        auto({ min: t0, max: t0 + (rows - 1) * dt }),
      );
      // The policy the engine must follow: need = (rows + 2) points of 3 floats.
      const next = nextCapacity(expectedCap, (rows + 2) * FLOATS_PER_POINT) as number;
      if (next !== expectedCap && f >= warmup) capChanges++;
      expectedCap = next;
      if (f === warmup - 1) {
        reallocsAtWarmup = h.engine.getDiagnostics().counters["reallocations"] ?? 0;
        bytesAtWarmup = gpuBytes();
      }
    }
    const reallocs = (h.engine.getDiagnostics().counters["reallocations"] ?? 0) - reallocsAtWarmup;
    expect(reallocs).toBe(capChanges);
    expect(gpuBytes()).toBeLessThan(bytesAtWarmup * 1.1);
    expect(h.engine.getDiagnostics().counters["uploads"]).toBe(frames);
    h.engine.dispose();
  }, 60_000);

  it("a series above the 50M-float cap is refused with a logged error and no crash", () => {
    const h = webglHarness();
    h.engine.resize(W, H);
    const n = Math.ceil(MAX_FLOATS / FLOATS_PER_POINT) + 10;
    // A lazily computed 16.7M-row series: no 130 MB arrays for the test.
    const lazy = (f: (i: number) => number) =>
      new Proxy({ length: n }, {
        get: (_t, p) => (p === "length" ? n : typeof p === "string" ? f(Number(p)) : undefined),
      });
    const data: ChartData = {
      x: lazy((i) => i * 1e-3),
      ys: [lazy((i) => i % 7)],
      length: n,
      series: [{ color: C1, visible: true }],
    };
    expect(() =>
      h.engine.update(data, { xRange: null, yRange: { min: 0, max: 7 }, yMode: "manual_locked", isLive: false }),
    ).not.toThrow();
    const errors = h.engine.getDiagnostics().entries.filter((e) => e.level === "error" && e.context === "alloc");
    expect(errors).toHaveLength(1);
    expect(errors[0]?.message).toMatch(/above the 50M cap/);
    expect(h.gl.named("bufferData")).toHaveLength(1); // the line template only
    // The engine still draws the next, smaller series.
    h.engine.update(series(100, (i) => i), auto(null));
    expect(h.drawnSamples()).toBe(100);
    h.engine.dispose();
  });
});

describe("strokes wider than 1 px from triangles (GR-007)", () => {
  it.each([1, 2])("a 3 px stroke is a triangle strip 3 device px wide at DPR %s, never a native line width", (dpr) => {
    vi.stubGlobal("window", { devicePixelRatio: dpr });
    const h = webglHarness();
    h.engine.resize(W, H);
    h.engine.setOptions({ lineWidth: 3, markers: false });
    h.engine.update(series(100, (i) => i % 2), auto(null));
    // A driver clamping native width to 1.0 has no say: no lineWidth call, no LINES.
    expect(h.gl.named("lineWidth")).toHaveLength(0);
    const draws = h.gl.named("drawArraysInstanced");
    expect(draws.length).toBeGreaterThan(0);
    for (const d of draws) expect(d.args[0]).toBe("TRIANGLES");
    expect(h.gl.named("drawArrays").filter((d) => d.args[0] === "LINES" || d.args[0] === "LINE_STRIP")).toHaveLength(0);
    const half = h.gl.uniform("uHalf")?.[0] as number;
    expect(half).toBe((3 * dpr) / 2);
    // The shader's geometry (mirrored on the CPU) for a horizontal segment:
    // the quad spans the half-width on each side, 3 CSS px = 3 × DPR device px.
    const pt = (x: number, valid = true): LinePoint => ({ x, y: 0, valid });
    const verts = [0, 1, 2, 3, 4, 5].map((v) => segmentVertex(pt(0, false), pt(10), pt(50), pt(60, false), v, half));
    const ys = verts.map((p) => p?.y as number);
    const measured = Math.max(...ys) - Math.min(...ys);
    expect(Math.abs(measured - 3 * dpr)).toBeLessThanOrEqual(1);
    h.engine.dispose();
  });
});

describe.each(ENGINES)("line through captured samples only: %s (GR-022)", (_name, make) => {
  // Two signals on one time axis: this one is captured on even rows and only
  // holds its value on the odd rows (the other signal's timestamps).
  const n = 1000;
  const held: ChartData = {
    x: Float64Array.from({ length: n }, (_, i) => i * 1e-3),
    ys: [Float64Array.from({ length: n }, (_, i) => (Math.floor(i / 2) % 2 === 0 ? 0 : 10))],
    marks: [Uint8Array.from({ length: n }, (_, i) => (i % 2 === 0 ? 1 : 0))],
    length: n,
    series: [{ color: C1, visible: true }],
  };

  it("draws a vertex at every captured sample and none at held rows", () => {
    const h = make();
    h.engine.resize(W, H);
    h.engine.update(held, auto(null));
    // The 500 captured rows; the held newest row is not a vertex.
    expect(h.drawnSamples()).toBe(n / 2);
    h.engine.dispose();
  });

  it("zoomed between two samples, the segment joining them is still drawn", () => {
    const h = make();
    h.engine.resize(W, H);
    // A window inside rows 500..502: only the held row 501 is in it.
    h.engine.update(held, auto({ min: 0.5003, max: 0.5007 }));
    const ys = Array.from(h.drawnYs());
    expect(ys.length).toBeGreaterThanOrEqual(2);
    expect(ys).toContain(0);
    expect(ys).toContain(10);
    h.engine.dispose();
  });
});

/**
 * GR-022/GR-023 acceptance: `a` captured at 10 Hz, alone on its own axis, and
 * on the shared axis with `b` at 7 Hz (rows of b hold a's value, mask 0).
 */
function sharedAxis(withB: boolean): ChartData {
  const ta = Array.from({ length: 50 }, (_, i) => i * 0.1);
  const tb = withB ? Array.from({ length: 70 }, (_, j) => j * 0.07 + 0.003) : [];
  const t = [...new Set([...ta, ...tb])].sort((p, q) => p - q);
  const fa = (v: number) => 20 + 10 * Math.sin(v * 2);
  const y = new Float64Array(t.length);
  const m = new Uint8Array(t.length);
  let held = NaN;
  t.forEach((v, i) => {
    if (ta.includes(v)) {
      held = fa(v);
      m[i] = 1;
    }
    y[i] = held;
  });
  return {
    x: Float64Array.from(t),
    ys: [y],
    marks: [m],
    length: t.length,
    series: [{ color: C1, visible: true }],
  };
}

describe.each([["linear"], ["step"]] as const)("one signal's curve, %s (GR-022, GR-023)", (interpolation) => {
  const view = auto({ min: 0, max: 4.9 });
  const draw = (make: () => Harness, data: ChartData) => {
    const h = make();
    h.engine.resize(W, H);
    h.engine.setOptions({ lineWidth: 2, markers: false, interpolation });
    h.engine.update(data, view);
    const ys = Array.from(h.drawnYs(), (v) => Math.round(v * 1e3) / 1e3);
    h.engine.dispose();
    return ys;
  };

  it.each(ENGINES)("%s: drawn the same alone and next to a 7 Hz signal", (_name, make) => {
    const alone = draw(make, sharedAxis(false));
    expect(draw(make, sharedAxis(true))).toEqual(alone);
    // Linear: one vertex per genuine sample. Step: one more per change.
    expect(alone.length).toBe(interpolation === "linear" ? 50 : 99);
  });

  it("WebGL2 and Canvas2D draw the same vertices", () => {
    const gl = draw(webglHarness, sharedAxis(true));
    const c2d = draw(canvasHarness, sharedAxis(true));
    expect(c2d.length).toBe(gl.length);
    c2d.forEach((v, i) => expect(v).toBeCloseTo(gl[i] as number, 1));
  });
});

describe.each(ENGINES)("autoscale between two samples: %s (AS-005)", (_name, make) => {
  it("the engine's own window fit keeps the segment between a slow signal's samples in range", () => {
    // Samples at 0 s (0) and 10 s (100); rows every 0.1 s in between only hold.
    const n = 101;
    const data: ChartData = {
      x: Float64Array.from({ length: n }, (_, i) => i * 0.1),
      ys: [Float64Array.from({ length: n }, (_, i) => (i === n - 1 ? 100 : 0))],
      marks: [Uint8Array.from({ length: n }, (_, i) => (i === 0 || i === n - 1 ? 1 : 0))],
      length: n,
      series: [{ color: C1, visible: true }],
    };
    for (const interpolation of ["linear", "step"] as const) {
      const h = make();
      h.engine.resize(W, H);
      h.engine.setOptions({ lineWidth: 2, markers: false, interpolation });
      h.engine.update(data, auto({ min: 4.95, max: 5.05 }));
      const { yRange } = h.engine.getLayout();
      // The curve at 4.95..5.05 s: 49.5..50.5 linear, 0 held.
      const lo = interpolation === "linear" ? 49.5 : 0;
      const hi = interpolation === "linear" ? 50.5 : 0;
      expect(yRange.min).toBeLessThanOrEqual(lo);
      expect(yRange.max).toBeGreaterThanOrEqual(hi);
      expect(yRange.max - yRange.min).toBeLessThan(interpolation === "linear" ? 2 : 1.1);
      h.engine.dispose();
    }
  });
});

describe("WebGL2 sample markers from triangles (GR-025)", () => {
  it("draws each marker as an instanced two-triangle quad, never gl.POINTS", () => {
    const h = webglHarness();
    h.engine.resize(W, H);
    h.engine.setOptions({ lineWidth: 2, markers: true });
    const n = 40;
    h.engine.update(series(n, (i) => i % 3), auto(null));
    expect(h.gl.named("drawArrays").filter((d) => d.args[0] === "POINTS")).toHaveLength(0);
    const quads = h.gl.named("drawArraysInstanced").filter((d) => d.args[2] === VERTS_PER_MARKER);
    expect(quads).toHaveLength(1);
    expect(quads[0]?.args[0]).toBe("TRIANGLES");
    expect(quads[0]?.args[3]).toBe(n);
    // The quad template sits after the line template in the one template buffer.
    const offsets = h.gl.named("vertexAttribPointer").map((c) => c.args[5]);
    expect(offsets).toContain(LINE_TEMPLATE.byteLength);
    h.engine.dispose();
  });

  it("the marker template is two triangles covering the unit square", () => {
    expect(MARKER_TEMPLATE.length).toBe(VERTS_PER_MARKER * 3);
    let area = 0;
    for (let t = 0; t < 2; t++) {
      const v = (k: number) => [MARKER_TEMPLATE[(t * 3 + k) * 3] as number, MARKER_TEMPLATE[(t * 3 + k) * 3 + 1] as number];
      const [a, b, c] = [v(0), v(1), v(2)] as [number[], number[], number[]];
      area += Math.abs(((b[0]! - a[0]!) * (c[1]! - a[1]!) - (c[0]! - a[0]!) * (b[1]! - a[1]!)) / 2);
    }
    expect(area).toBe(4); // the 2 × 2 square of corners ±1
  });
});

// ── Microsecond zoom (ZM-004) ────────────────────────────────────────────
describe("a 1 µs window an hour into a capture (ZM-004)", () => {
  // A 1 kHz ramp starting 3600 s into the session: y = sample index.
  const T0 = 3600;
  const n = 10_000;
  const ramp: ChartData = {
    x: Float64Array.from({ length: n }, (_, i) => T0 + i * 1e-3),
    ys: [Float64Array.from({ length: n }, (_, i) => i)],
    length: n,
    series: [{ color: C1, visible: true }],
  };
  // Between samples 5000 and 5001, 1 µs wide.
  const view = { min: T0 + 5.0005, max: T0 + 5.0005 + 1e-6 };

  it("WebGL2 repacks around the window, so float32 X keeps nanosecond precision", () => {
    const h = webglHarness();
    h.engine.resize(W, H);
    h.engine.update(ramp, auto(null));
    const uploadsBefore = h.gl.uploads.length;
    h.engine.setViewport(auto(view));
    expect(h.gl.uploads.length).toBeGreaterThan(uploadsBefore);
    const b = h.gl.uniform("uBounds") as number[];
    const origin = view.min - (b[0] as number);
    // The bounds the GPU gets, in float32, still span 1 µs within 0.1 %.
    const gpuSpan = Math.fround(b[2] as number) - Math.fround(b[0] as number);
    expect(Math.abs(gpuSpan - 1e-6)).toBeLessThan(1e-9);
    // Every packed sample, read back from float32, lands within 1 ns of its time.
    const p = h.gl.uploads[h.gl.uploads.length - 1] as Float32Array;
    let checked = 0;
    for (let i = 0; i < p.length; i += FLOATS_PER_POINT) {
      if (p[i + 2] !== 1) continue;
      const t = (p[i] as number) + origin;
      const k = Math.round((t - T0) * 1e3);
      expect(Math.abs(t - (ramp.x[k] as number))).toBeLessThan(1e-9);
      checked++;
    }
    expect(checked).toBeGreaterThanOrEqual(2);
    h.engine.dispose();
  });

  it("Canvas2D cuts the segment to a band round the plot and keeps its slope", () => {
    const h = canvasHarness();
    h.engine.resize(W, H);
    h.engine.update(ramp, auto(view));
    const { rect, xRange, yRange } = h.engine.getLayout();
    const pts = h.ctx.points;
    expect(pts.length).toBeGreaterThanOrEqual(2);
    for (const [px, py] of pts) {
      // Samples 5000 and 5001 lie ±400,000 px away; nothing past the band is drawn.
      expect(px).toBeGreaterThanOrEqual(rect.x - CLIP_BAND_PX - 1e-6);
      expect(px).toBeLessThanOrEqual(rect.x + rect.w + CLIP_BAND_PX + 1e-6);
      // Each vertex is still on the ramp: y = (t - T0) * 1000.
      const t = xRange.min + ((px - rect.x) / rect.w) * (xRange.max - xRange.min);
      const v = yRange.max - ((py - rect.y) / rect.h) * (yRange.max - yRange.min);
      expect(Math.abs(v - (t - T0) * 1e3)).toBeLessThan(1e-4);
    }
    h.engine.dispose();
  });

  it("clipSegment and originHolds", () => {
    expect(clipSegment(-10, 0, 10, 20, 0, 5)).toEqual([0, 10, 5, 15]);
    expect(clipSegment(-10, 0, -5, 20, 0, 5)).toBeNull();
    expect(clipSegment(1, 2, 3, 4, 0, 5)).toEqual([1, 2, 3, 4]);
    expect(originHolds(0, { min: 0, max: 1e-6 })).toBe(true);
    expect(originHolds(0, { min: ORIGIN_SPANS * 1e-6, max: (ORIGIN_SPANS + 1) * 1e-6 })).toBe(false);
  });
});
