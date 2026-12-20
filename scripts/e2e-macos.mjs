#!/usr/bin/env node
/**
 * MO-001, MO-002, MO-005: smoke checks of a macOS build, run by CI on a GitHub macOS
 * runner (works on any Mac; `live` also on Linux with --iface lo).
 *
 *   sudo node scripts/e2e-macos.mjs live --headless target/debug/radeau-headless \
 *       --netsim target/debug/ecu-netsim [--iface lo0] [--seconds 5]
 *     Live capture on lo0 through the system libpcap (/dev/bpf):
 *     capture_list_sources lists lo0 with 127.0.0.1 (sockaddr layout), the
 *     simulator's UDP reaches the trace, and the frame times run forward
 *     with the wall clock (timeval layout).
 *
 *   node scripts/e2e-macos.mjs app --app <RadEAU.app>/Contents/MacOS/radeau [--shot out.png]
 *     The desktop app in WKWebView: the 5 s fixture replays with the example
 *     catalog, a signal is plotted, ui_stats reports frames from the WebView
 *     and the chart engine that drew them.
 *
 * Prints one JSON line per check; exits 1 on the first failure. Talks only
 * to the automation port (newline-delimited JSON-RPC 2.0).
 */

import { spawn, spawnSync } from "node:child_process";
import { createInterface } from "node:readline";
import { connect } from "node:net";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { repoRoot, sleep, tcpReachable } from "./e2e-lib.mjs";

const FIXTURE = join(repoRoot, "fixtures", "pcap", "sensor-fusion-5s.pcap");
const CATALOG = join(repoRoot, "catalog", "sensor-fusion.arxml");
const SIGNAL = "VehicleDynamics.DynamicsState.VehicleSpeed";

function check(name, ok, facts = {}) {
  console.log(JSON.stringify({ check: name, ok: Boolean(ok), ...facts }));
  if (!ok) process.exit(1);
}

function rpcClient(port) {
  return new Promise((resolve, reject) => {
    const sock = connect({ host: "127.0.0.1", port }, () => {
      const lines = createInterface({ input: sock });
      const pending = new Map();
      let id = 0;
      lines.on("line", (line) => {
        const reply = JSON.parse(line);
        const waiter = pending.get(reply.id);
        if (!waiter) return;
        pending.delete(reply.id);
        if (reply.error) waiter.reject(new Error(`${waiter.method}: ${reply.error.message}`));
        else waiter.resolve(reply.result);
      });
      const call = (method, params) =>
        new Promise((res, rej) => {
          id += 1;
          pending.set(id, { resolve: res, reject: rej, method });
          const req = { jsonrpc: "2.0", id, method };
          if (params !== undefined) req.params = params;
          sock.write(`${JSON.stringify(req)}\n`);
        });
      call.close = () => sock.destroy();
      resolve(call);
    });
    sock.on("error", reject);
  });
}

function args() {
  const [mode, ...rest] = process.argv.slice(2);
  const opts = { mode, iface: "lo0", seconds: 5 };
  for (let i = 0; i < rest.length; i += 2) opts[rest[i].replace(/^--/, "")] = rest[i + 1];
  opts.seconds = Number(opts.seconds);
  return opts;
}

function exitCode(child, ms) {
  return new Promise((resolve) => {
    if (child.exitCode !== null) return resolve(child.exitCode);
    const timer = setTimeout(() => {
      child.kill("SIGKILL");
      resolve(null);
    }, ms);
    child.on("exit", (code) => {
      clearTimeout(timer);
      resolve(code);
    });
  });
}

async function shutdown(rpc, child) {
  try {
    await rpc("app_shutdown");
  } catch {
    /* already closing */
  }
  rpc.close();
  return exitCode(child, 10_000);
}

