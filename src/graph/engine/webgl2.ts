/**
 * WebGL2 engine (SRS_graphing §3). Data-space → clip-space projection from a
 * bounds uniform, so pan and zoom are one uniform write (GR-004); per-series
 * persistent buffers refilled only when the sampled signature changes or the
 * window leaves the cached ±15% slice; size-guarded uploads (GR-005); thick
 * lines as instanced triangles with mitred joins (GR-007, GR-020); sampled
 * error checks and context-loss recovery (GR-006): a restored context or, after
 * 10 s, a new canvas in place of the poisoned one, three init attempts a frame
 * apart, and Canvas2D only once the loss budget is spent.
 */
import { deviceRect } from "../layout";
import { windowSlice, lowerBound, upperBound } from "../viewport";
import { EngineBase } from "./base";
import {
  noteContextLoss,
  noteContextRecovery,
  noteFallback,
} from "../../runtime/graphStats";
import {
  DEFAULT_MARKER_FILL,
  FLOATS_PER_POINT,
  GUARD_BAND,
  LINE_TEMPLATE,
  MARKER_TEMPLATE,
  markerDiameter,
  markerHoleRatio,
  MARKER_RING_PX,
  MIN_SEGMENT_PX,
  MITER_LIMIT,
  nextCapacity,
  lineCapacity,
  packLine,
  packMarkers,
  sampledSignature,
  segmentCount,
  VERTS_PER_MARKER,
  VERTS_PER_SEGMENT,
} from "./pack";
import type { EngineCallbacks } from "./types";

// Instanced thick line (GR-007) with mitred joins (GR-020). Each instance
// reads four consecutive packed points P, A, B, C (x, y, valid) and draws the
// quad of segment A→B plus the join triangle at A from the 9-vertex template
// (pack.ts LINE_TEMPLATE). Corners are computed in screen pixels, so a miter
// stays a miter at any zoom. pack.ts segmentVertex mirrors this; keep both in
// step. In marker mode (GR-014, GR-025) aA is one captured sample per instance and
// aCorner a corner of its quad (pack.ts MARKER_TEMPLATE): two triangles, never
// gl.POINTS, which some WebKitGTK GL stacks do not rasterise at all.
const VERT = `#version 300 es
uniform vec4 uBounds;
uniform vec2 uSize;
uniform float uHalf;
uniform float uPointSize;
uniform bool uPoint;
in vec3 aP;
in vec3 aA;
in vec3 aB;
in vec3 aC;
in vec3 aCorner;
out vec2 vQuad;
const float MITER_LIMIT = ${MITER_LIMIT.toFixed(1)};
const float MIN_SEGMENT_PX = ${MIN_SEGMENT_PX};
vec2 ndc(vec2 p) {
  vec2 span = max(vec2(1e-9), uBounds.zw - uBounds.xy);
  return ((p - uBounds.xy) / span) * 2.0 - 1.0;
}
vec2 perp(vec2 v) { return vec2(-v.y, v.x); }
vec2 unit(vec2 v) {
  float l = length(v);
  return l > MIN_SEGMENT_PX ? v / l : vec2(0.0);
}
vec2 corner(vec2 n, vec2 m, bool joined) {
  if (!joined) return n * uHalf;
  vec2 s = n + m;
  float ls = length(s);
  if (ls < 1e-6) return n * uHalf;
  vec2 mit = s / ls;
  float k = dot(mit, n);
  if (k < 1.0 / MITER_LIMIT) return n * uHalf;
  return mit * (uHalf / k);
}
void main() {
  vQuad = vec2(0.0);
  if (uPoint) {
    // uPointSize: the marker's diameter in device px. The quad's corners sit
    // one radius from the sample on each axis, in screen pixels.
    if (aA.z < 0.5) {
      gl_Position = vec4(-2.0, -2.0, 0.0, 1.0);
      return;
    }
    vec2 hp = uSize * 0.5;
    vQuad = aCorner.xy;
    gl_Position = vec4((ndc(aA.xy) * hp + aCorner.xy * (uPointSize * 0.5)) / hp, 0.0, 1.0);
    return;
  }
  if (aA.z < 0.5 || aB.z < 0.5) {
    gl_Position = vec4(-2.0, -2.0, 0.0, 1.0);
    return;
  }
  vec2 hs = uSize * 0.5;
  vec2 a = ndc(aA.xy) * hs;
  vec2 b = ndc(aB.xy) * hs;
  vec2 t1 = unit(b - a);
  // A sub-MIN_SEGMENT_PX segment (dense or held rows) has no reliable
  // direction: it is still drawn, along +X with square ends and no joins, so
  // a dense flat run stays a continuous stroke.
  bool tiny = t1 == vec2(0.0);
  if (tiny) t1 = vec2(1.0, 0.0);
  vec2 n1 = perp(t1);
  bool atB = aCorner.x > 0.5;
  vec2 e = atB ? b : a;
  vec2 tn = atB ? unit(ndc(aC.xy) * hs - b) : unit(a - ndc(aP.xy) * hs);
  bool joined = !tiny && (atB ? aC.z > 0.5 : aP.z > 0.5) && tn != vec2(0.0);
  vec2 nn = perp(tn);
  vec2 off;
  if (aCorner.z < 0.5) {
    off = corner(n1, nn, joined) * aCorner.y;
  } else if (!joined) {
    off = vec2(0.0);
  } else {
    float turn = tn.x * t1.y - tn.y * t1.x;
    float outer = (turn > 0.0 ? -1.0 : 1.0) * abs(aCorner.y);
    off = (aCorner.z < 1.5 ? corner(nn, n1, true) : corner(n1, nn, true)) * outer;
  }
  gl_Position = vec4((e + off) / hs, 0.0, 1.0);
}`;

