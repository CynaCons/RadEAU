/**
 * WebGL2 engine (SRS_graphing §3). Data-space → clip-space projection from a
 * bounds uniform, so pan and zoom are one uniform write (GR-004); per-series
 * persistent buffers refilled only when the sampled signature changes or the
 * window leaves the cached ±15% slice; size-guarded uploads (GR-005); thick
 * lines as triangles (GR-007); sampled error checks and context-loss
 * recovery with a loss budget (GR-006).
 */
import { deviceRect } from "../layout";
import { windowSlice, lowerBound, upperBound } from "../viewport";
import { EngineBase } from "./base";
import {
  DEFAULT_MARKER_FILL,
  FLOATS_PER_SEGMENT,
  FLOATS_PER_VERTEX,
  GUARD_BAND,
  markerDiameter,
  markerHoleRatio,
  MARKER_RING_PX,
  nextCapacity,
  packMarkers,
  packSegments,
  sampledSignature,
} from "./pack";
import type { EngineCallbacks } from "./types";

const VERT = `#version 300 es
uniform vec4 uBounds;
uniform vec2 uSize;
uniform float uHalf;
uniform float uPointSize;
in vec2 aPos;
in vec2 aOther;
in float aSide;
vec2 ndc(vec2 p) {
  vec2 span = max(vec2(1e-9), uBounds.zw - uBounds.xy);
  return ((p - uBounds.xy) / span) * 2.0 - 1.0;
}
void main() {
  vec2 half_size = uSize * 0.5;
  vec2 a = ndc(aPos) * half_size;
  vec2 b = ndc(aOther) * half_size;
  vec2 d = b - a;
  float l = length(d);
  vec2 dir = l > 1e-6 ? d / l : vec2(1.0, 0.0);
  vec2 n = vec2(-dir.y, dir.x) * aSide * uHalf;
  gl_Position = vec4((a + n) / half_size, 0.0, 1.0);
  gl_PointSize = uPointSize;
}`;

