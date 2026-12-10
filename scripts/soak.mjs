/**
 * Soak harness (PF-006; the overnight profile is the PF-007 release gate).
 *
 * Runs radeau-headless (or, with --app, the desktop app with the Signals
 * view plotting) against ecu-netsim's monitor link for a named profile,
 * churns the scenario with fault verbs over the simulator's control channel,
 * samples resident memory, CPU, frame counters, ring size (and for the app
 * fps and JS heap through `ui_stats`) every 5 s, and writes an evidence
 * bundle: samples.csv, summary.json, the processes' logs. The verdict math
 * (scripts/soak-verdict.mjs) fits the resident-memory slope after the 30 s
 * warm-up and exits 1 when an enforced gate fails.
 *
 *   node scripts/soak.mjs --profile smoke|hour|overnight [--app]
 *     --minutes N          shorter or longer than the profile (planned duration)
 *     --out DIR            evidence bundle (default $TMPDIR/radeau-soak/<profile>-<target>-<stamp>)
 *     --port N             automation port (default 5570)
 *     --monitor-port N     ecu-netsim monitor link (default 5560)
 *     --control-port N     ecu-netsim control channel (default 5561)
 *     --churn-s N          seconds between fault verbs (default 30; 0 = none)
 *     --headless-bin P / --netsim-bin P / --app-bin P
 *                          binaries (default $CARGO_TARGET_DIR or target/, release then debug)
 *     --display :N         X display for --app (default $DISPLAY)
 *     --enforce-release    enforce the PF-007 slope on a profile other than overnight
 *
 * Linux only: memory and CPU come from /proc. Every process the harness
 * starts is stopped by its own pid at the end (or on Ctrl-C, which still
 * writes the bundle; the run then fails "run completed").
 */

import { spawn } from "node:child_process";
import { createWriteStream, existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { repoRoot, sleep, tcpReachable } from "./e2e-lib.mjs";
import { evaluate, resolveProfile, toCsv } from "./soak-verdict.mjs";

// --- arguments ---------------------------------------------------------------

function parseArgs(argv) {
  const opts = {
    profile: "smoke",
    app: false,
    minutes: null,
    out: null,
    port: 5570,
    monitorPort: 5560,
    controlPort: 5561,
    churnS: 30,
    headlessBin: null,
    netsimBin: null,
    appBin: null,
    display: process.env.DISPLAY ?? null,
    enforceRelease: false,
  };
  const num = (flag, v) => {
    const n = Number(v);
    if (!Number.isFinite(n) || n < 0) throw new Error(`${flag}: not a number: ${v}`);
    return n;
  };
  for (let i = 0; i < argv.length; i += 1) {
    const flag = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) throw new Error(`${flag} needs a value`);
      i += 1;
      return argv[i];
    };
    switch (flag) {
      case "--profile": opts.profile = next(); break;
      case "--app": opts.app = true; break;
      case "--minutes": opts.minutes = num(flag, next()); break;
      case "--out": opts.out = next(); break;
      case "--port": opts.port = num(flag, next()); break;
      case "--monitor-port": opts.monitorPort = num(flag, next()); break;
      case "--control-port": opts.controlPort = num(flag, next()); break;
      case "--churn-s": opts.churnS = num(flag, next()); break;
      case "--headless-bin": opts.headlessBin = next(); break;
      case "--netsim-bin": opts.netsimBin = next(); break;
      case "--app-bin": opts.appBin = next(); break;
      case "--display": opts.display = next(); break;
      case "--enforce-release": opts.enforceRelease = true; break;
      case "-h":
      case "--help":
        console.log(readFileSync(new URL(import.meta.url), "utf8").split("*/")[0]);
        process.exit(0);
        break;
      default:
        throw new Error(`unknown argument ${flag} (see --help)`);
    }
  }
  return opts;
}

function findBin(explicit, name) {
  if (explicit) return explicit;
  const targetDir = process.env.CARGO_TARGET_DIR || join(repoRoot, "target");
  for (const kind of ["release", "debug"]) {
    const p = join(targetDir, kind, name);
    if (existsSync(p)) return p;
  }
  throw new Error(`${name} not found under ${targetDir}/{release,debug}; build it or pass --${name === "radeau" ? "app" : name.replace("radeau-", "")}-bin`);
}