const FRAG = `#version 300 es
precision mediump float;
uniform vec4 uColor;
uniform vec4 uFill;
uniform bool uPoint;
uniform float uHole;
in vec2 vQuad;
out vec4 outColor;
void main() {
  float alpha = 1.0;
  vec3 rgb = uColor.rgb;
  if (uPoint) {
    // GR-014: a ring in the series colour around a hole of plot background.
    float r = length(vQuad);
    if (r > 1.0) discard;
    float aa = max(fwidth(r), 1e-3);
    alpha = 1.0 - smoothstep(1.0 - aa, 1.0, r);
    rgb = mix(uFill.rgb, uColor.rgb, smoothstep(uHole - aa, uHole, r));
  }
  outColor = vec4(rgb, uColor.a * alpha);
}`;

const ERROR_SAMPLE_EVERY = 300;
const MAX_SAMPLED_ERRORS = 50;
const MAX_DRAW_EXCEPTIONS = 3;
/** Losses recovered before the chart gives up on WebGL2 (GR-006). */
export const LOSS_BUDGET = 3;
/** A lost context not restored by then is re-created on a new canvas (GR-006). */
export const FORCED_REINIT_MS = 10_000;
/** Silent-loss poll (GR-006: detected within 30 s). */
export const WATCHDOG_MS = 30_000;
/** Re-init attempts, one animation frame apart, before falling back (GR-006). */
export const INIT_ATTEMPTS = 3;
/** Stable rendering that forgives one counted loss (GR-006, §2). */
export const LOSS_DECAY_MS = 60_000;
const CONTEXT_ATTRS: WebGLContextAttributes = { antialias: true, premultipliedAlpha: false };
const POINT_ATTRS = ["aP", "aA", "aB", "aC"] as const;

/**
 * ZM-004: how far, in window spans, the window may move from the origin its
 * slice was packed at before the float32 offsets lose sub-pixel precision
 * (float32 keeps ~7 digits: 1000 spans leaves ~1e-4 span, a tenth of a pixel
 * on a 1000 px plot).
 */
export const ORIGIN_SPANS = 1000;

/** True while float32 X relative to `origin` still resolves `range` (ZM-004). */
export function originHolds(origin: number, range: { min: number; max: number }): boolean {
  const span = range.max - range.min;
  const far = Math.max(Math.abs(range.min - origin), Math.abs(range.max - origin));
  return far <= span * ORIGIN_SPANS;
}