const FRAG = `#version 300 es
precision mediump float;
uniform vec4 uColor;
uniform vec4 uFill;
uniform bool uPoint;
uniform float uHole;
out vec4 outColor;
void main() {
  float alpha = 1.0;
  vec3 rgb = uColor.rgb;
  if (uPoint) {
    // GR-014: a ring in the series colour around a hole of plot background.
    float r = length(gl_PointCoord - vec2(0.5)) * 2.0;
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
const LOSS_BUDGET = 3;
const FORCED_REINIT_MS = 10_000;
const WATCHDOG_MS = 30_000;
const LOSS_DECAY_MS = 60_000;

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

export class WebGL2Engine extends EngineBase {
  readonly kind = "webgl2" as const;
  private gl: WebGL2RenderingContext;
  private program: WebGLProgram | null = null;
  private vao: WebGLVertexArrayObject | null = null;
  private loc: Record<string, WebGLUniformLocation | null> = {};
  private attr = { pos: -1, other: -1, side: -1 };
  private series: SeriesGpu[] = [];
  private available = true;
  private draws = 0;
  private sampledErrors = 0;
  private drawExceptions = 0;
  private losses = 0;
  private reinitTimer: ReturnType<typeof setTimeout> | null = null;
  private watchdog: ReturnType<typeof setInterval> | null = null;
  private decayTimer: ReturnType<typeof setInterval> | null = null;

  constructor(
    private readonly canvas: HTMLCanvasElement,
    private readonly callbacks: EngineCallbacks,
  ) {
    super("webgl2");
    const gl = canvas.getContext("webgl2", { antialias: true, premultipliedAlpha: false });
    if (!gl || gl.isContextLost()) throw new Error("WebGL2 context unavailable");
    this.gl = gl;
    this.init();
    canvas.addEventListener("webglcontextlost", this.onLost);
    canvas.addEventListener("webglcontextrestored", this.onRestored);
    // Some drivers lose a context without dispatching the event (§3.6).
    this.watchdog = setInterval(() => {
      if (this.available && this.gl.isContextLost()) {
        this.diag.log("warn", "watchdog", "silent context loss detected");
        this.handleLoss();
      }
    }, WATCHDOG_MS);
    // A transient loss an hour ago must not count against an all-day session.
    this.decayTimer = setInterval(() => {
      if (this.available && this.losses > 0) this.losses -= 1;
    }, LOSS_DECAY_MS);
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
    this.attr = {
      pos: gl.getAttribLocation(prog, "aPos"),
      other: gl.getAttribLocation(prog, "aOther"),
      side: gl.getAttribLocation(prog, "aSide"),
    };
    this.vao = gl.createVertexArray();
    this.series = [];
    this.dataChanged = true;
    this.diag.log("info", "init", "webgl2 engine ready");
  }

  private onLost = (e: Event): void => {
    e.preventDefault();
    this.handleLoss();
  };

  private handleLoss(): void {
    if (!this.available) return;
    this.available = false;
    this.losses += 1;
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
    this.sampledErrors = 0;
    this.drawExceptions = 0;
    this.diag.log("warn", "context", `context lost (${this.losses}/${LOSS_BUDGET})`);
    if (this.losses > LOSS_BUDGET) {
      this.callbacks.onUnavailable("context lost more than three times");
      return;
    }
    this.reinitTimer = setTimeout(() => {
      this.diag.log("error", "context", "no restore within 10 s");
      this.callbacks.onUnavailable("context not restored within 10 s");
    }, FORCED_REINIT_MS);
  }

  private onRestored = (): void => {
    if (this.reinitTimer !== null) clearTimeout(this.reinitTimer);
    this.reinitTimer = null;
    try {
      this.init();
      this.available = true;
      this.diag.log("info", "context", "context restored");
      this.draw();
    } catch (err) {
      this.diag.log("fatal", "context", "re-init failed", err);
      this.callbacks.onUnavailable("re-init after restore failed");
    }
  };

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
    } catch (err) {
      this.drawExceptions += 1;
      this.diag.log("error", "draw", "draw threw", err);
      if (this.drawExceptions >= MAX_DRAW_EXCEPTIONS) {
        this.available = false;
        this.callbacks.onUnavailable("three consecutive draw exceptions");
      }
    }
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
    const contained = xRange.min >= s.sliceMin && xRange.max <= s.sliceMax;
    const markers = this.options.markers;
    const markersReady = !markers || (s.markersPacked && s.markerBuffer !== null);
    if (s.buffer !== null && s.signature === signature && contained && markersReady && this.data.dirty !== true) {
      this.diag.count("cacheHits");
      return s;
    }
    const t0 = performance.now();
    const { start, end } = windowSlice(x, length, xRange, GUARD_BAND);
    const need = Math.max(0, end - start - 1) * FLOATS_PER_SEGMENT;
    const cap = nextCapacity(s.staging.length, need);
    if (cap === null) {
      this.diag.log("error", "alloc", `series ${index} needs ${need} floats, above the 50M cap`);
      return null;
    }
    if (cap !== s.staging.length) s.staging = new Float32Array(cap);
    const origin = start < length ? (x[start] as number) : 0;
    s.floats = packSegments(x, y, start, end, origin, s.staging);
    s.origin = origin;
    const pad = (xRange.max - xRange.min) * GUARD_BAND;
    s.sliceMin = start > 0 ? xRange.min - pad : -Infinity;
    s.sliceMax = end < length ? xRange.max + pad : Infinity;
    s.signature = signature;
    s.markersPacked = false;
    s.markerFloats = 0;
    if (markers) {
      const mcap = nextCapacity(s.markerStaging.length, Math.max(0, end - start) * FLOATS_PER_VERTEX);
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
    const signature = sampledSignature(x, ys, visible, length);
    const exactStart = lowerBound(x, length, xRange.min);
    const exactEnd = upperBound(x, length, xRange.max);
    const diameter = this.options.markers ? markerDiameter(this.samplesPerPx(exactStart, exactEnd)) : 0;
    const stride = FLOATS_PER_VERTEX * 4;
    let vertices = 0;
    let dots = 0;
    for (let i = 0; i < ys.length; i++) {
      const y = ys[i];
      const style = series[i];
      if (!y || !style || !style.visible) continue;
      const s = this.syncSeries(i, y, marks?.[i] ?? null, signature);
      if (s === null || (s.floats === 0 && s.markerFloats === 0)) continue;
      gl.bindBuffer(gl.ARRAY_BUFFER, s.buffer);
      gl.uniform4f(
        this.loc["uBounds"] ?? null,
        xRange.min - s.origin,
        yRange.min,
        xRange.max - s.origin,
        yRange.max,
      );
      gl.uniform4fv(this.loc["uColor"] ?? null, parseColor(style.color));
      gl.enableVertexAttribArray(this.attr.pos);
      gl.enableVertexAttribArray(this.attr.other);
      gl.vertexAttribPointer(this.attr.pos, 2, gl.FLOAT, false, stride, 0);
      gl.vertexAttribPointer(this.attr.other, 2, gl.FLOAT, false, stride, 8);
      if (this.attr.side >= 0) {
        gl.enableVertexAttribArray(this.attr.side);
        gl.vertexAttribPointer(this.attr.side, 1, gl.FLOAT, false, stride, 16);
      }
      gl.uniform1i(this.loc["uPoint"] ?? null, 0);
      const count = s.floats / FLOATS_PER_VERTEX;
      gl.drawArrays(gl.TRIANGLES, 0, count);
      vertices += count;
      if (diameter > 0 && s.markersPacked && s.markerFloats > 0 && s.markerBuffer !== null) {
        // GR-014: one point per captured sample, from the series' own point
        // buffer (the line buffer has no vertex for an isolated sample and
        // cannot tell a captured row from a held one).
        gl.bindBuffer(gl.ARRAY_BUFFER, s.markerBuffer);
        gl.vertexAttribPointer(this.attr.pos, 2, gl.FLOAT, false, stride, 0);
        gl.vertexAttribPointer(this.attr.other, 2, gl.FLOAT, false, stride, 8);
        if (this.attr.side >= 0) gl.vertexAttribPointer(this.attr.side, 1, gl.FLOAT, false, stride, 16);
        gl.uniform1i(this.loc["uPoint"] ?? null, 1);
        gl.uniform1f(this.loc["uHalf"] ?? null, 0);
        gl.uniform1f(this.loc["uPointSize"] ?? null, diameter * dpr);
        gl.uniform4fv(this.loc["uFill"] ?? null, parseColor(this.options.markerFill ?? DEFAULT_MARKER_FILL));
        gl.uniform1f(this.loc["uHole"] ?? null, markerHoleRatio(diameter, MARKER_RING_PX));
        const points = s.markerFloats / FLOATS_PER_VERTEX;
        gl.drawArrays(gl.POINTS, 0, points);
        dots += points;
        gl.uniform1f(this.loc["uHalf"] ?? null, (this.options.lineWidth * dpr) / 2);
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
    if (this.sampledErrors >= MAX_SAMPLED_ERRORS) {
      this.available = false;
      this.callbacks.onUnavailable("persistent GL errors");
    }
  }

  override dispose(): void {
    this.canvas.removeEventListener("webglcontextlost", this.onLost);
    this.canvas.removeEventListener("webglcontextrestored", this.onRestored);
    if (this.reinitTimer !== null) clearTimeout(this.reinitTimer);
    if (this.watchdog !== null) clearInterval(this.watchdog);
    if (this.decayTimer !== null) clearInterval(this.decayTimer);
    if (this.available) {
      for (const s of this.series) {
        if (s.buffer) this.gl.deleteBuffer(s.buffer);
        if (s.markerBuffer) this.gl.deleteBuffer(s.markerBuffer);
      }
      if (this.program) this.gl.deleteProgram(this.program);
    }
    this.series = [];
  }
}