async function live(opts) {
  const dir = mkdtempSync(join(tmpdir(), "radeau-e2e-macos-"));
  const netsim = spawn(
    opts.netsim,
    ["--monitor-port", "0", "--control-port", "off", "--udp-target", "127.0.0.1"],
    { stdio: "ignore" },
  );
  const head = spawn(
    opts.headless,
    ["--port", "0", "--live", opts.iface, "--filter", "udp",
      "--data-dir", join(dir, "data"), "--config-dir", join(dir, "config")],
    { stdio: ["ignore", "pipe", "pipe"] },
  );
  let stderr = "";
  head.stderr.on("data", (d) => (stderr += d));
  const ready = await new Promise((resolve) => {
    const lines = createInterface({ input: head.stdout });
    lines.once("line", (line) => resolve(JSON.parse(line)));
    head.once("exit", () => resolve(null));
  });
  if (!ready) {
    netsim.kill();
    check("live-start", false, { exitCode: head.exitCode, log: stderr.slice(-2000) });
  }
  const rpc = await rpcClient(ready.port);
  const sources = await rpc("capture_list_sources");
  const ifaces = sources.interfaces ?? [];
  const found = ifaces.find((i) => i.id === opts.iface);
  check("interfaces", found && found.addresses.includes("127.0.0.1"), {
    count: ifaces.length,
    iface: found ?? null,
  });
  const started = Date.now();
  await sleep(opts.seconds * 1000);
  const elapsedS = (Date.now() - started) / 1000;
  const stats = await rpc("trace_stats");
  const { rows = [] } = await rpc("trace_query", { limit: 500 });
  const times = rows.map((r) => r.tNs);
  const ordered = times.every((t, i) => i === 0 || t >= times[i - 1]);
  const spanS = times.length > 1 ? (times.at(-1) - times[0]) / 1e9 : 0;
  check("live-frames", rows.length > 0 && ordered && spanS > 0 && spanS <= elapsedS + 1, {
    rows: rows.length,
    spanS: Number(spanS.toFixed(3)),
    elapsedS,
    protocols: [...new Set(rows.map((r) => r.protocol).filter(Boolean))].sort(),
    received: stats.stats?.received ?? stats.session?.stats?.received,
  });
  const code = await shutdown(rpc, head);
  netsim.kill();
  check("live-stop", code === 0, { exitCode: code });
  rmSync(dir, { recursive: true, force: true });
}

async function app(opts) {
  const port = 5555;
  const child = spawn(opts.app, [], { stdio: "ignore" });
  check("app-port", await tcpReachable(port, 90_000), { pid: child.pid });
  const rpc = await rpcClient(port);
  const imported = await rpc("catalog_import", { path: CATALOG });
  check("catalog", imported.services > 0, { services: imported.services });
  // The WebView answers plot_set once it has loaded; the port opens before.
  let plotted = {};
  const plotDeadline = Date.now() + 60_000;
  while (Date.now() < plotDeadline) {
    plotted = await rpc("plot_set", { panes: [[SIGNAL]] });
    if (plotted.applied === true) break;
    await sleep(1000);
  }
  check("plot", plotted.applied === true, { signals: plotted.signalCount });
  // Only then replay, at a quarter speed: the 5 s fixture plays for 20 s,
  // so the frame report is read while the session is live.
  await rpc("replay_open", { path: FIXTURE });
  await rpc("replay_set_speed", { speed: 0.25 });
  await rpc("replay_play");
  let ui = {};
  const deadline = Date.now() + 15_000;
  while (Date.now() < deadline) {
    await sleep(1000);
    ui = await rpc("ui_stats");
    if (ui.active && ui.fps > 0 && ui.batchesPerSec > 0 && ui.graph) break;
  }
  check("webview", ui.fps > 0 && ui.batchesPerSec > 0, {
    fps: ui.fps,
    batchesPerSec: ui.batchesPerSec,
    graph: ui.graph ?? null,
  });
  console.log(JSON.stringify({ ui_stats: ui }));
  if (opts.shot && process.platform === "darwin") {
    spawnSync("screencapture", ["-x", opts.shot]);
    console.log(JSON.stringify({ screenshot: opts.shot, written: existsSync(opts.shot) }));
  }
  const code = await shutdown(rpc, child);
  check("app-stop", code === 0, { exitCode: code });
}

const opts = args();
if (opts.mode === "live") await live(opts);
else if (opts.mode === "app") await app(opts);
else {
  console.log(readFileSync(new URL(import.meta.url), "utf8").split("*/")[0]);
  process.exit(2);
}