interface SeriesGpu {
  buffer: WebGLBuffer | null;
  /** Bytes allocated on the GPU; zeroed on context loss (§3.6). */
  gpuBytes: number;
  staging: Float32Array;
  floats: number;
  origin: number;
  sliceMin: number;
  sliceMax: number;
  signature: string;
  /** Point vertices, one per captured sample in the slice (GR-014). */
  markerBuffer: WebGLBuffer | null;
  markerGpuBytes: number;
  markerStaging: Float32Array;
  markerFloats: number;
  /** The slice above was packed with markers on. */
  markersPacked: boolean;
}

export interface WebGL2EngineOptions {
  /** Makes the replacement canvas for a poisoned one (tests inject a fake). */
  readonly createCanvas?: () => HTMLCanvasElement;
}

/** Throwaway-context probe (§2.2). */
export function probeWebGL2(): boolean {
  try {
    const c = document.createElement("canvas");
    const gl = c.getContext("webgl2");
    const ok = gl !== null && !gl.isContextLost();
    gl?.getExtension("WEBGL_lose_context")?.loseContext();
    return ok;
  } catch {
    return false;
  }
}

function parseColor(css: string): [number, number, number, number] {
  const m = /^#([0-9a-f]{6})$/i.exec(css.trim());
  if (m) {
    const n = parseInt(m[1] as string, 16);
    return [((n >> 16) & 255) / 255, ((n >> 8) & 255) / 255, (n & 255) / 255, 1];
  }
  return [0.345, 0.651, 1, 1];
}

/** One animation frame later; a 16 ms timer where there are no frames. */
function nextFrame(cb: () => void): () => void {
  if (typeof requestAnimationFrame === "function") {
    const id = requestAnimationFrame(() => cb());
    return () => cancelAnimationFrame(id);
  }
  const id = setTimeout(cb, 16);
  return () => clearTimeout(id);
}

export class WebGL2Engine extends EngineBase {
  readonly kind = "webgl2" as const;
  private gl: WebGL2RenderingContext;
  /** The canvas drawn into: the host's, or the replacement of a poisoned one. */
  private canvas: HTMLCanvasElement;
  private readonly hostCanvas: HTMLCanvasElement;
  /** Replacement canvases this engine inserted, removed on dispose. */
  private replacements: HTMLCanvasElement[] = [];
  private program: WebGLProgram | null = null;
  private vao: WebGLVertexArrayObject | null = null;
  private template: WebGLBuffer | null = null;
  private loc: Record<string, WebGLUniformLocation | null> = {};
  private attr: Record<string, number> = {};
  private series: SeriesGpu[] = [];
  private available = true;
  private gaveUp = false;
  private draws = 0;
  private sampledErrors = 0;
  private drawExceptions = 0;
  private losses = 0;
  private reinitTimer: ReturnType<typeof setTimeout> | null = null;
  private cancelAttempt: (() => void) | null = null;
  private watchdog: ReturnType<typeof setInterval> | null = null;
  /**
   * Start of the current stretch of stable rendering (Date.now ms): set at
   * init and each recovery, restarted by a draw exception or a forgiveness,
   * cleared while the context is lost.
   */
  private stableSince: number | null = null;
  private readonly createCanvas: () => HTMLCanvasElement;

  constructor(
    canvas: HTMLCanvasElement,
    private readonly callbacks: EngineCallbacks,
    options: WebGL2EngineOptions = {},
  ) {
    super("webgl2");
    this.hostCanvas = canvas;
    this.canvas = canvas;
    this.createCanvas = options.createCanvas ?? (() => this.hostCanvas.ownerDocument.createElement("canvas"));
    const gl = canvas.getContext("webgl2", CONTEXT_ATTRS);
    if (!gl || gl.isContextLost()) {
      super.dispose();
      throw new Error("WebGL2 context unavailable");
    }
    this.gl = gl;
    try {
      this.init();
    } catch (err) {
      super.dispose();
      throw err;
    }
    this.listen(canvas);
    // Some drivers lose a context without dispatching the event (§3.6).
    this.watchdog = setInterval(() => {
      if (this.available && this.gl.isContextLost()) {
        this.diag.log("warn", "watchdog", "silent context loss detected");
        this.handleLoss();
      }
    }, WATCHDOG_MS);
    this.stableSince = Date.now();
  }