// --- JSON-RPC over TCP, newline-delimited --------------------------------------

class RpcClient {
  constructor(port, label) {
    this.port = port;
    this.label = label;
    this.sock = null;
    this.buf = "";
    this.nextId = 1;
    this.pending = new Map();
  }

  async ensure() {
    if (this.sock && !this.sock.destroyed) return;
    this.sock = await new Promise((resolve, reject) => {
      const s = connect({ host: "127.0.0.1", port: this.port }, () => resolve(s));
      s.once("error", reject);
    });
    this.sock.setEncoding("utf8");
    this.sock.on("data", (chunk) => {
      this.buf += chunk;
      let nl;
      while ((nl = this.buf.indexOf("\n")) >= 0) {
        const line = this.buf.slice(0, nl);
        this.buf = this.buf.slice(nl + 1);
        if (!line.trim()) continue;
        let msg;
        try {
          msg = JSON.parse(line);
        } catch {
          continue;
        }
        const p = this.pending.get(msg.id);
        if (!p) continue; // notifications
        this.pending.delete(msg.id);
        clearTimeout(p.timer);
        if (msg.error) p.reject(new Error(`${this.label} ${p.method}: ${msg.error.message}`));
        else p.resolve(msg.result);
      }
    });
    const fail = (err) => {
      for (const p of this.pending.values()) {
        clearTimeout(p.timer);
        p.reject(err);
      }
      this.pending.clear();
    };
    this.sock.on("error", (e) => fail(new Error(`${this.label}: ${e.message}`)));
    this.sock.on("close", () => fail(new Error(`${this.label}: connection closed`)));
  }

  async call(method, params = {}, timeoutMs = 15_000) {
    await this.ensure();
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`${this.label} ${method}: no answer in ${timeoutMs} ms`));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer, method });
      this.sock.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    });
  }

  close() {
    this.sock?.destroy();
  }
}

// --- /proc sampling ------------------------------------------------------------

const PAGE = 4096;
const HZ = 100; // USER_HZ on Linux

function readStat(pid) {
  try {
    const text = readFileSync(`/proc/${pid}/stat`, "utf8");
    const rest = text.slice(text.lastIndexOf(")") + 2).split(" ");
    // rest[0] = state (field 3); ppid field 4; utime 14; stime 15; rss 24.
    return {
      ppid: Number(rest[1]),
      ticks: Number(rest[11]) + Number(rest[12]),
      rssBytes: Number(rest[21]) * PAGE,
    };
  } catch {
    return null;
  }
}

/** The pid and every descendant (the app's WebKit processes). */
function processTree(root) {
  const children = new Map();
  for (const name of readdirSync("/proc")) {
    if (!/^\d+$/.test(name)) continue;
    const st = readStat(name);
    if (!st) continue;
    if (!children.has(st.ppid)) children.set(st.ppid, []);
    children.get(st.ppid).push(Number(name));
  }
  const out = [];
  const stack = [root];
  while (stack.length) {
    const pid = stack.pop();
    out.push(pid);
    for (const c of children.get(pid) ?? []) stack.push(c);
  }
  return out;
}

function treeUsage(root) {
  let rssBytes = 0;
  let ticks = 0;
  let alive = false;
  const pids = processTree(root);
  for (const pid of pids) {
    const st = readStat(pid);
    if (!st) continue;
    if (pid === root) alive = true;
    rssBytes += st.rssBytes;
    ticks += st.ticks;
  }
  return { alive, rssBytes, ticks, processes: pids.length };
}

// --- churn -------------------------------------------------------------------

/** Fault verbs cycled over the control channel: every one undoes itself or is undone next. */
const CHURN = [
  ["stop_offer", { service: "radar" }],
  ["resume_offer", { service: "radar" }],
  ["drop_events", { service: "camera", count: 50 }],
  ["pause_node", { node: "lidar" }],
  ["resume_node", { node: "lidar" }],
  ["delay_events", { service: "dynamics", ms: 20, duration_ms: 5000 }],
  ["clock_step", { node: "radar", us: 200 }],
  ["link_flap", { port: 2, ms: 500 }],
  ["reboot_node", { node: "camera" }],
];