  private listen(canvas: HTMLCanvasElement): void {
    canvas.addEventListener("webglcontextlost", this.onLost);
    canvas.addEventListener("webglcontextrestored", this.onRestored);
  }

  private unlisten(canvas: HTMLCanvasElement): void {
    canvas.removeEventListener("webglcontextlost", this.onLost);
    canvas.removeEventListener("webglcontextrestored", this.onRestored);
  }

  private init(): void {
    const { gl } = this;
    const compile = (type: number, src: string) => {
      const sh = gl.createShader(type);
      if (!sh) throw new Error("createShader failed");
      gl.shaderSource(sh, src);
      gl.compileShader(sh);
      if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) {
        throw new Error(`shader compile: ${gl.getShaderInfoLog(sh) ?? "unknown"}`);
      }
      return sh;
    };
    const prog = gl.createProgram();
    if (!prog) throw new Error("createProgram failed");
    gl.attachShader(prog, compile(gl.VERTEX_SHADER, VERT));
    gl.attachShader(prog, compile(gl.FRAGMENT_SHADER, FRAG));
    gl.linkProgram(prog);
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) {
      throw new Error(`program link: ${gl.getProgramInfoLog(prog) ?? "unknown"}`);
    }
    this.program = prog;
    for (const u of ["uBounds", "uSize", "uHalf", "uPointSize", "uColor", "uPoint", "uFill", "uHole"]) {
      this.loc[u] = gl.getUniformLocation(prog, u);
    }
    for (const a of [...POINT_ATTRS, "aCorner"]) this.attr[a] = gl.getAttribLocation(prog, a);
    this.vao = gl.createVertexArray();
    const template = gl.createBuffer();
    if (!template) throw new Error("createBuffer failed");
    gl.bindBuffer(gl.ARRAY_BUFFER, template);
    const templates = new Float32Array(LINE_TEMPLATE.length + MARKER_TEMPLATE.length);
    templates.set(LINE_TEMPLATE, 0);
    templates.set(MARKER_TEMPLATE, LINE_TEMPLATE.length);
    gl.bufferData(gl.ARRAY_BUFFER, templates, gl.STATIC_DRAW);
    this.template = template;
    this.series = [];
    this.dataChanged = true;
    this.diag.log("info", "init", "webgl2 engine ready");
  }

  private onLost = (e: Event): void => {
    e.preventDefault();
    this.handleLoss();
  };

  private handleLoss(): void {
    if (!this.available || this.gaveUp) return;
    this.available = false;
    this.losses += 1;
    this.stableSince = null;
    noteContextLoss();
    // Drop handles and zero recorded sizes so the next sync allocates afresh
    // instead of writing a subrange into a dead buffer.
    for (const s of this.series) {
      s.buffer = null;
      s.gpuBytes = 0;
      s.markerBuffer = null;
      s.markerGpuBytes = 0;
      s.markersPacked = false;
      s.signature = "";
    }
    this.program = null;
    this.vao = null;
    this.template = null;
    this.sampledErrors = 0;
    this.drawExceptions = 0;
    this.diag.log("warn", "context", `context lost (${this.losses}/${LOSS_BUDGET})`);
    if (this.losses > LOSS_BUDGET) {
      this.fallBack(`context lost more than ${LOSS_BUDGET} times`);
      return;
    }
    this.reinitTimer = setTimeout(() => {
      this.reinitTimer = null;
      this.diag.log("warn", "context", "no restore within 10 s: forced re-init on a new canvas");
      this.recover("replace", 1);
    }, FORCED_REINIT_MS);
  }

  private onRestored = (): void => {
    if (this.available || this.gaveUp) return;
    if (this.reinitTimer !== null) clearTimeout(this.reinitTimer);
    this.reinitTimer = null;
    this.diag.log("info", "context", "context restored");
    this.recover("restored", 1);
  };

  /**
   * GR-006: re-initialises WebGL2, on the restored context or on a fresh
   * canvas that replaces the poisoned one; a failed attempt is retried one
   * animation frame later on a fresh canvas, up to INIT_ATTEMPTS, then the
   * chart falls back to Canvas2D.
   */
  private recover(mode: "restored" | "replace", attempt: number): void {
    this.cancelAttempt = null;
    if (this.gaveUp) return;
    try {
      if (mode === "replace" || this.gl.isContextLost()) this.replaceCanvas();
      this.init();
      this.available = true;
      this.stableSince = Date.now();
      noteContextRecovery();
      this.diag.count("contextRecoveries");
      this.diag.log(
        "info",
        "context",
        `webgl2 re-initialised (${mode === "replace" ? "new canvas" : "restored context"}, attempt ${attempt}/${INIT_ATTEMPTS})`,
      );
      // LM-001: a host with a render loop repaints through a handle call.
      if (this.callbacks.onRecovered) this.callbacks.onRecovered();
      else this.draw();
    } catch (err) {
      this.diag.log("error", "context", `re-init attempt ${attempt}/${INIT_ATTEMPTS} failed`, err);
      if (attempt >= INIT_ATTEMPTS) {
        this.fallBack(`re-init failed ${INIT_ATTEMPTS} times`);
        return;
      }
      this.cancelAttempt = nextFrame(() => this.recover("replace", attempt + 1));
    }
  }

  /** Poisoned-canvas replacement (§3.6): a new canvas in the old one's place. */
  private replaceCanvas(): void {
    const old = this.canvas;
    const next = this.createCanvas();
    next.width = old.width;
    next.height = old.height;
    const gl = next.getContext("webgl2", CONTEXT_ATTRS);
    if (!gl || gl.isContextLost()) throw new Error("no WebGL2 context on the replacement canvas");
    next.style.cssText = old.style.cssText;
    next.className = old.className;
    const testId = old.getAttribute("data-testid");
    if (testId !== null) next.setAttribute("data-testid", testId);
    old.parentNode?.insertBefore(next, old.nextSibling);
    this.unlisten(old);
    if (old === this.hostCanvas) {
      old.style.display = "none";
      old.removeAttribute("data-testid");
    } else {
      old.remove();
      this.replacements = this.replacements.filter((c) => c !== old);
    }
    this.replacements.push(next);
    this.canvas = next;
    this.gl = gl;
    this.listen(next);
    this.diag.count("canvasReplacements");
    this.diag.log("info", "context", "replaced the poisoned canvas");
  }

  private fallBack(reason: string): void {
    if (this.gaveUp) return;
    this.gaveUp = true;
    this.available = false;
    noteFallback();
    this.diag.log("error", "context", `falling back to canvas2d: ${reason}`);
    this.callbacks.onUnavailable(reason);
  }

  /** Debug hook (WEBGL_lose_context): forces a context loss. */
  forceContextLoss(): boolean {
    if (!this.available) return false;
    const ext = this.gl.getExtension("WEBGL_lose_context");
    if (!ext) return false;
    ext.loseContext();
    return true;
  }

  protected override onResize(): void {
    const dpr = this.dpr;
    this.canvas.width = Math.max(1, Math.round(this.width * dpr));
    this.canvas.height = Math.max(1, Math.round(this.height * dpr));
  }

  protected draw(): void {
    if (!this.available || this.program === null) return;
    try {
      this.drawInner();
      this.drawExceptions = 0;
      this.forgiveIfStable();
    } catch (err) {
      this.drawExceptions += 1;
      this.stableSince = Date.now();
      this.diag.log("error", "draw", "draw threw", err);
      if (this.drawExceptions >= MAX_DRAW_EXCEPTIONS) this.fallBack("three consecutive draw exceptions");
    }
  }

  /**
   * GR-006 loss decay: a transient loss an hour ago must not count against an
   * all-day session, but a loss must not be forgiven by the clock alone. A
   * successful draw that ends 60 s of rendering without a loss, recovery or
   * draw exception forgives one counted loss and starts the next minute.
   */
  private forgiveIfStable(): void {
    if (this.losses === 0 || this.stableSince === null) return;
    const now = Date.now();
    if (now - this.stableSince < LOSS_DECAY_MS) return;
    this.losses -= 1;
    this.stableSince = now;
    this.diag.log("info", "context", `stable for 60 s: one loss forgiven (${this.losses}/${LOSS_BUDGET})`);
  }

  /** Size-guarded upload (§3.4): reallocates only when the byte size changes. */
  private upload(
    buffer: WebGLBuffer | null,
    staging: Float32Array,
    floats: number,
    gpuBytes: number,
  ): { buffer: WebGLBuffer | null; gpuBytes: number } {
    const { gl } = this;
    const buf = buffer ?? gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buf);
    const bytes = staging.byteLength;
    if (bytes !== gpuBytes) {
      gl.bufferData(gl.ARRAY_BUFFER, bytes, gl.DYNAMIC_DRAW);
      this.diag.count("reallocations");
    }
    if (floats > 0) gl.bufferSubData(gl.ARRAY_BUFFER, 0, staging, 0, floats);
    this.diag.count("uploads");
    return { buffer: buf, gpuBytes: bytes };
  }

  private syncSeries(
    index: number,
    y: ArrayLike<number>,
    mask: ArrayLike<number> | null,
    signature: string,
  ): SeriesGpu | null {
    const { x, length } = this.data;
    const { xRange } = this.layout;
    let s = this.series[index];
    if (!s) {
      s = {
        buffer: null,
        gpuBytes: 0,
        staging: new Float32Array(64),
        floats: 0,
        origin: 0,
        sliceMin: Infinity,
        sliceMax: -Infinity,
        signature: "",
        markerBuffer: null,
        markerGpuBytes: 0,
        markerStaging: new Float32Array(64),
        markerFloats: 0,
        markersPacked: false,
      };
      this.series[index] = s;
    }
    const contained =
      xRange.min >= s.sliceMin && xRange.max <= s.sliceMax && originHolds(s.origin, xRange);
    const markers = this.options.markers;
    const markersReady = !markers || (s.markersPacked && s.markerBuffer !== null);
    if (s.buffer !== null && s.signature === signature && contained && markersReady && this.data.dirty !== true) {
      this.diag.count("cacheHits");
      return s;
    }
    const t0 = performance.now();
    const { start, end } = windowSlice(x, length, xRange, GUARD_BAND);
    const step = this.options.interpolation === "step";
    const need = lineCapacity(end - start, step);
    const cap = nextCapacity(s.staging.length, need);
    if (cap === null) {
      this.diag.log("error", "alloc", `series ${index} needs ${need} floats, above the 50M cap`);
      return null;
    }
    if (cap !== s.staging.length) s.staging = new Float32Array(cap);
    // ZM-004: X is stored in float32 relative to the window's centre, so a
    // microsecond window late in a long capture keeps sub-pixel precision.
    const origin = (xRange.min + xRange.max) / 2;
    s.floats = packLine(x, y, start, end, origin, s.staging, mask, step);
    s.origin = origin;
    const pad = (xRange.max - xRange.min) * GUARD_BAND;
    s.sliceMin = start > 0 ? xRange.min - pad : -Infinity;
    s.sliceMax = end < length ? xRange.max + pad : Infinity;
    s.signature = signature;
    s.markersPacked = false;
    s.markerFloats = 0;
    if (markers) {
      const mcap = nextCapacity(s.markerStaging.length, Math.max(0, end - start) * FLOATS_PER_POINT);
      if (mcap !== null) {
        if (mcap !== s.markerStaging.length) s.markerStaging = new Float32Array(mcap);
        s.markerFloats = packMarkers(x, y, mask, start, end, origin, s.markerStaging);
        s.markersPacked = true;
      } else {
        this.diag.log("error", "alloc", `series ${index} markers above the 50M cap`);
      }
    }
    this.diag.time("pack", performance.now() - t0);

    const t1 = performance.now();
    const line = this.upload(s.buffer, s.staging, s.floats, s.gpuBytes);
    s.buffer = line.buffer;
    s.gpuBytes = line.gpuBytes;
    if (s.markersPacked) {
      const dots = this.upload(s.markerBuffer, s.markerStaging, s.markerFloats, s.markerGpuBytes);
      s.markerBuffer = dots.buffer;
      s.markerGpuBytes = dots.gpuBytes;
    }
    this.diag.time("upload", performance.now() - t1);
    return s;
  }

  /** Points the line attributes at a series buffer: P, A, B, C one point apart, per instance. */
  private bindLine(buffer: WebGLBuffer | null): void {
    const { gl } = this;
    const stride = FLOATS_PER_POINT * 4;
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    POINT_ATTRS.forEach((name, k) => {
      const loc = this.attr[name] ?? -1;
      if (loc < 0) return;
      gl.enableVertexAttribArray(loc);
      gl.vertexAttribPointer(loc, 3, gl.FLOAT, false, stride, k * stride);
      gl.vertexAttribDivisor(loc, 1);
    });
    const corner = this.attr["aCorner"] ?? -1;
    if (corner >= 0) {
      gl.bindBuffer(gl.ARRAY_BUFFER, this.template);
      gl.enableVertexAttribArray(corner);
      gl.vertexAttribPointer(corner, 3, gl.FLOAT, false, 12, 0);
      gl.vertexAttribDivisor(corner, 0);
    }
  }

  /**
   * Points aA at a marker buffer, one captured sample per instance, and
   * aCorner at the marker quad after the line template; the rest off.
   */
  private bindMarkers(buffer: WebGLBuffer | null): void {
    const { gl } = this;
    for (const name of ["aP", "aB", "aC"]) {
      const loc = this.attr[name] ?? -1;
      if (loc >= 0) gl.disableVertexAttribArray(loc);
    }
    const loc = this.attr["aA"] ?? -1;
    if (loc >= 0) {
      gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
      gl.enableVertexAttribArray(loc);
      gl.vertexAttribPointer(loc, 3, gl.FLOAT, false, FLOATS_PER_POINT * 4, 0);
      gl.vertexAttribDivisor(loc, 1);
    }
    const corner = this.attr["aCorner"] ?? -1;
    if (corner >= 0) {
      gl.bindBuffer(gl.ARRAY_BUFFER, this.template);
      gl.enableVertexAttribArray(corner);
      gl.vertexAttribPointer(corner, 3, gl.FLOAT, false, 12, LINE_TEMPLATE.byteLength);
      gl.vertexAttribDivisor(corner, 0);
    }
  }

  private drawInner(): void {
    const { gl } = this;
    const t0 = performance.now();
    const dpr = this.dpr;
    const { rect, xRange, yRange } = this.layout;
    gl.disable(gl.SCISSOR_TEST);
    gl.viewport(0, 0, this.canvas.width, this.canvas.height);
    gl.clearColor(0, 0, 0, 0);
    gl.clear(gl.COLOR_BUFFER_BIT);
    const { x, ys, length, series, marks } = this.data;
    if (rect.w <= 0 || rect.h <= 0 || length <= 0) {
      this.dataChanged = false;
      return;
    }
    if (![xRange.min, xRange.max, yRange.min, yRange.max].every(Number.isFinite)) {
      this.diag.log("warn", "bounds", "non-finite bounds rejected");
      return;
    }
    const dev = deviceRect(rect, this.height, dpr);
    gl.viewport(dev.x, dev.y, dev.w, dev.h);
    gl.enable(gl.SCISSOR_TEST);
    gl.scissor(dev.x, dev.y, dev.w, dev.h);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
    gl.useProgram(this.program);
    gl.bindVertexArray(this.vao);
    gl.uniform2f(this.loc["uSize"] ?? null, dev.w, dev.h);
    gl.uniform1f(this.loc["uHalf"] ?? null, (this.options.lineWidth * dpr) / 2);

    const visible = series.map((s) => s.visible);
    // GR-023: a change of interpolation repacks every series.
    const signature = `${sampledSignature(x, ys, visible, length)}|${this.options.interpolation ?? "linear"}`;
    const exactStart = lowerBound(x, length, xRange.min);
    const exactEnd = upperBound(x, length, xRange.max);
    const diameter = this.options.markers ? markerDiameter(this.samplesPerPx(exactStart, exactEnd)) : 0;
    let vertices = 0;
    let dots = 0;
    for (let i = 0; i < ys.length; i++) {
      const y = ys[i];
      const style = series[i];
      if (!y || !style || !style.visible) continue;
      const s = this.syncSeries(i, y, marks?.[i] ?? null, signature);
      if (s === null || (s.floats === 0 && s.markerFloats === 0)) continue;
      gl.uniform4f(
        this.loc["uBounds"] ?? null,
        xRange.min - s.origin,
        yRange.min,
        xRange.max - s.origin,
        yRange.max,
      );
      gl.uniform4fv(this.loc["uColor"] ?? null, parseColor(style.color));
      gl.uniform1i(this.loc["uPoint"] ?? null, 0);
      const instances = segmentCount(s.floats);
      if (instances > 0) {
        this.bindLine(s.buffer);
        gl.drawArraysInstanced(gl.TRIANGLES, 0, VERTS_PER_SEGMENT, instances);
        vertices += instances * VERTS_PER_SEGMENT;
      }
      if (diameter > 0 && s.markersPacked && s.markerFloats > 0 && s.markerBuffer !== null) {
        // GR-014: one quad per captured sample, from the series' own point
        // buffer (the line buffer cannot tell a captured row from a held one).
        this.bindMarkers(s.markerBuffer);
        gl.uniform1i(this.loc["uPoint"] ?? null, 1);
        gl.uniform1f(this.loc["uPointSize"] ?? null, diameter * dpr);
        gl.uniform4fv(this.loc["uFill"] ?? null, parseColor(this.options.markerFill ?? DEFAULT_MARKER_FILL));
        gl.uniform1f(this.loc["uHole"] ?? null, markerHoleRatio(diameter, MARKER_RING_PX));
        const points = s.markerFloats / FLOATS_PER_POINT;
        gl.drawArraysInstanced(gl.TRIANGLES, 0, VERTS_PER_MARKER, points);
        dots += points;
      }
    }
    gl.disable(gl.SCISSOR_TEST);
    this.dataChanged = false;
    this.draws += 1;
    this.diag.count("draws");
    this.diag.counters["lastDrawnVertices"] = vertices;
    this.diag.counters["lastDrawnMarkers"] = dots;
    if (this.draws % ERROR_SAMPLE_EVERY === 0) this.sampleError();
    this.diag.time("draw", performance.now() - t0);
  }

  /** getError drains the pipeline — sampled, never per frame (§3.6). */
  private sampleError(): void {
    const err = this.gl.getError();
    if (err === this.gl.NO_ERROR) {
      this.sampledErrors = 0;
      return;
    }
    this.sampledErrors += 1;
    this.diag.log("warn", "gl", `sampled GL error 0x${err.toString(16)}`);
    if (this.sampledErrors >= MAX_SAMPLED_ERRORS) this.fallBack("persistent GL errors");
  }

  override dispose(): void {
    this.unlisten(this.canvas);
    if (this.reinitTimer !== null) clearTimeout(this.reinitTimer);
    this.cancelAttempt?.();
    if (this.watchdog !== null) clearInterval(this.watchdog);
    if (this.available) {
      for (const s of this.series) {
        if (s.buffer) this.gl.deleteBuffer(s.buffer);
        if (s.markerBuffer) this.gl.deleteBuffer(s.markerBuffer);
      }
      if (this.template) this.gl.deleteBuffer(this.template);
      if (this.program) this.gl.deleteProgram(this.program);
    }
    for (const c of this.replacements) c.remove();
    this.replacements = [];
    this.hostCanvas.style.display = "";
    this.series = [];
    super.dispose();
  }
}