// --- main --------------------------------------------------------------------

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const profile = resolveProfile(opts.profile);
  const target = opts.app ? "app" : "headless";
  const plannedS = opts.minutes !== null ? Math.round(opts.minutes * 60) : profile.durationS;
  const stamp = new Date().toISOString().replaceAll(":", "").replace(/\..*/, "");
  const out = opts.out ?? join(tmpdir(), "radeau-soak", `${profile.name}-${target}-${stamp}`);
  mkdirSync(out, { recursive: true });

  const netsimBin = findBin(opts.netsimBin, "ecu-netsim");
  const targetBin = opts.app ? findBin(opts.appBin, "radeau") : findBin(opts.headlessBin, "radeau-headless");
  const children = [];
  const startChild = (name, bin, args, env = {}) => {
    const log = createWriteStream(join(out, `${name}.log`));
    const child = spawn(bin, args, { env: { ...process.env, ...env }, stdio: ["ignore", "pipe", "pipe"] });
    child.stdout.pipe(log);
    child.stderr.pipe(log);
    child.exitInfo = null;
    child.on("exit", (code, signal) => {
      child.exitInfo = `${name} exited (code ${code}, signal ${signal})`;
    });
    children.push({ name, child });
    return child;
  };
  const stopAll = async () => {
    for (const { child } of children.slice().reverse()) {
      if (child.exitCode === null && child.signalCode === null) child.kill("SIGTERM");
    }
    const deadline = Date.now() + 10_000;
    while (Date.now() < deadline && children.some(({ child }) => child.exitCode === null && child.signalCode === null)) {
      await sleep(200);
    }
    for (const { child } of children) {
      if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
    }
  };

  let interrupted = false;
  process.on("SIGINT", () => {
    interrupted = true;
  });
  process.on("SIGTERM", () => {
    interrupted = true;
  });

  const meta = {
    profile: profile.name,
    target,
    plannedS,
    warmupS: profile.warmupS,
    intervalS: profile.intervalS,
    churnS: opts.churnS,
    ports: { automation: opts.port, monitor: opts.monitorPort, control: opts.controlPort },
    binaries: { target: targetBin, netsim: netsimBin },
    host: { node: process.version, platform: process.platform },
    startedAt: new Date().toISOString(),
  };
  console.log(`soak ${profile.name} (${target}) for ${plannedS} s -> ${out}`);

  const engine = new RpcClient(opts.port, target);
  const control = new RpcClient(opts.controlPort, "ecu-netsim");
  const samples = [];
  const events = [];
  let exited = null;

  try {
    const netsim = startChild("ecu-netsim", netsimBin, [
      "--monitor-port", String(opts.monitorPort),
      "--control-port", String(opts.controlPort),
    ]);
    if (!(await tcpReachable(opts.controlPort, 15_000))) throw new Error("ecu-netsim control channel did not come up");

    let main;
    const dataDir = join(out, "data");
    const configDir = join(out, "config");
    mkdirSync(dataDir, { recursive: true });
    mkdirSync(configDir, { recursive: true });
    if (opts.app) {
      if (!opts.display) throw new Error("--app needs an X display (--display :N or $DISPLAY)");
      // A fresh config that opens on the Signals view.
      const appConfig = join(configDir, "com.cynacons.radeau");
      mkdirSync(appConfig, { recursive: true });
      writeFileSync(join(appConfig, "settings.json"), JSON.stringify({ autosave: true, ui: { "app.view": "signals" } }));
      main = startChild("radeau", targetBin, [], {
        DISPLAY: opts.display,
        RADEAU_AUTOMATION_PORT: String(opts.port),
        XDG_CONFIG_HOME: configDir,
        XDG_DATA_HOME: dataDir,
      });
    } else {
      main = startChild("radeau-headless", targetBin, [
        "--port", String(opts.port),
        "--data-dir", dataDir,
        "--config-dir", configDir,
      ]);
    }
    if (!(await tcpReachable(opts.port, 60_000))) throw new Error(`${target} automation port ${opts.port} did not come up`);

    // Signals to sample (headless) or plot (app): the first four of the embedded catalog.
    const cat = await engine.call("catalog_signals", { limit: 50 });
    const keys = [];
    for (const ev of cat.events ?? []) {
      for (const sig of ev.signals ?? []) {
        if (keys.length < 4) keys.push({ service: ev.serviceId, event: ev.eventId, signal: sig.name });
      }
    }
    meta.signals = keys;

    if (opts.app && keys.length) {
      // The WebView must be up before the capture starts: a capture started
      // while it still loads leaves its session state at "stopped" (the
      // capture:state event is not replayed). plot_set answers applied only
      // once the view reported the change, so it doubles as the readiness probe.
      const deadline = Date.now() + 90_000;
      let applied = false;
      while (!applied && Date.now() < deadline) {
        const plot = await engine.call("plot_set", { panes: [keys.slice(0, 2), keys.slice(2)] });
        applied = plot.applied === true;
        if (!applied) await sleep(1000);
      }
      if (!applied) throw new Error("the Signals view did not apply plot_set within 90 s");
      events.push({ tS: 0, what: "plot_set", detail: "applied" });
      await sleep(2000);
    }
    await engine.call("capture_start", { source: { kind: "sim", addr: `127.0.0.1:${opts.monitorPort}` } });
    const t0 = Date.now();

    let prevTicks = null;
    let prevT = null;
    let churnIdx = 0;
    let nextChurn = opts.churnS > 0 ? opts.churnS : Infinity;
    let signalAfter = null;
    let sampleNo = 0;
    const intervalMs = profile.intervalS * 1000;
    let nextAt = t0;

    while (!interrupted) {
      const tS = (Date.now() - t0) / 1000;
      if (tS > plannedS + 0.5) break;

      const usage = treeUsage(main.pid);
      const simUsage = treeUsage(netsim.pid);
      if (!usage.alive || main.exitInfo) {
        exited = main.exitInfo ?? `${target} pid ${main.pid} gone`;
        break;
      }
      if (!simUsage.alive || netsim.exitInfo) {
        exited = netsim.exitInfo ?? `ecu-netsim pid ${netsim.pid} gone`;
        break;
      }
      const cpuPct = prevTicks === null ? null : ((usage.ticks - prevTicks) / HZ / (tS - prevT)) * 100;
      prevTicks = usage.ticks;
      prevT = tS;

      const row = {
        tS: Math.round(tS * 10) / 10,
        rssBytes: usage.rssBytes,
        rssMb: usage.rssBytes / 2 ** 20,
        cpuPct,
        processes: usage.processes,
        netsimRssMb: simUsage.rssBytes / 2 ** 20,
        frames: null,
        emitted: null,
        gapDropped: null,
        accumulatorDropped: null,
        kernelDropped: null,
        malformed: null,
        ringFrames: null,
        signalPoints: null,
        fps: null,
        batchesPerSec: null,
        heapBytes: null,
        rpcMs: null,
      };
      try {
        const before = Date.now();
        const st = await engine.call("capture_status");
        row.rpcMs = Date.now() - before;
        const s = st.stats ?? {};
        row.frames = s.received ?? null;
        row.emitted = s.emitted ?? null;
        row.gapDropped = s.gapDropped ?? null;
        row.accumulatorDropped = s.accumulatorDropped ?? null;
        row.kernelDropped = s.kernelDropped ?? null;
        row.malformed = s.malformed ?? null;
        if (sampleNo % 12 === 0) {
          // Once a minute: the ring (a snapshot of up to 100k frames) and
          // the decoded signals an agent would poll.
          const ts = await engine.call("trace_stats");
          row.ringFrames = ts.ring?.span?.frames ?? null;
          if (keys.length) {
            const sig = await engine.call("signal_samples", signalAfter === null ? { keys } : { keys, after: signalAfter });
            signalAfter = sig.next ?? signalAfter;
            row.signalPoints = Array.isArray(sig.t) ? sig.t.length : null;
          }
          await engine.call("trace_query", { limit: 200 });
        }
        if (opts.app) {
          const ui = await engine.call("ui_stats");
          row.fps = ui.fps ?? null;
          row.batchesPerSec = ui.batchesPerSec ?? null;
          row.heapBytes = typeof ui.jsHeapBytes === "number" ? ui.jsHeapBytes : null;
        }
      } catch (e) {
        events.push({ tS: row.tS, what: "rpc error", detail: String(e.message ?? e) });
      }
      samples.push(row);
      sampleNo += 1;
      // The bundle so far, once a minute: a run that dies still leaves its samples.
      if (sampleNo % 12 === 0) writeFileSync(join(out, "samples.csv"), toCsv(samples));
      if (sampleNo % 12 === 1) {
        console.log(
          `t=${row.tS}s rss=${row.rssMb.toFixed(1)}MB cpu=${cpuPct === null ? "-" : cpuPct.toFixed(1)}% frames=${row.frames}` +
            (row.ringFrames !== null ? ` ring=${row.ringFrames}` : "") +
            (opts.app ? ` fps=${row.fps}` : ""),
        );
      }

      if (tS >= nextChurn) {
        const [verb, params] = CHURN[churnIdx % CHURN.length];
        churnIdx += 1;
        nextChurn += opts.churnS;
        try {
          await control.call(verb, params);
          events.push({ tS: row.tS, what: "fault", detail: `${verb} ${JSON.stringify(params)}` });
        } catch (e) {
          events.push({ tS: row.tS, what: "fault error", detail: `${verb}: ${e.message ?? e}` });
        }
      }

      nextAt += intervalMs;
      const wait = nextAt - Date.now();
      if (wait > 0) await sleep(wait);
    }

    try {
      meta.netsimStatus = await control.call("scenario_status");
    } catch (e) {
      events.push({ tS: null, what: "rpc error", detail: `scenario_status: ${e.message ?? e}` });
    }
    try {
      meta.finalCapture = await engine.call("capture_status");
      await engine.call("capture_stop");
    } catch (e) {
      events.push({ tS: null, what: "rpc error", detail: `capture_stop: ${e.message ?? e}` });
    }
  } catch (e) {
    exited = exited ?? `harness: ${e.message ?? e}`;
    console.error(`soak: ${e.message ?? e}`);
  } finally {
    engine.close();
    control.close();
    await stopAll();
  }

  if (interrupted && !exited) meta.interrupted = true;
  meta.endedAt = new Date().toISOString();
  const verdict = evaluate(samples, {
    target,
    profile,
    plannedS,
    exited,
    enforceRelease: opts.enforceRelease,
  });
  const rssValues = samples.map((s) => s.rssMb);
  const summary = {
    ...meta,
    exited,
    samples: samples.length,
    rssMb: rssValues.length
      ? { first: rssValues[0], min: Math.min(...rssValues), max: Math.max(...rssValues), last: rssValues[rssValues.length - 1] }
      : null,
    framesLast: samples.length ? samples[samples.length - 1].frames : null,
    rpcErrors: events.filter((e) => e.what.includes("error")).length,
    faults: events.filter((e) => e.what === "fault").length,
    verdict,
    events,
  };
  writeFileSync(join(out, "samples.csv"), toCsv(samples));
  writeFileSync(join(out, "summary.json"), JSON.stringify(summary, null, 2) + "\n");

  console.log(`\n${verdict.pass ? "PASS" : "FAIL"}  soak ${profile.name} (${target}), ${samples.length} samples, bundle ${out}`);
  for (const g of verdict.gates) {
    const value = typeof g.value === "number" ? (Number.isInteger(g.value) ? String(g.value) : g.value.toFixed(3)) : "n/a";
    const status = g.enforced ? (g.pass ? "pass" : "FAIL") : "info";
    console.log(`  ${status.padEnd(4)} ${g.id} ${g.gate}: ${value} ${g.unit} (limit ${g.limit})${g.note ? `  [${g.note}]` : ""}`);
  }
  process.exitCode = verdict.pass ? 0 : 1;
}

main().catch((e) => {
  console.error(e.stack ?? String(e));
  process.exitCode = 2;
});
