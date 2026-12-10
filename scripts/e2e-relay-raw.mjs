/**
 * RB-033: radeau-relay raw mode on a veth pair (Linux, run as root: it makes
 * its own network and mount namespaces and leaves nothing behind).
 *
 *   - Without cap_net_raw, `radeau-relay --raw` run as user nobody refuses to
 *     start and names the setcap command.
 *   - With only cap_net_raw (file capability on a copy of the binary, run as
 *     nobody), RadEAU (radeau-headless, `restbus_start {target: remote}`)
 *     hands it a rest-bus whose node has MACs, an IPv4 address and VLAN 10 /
 *     PCP 3; tcpdump on the far end of the veth pair sees exactly those
 *     frames, every 10 ms.
 *
 *   sudo node scripts/e2e-relay-raw.mjs [--bin <dir with radeau-relay and
 *        radeau-headless>] [--libpcap <dir holding libpcap.so.*>]
 *        [--tcpdump <path>]
 *
 * `--libpcap` overlays that directory on /usr/lib/x86_64-linux-gnu inside the
 * private mount namespace, for a machine without libpcap installed (the
 * relay with a file capability runs in secure mode and ignores
 * LD_LIBRARY_PATH). Exits 1 on a failed check, 2 when it cannot run here.
 */
import { spawn, spawnSync } from "node:child_process";
import { chmodSync, copyFileSync, existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createConnection } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { repoRoot, sleep } from "./e2e-lib.mjs";

const arg = (name, fallback) => {
  const at = process.argv.indexOf(name);
  return at > 0 ? process.argv[at + 1] : fallback;
};
const BIN = arg("--bin", join(process.env.CARGO_TARGET_DIR ?? join(repoRoot, "target"), "debug"));
const LIBPCAP = arg("--libpcap", "");
const TCPDUMP = arg("--tcpdump", "tcpdump");
const RELAY_PORT = 47_811;

function skip(why) {
  console.error(`e2e-relay-raw: cannot run here: ${why}`);
  process.exit(2);
}

if (process.platform !== "linux") skip("Linux only");
if (process.getuid?.() !== 0) skip("needs root (network namespace, veth, setcap)");

// --- outer: re-run inside private network + mount namespaces ---------------
if (!process.env.RB033_INNER) {
  const r = spawnSync("unshare", ["-m", "-n", process.execPath, ...process.argv.slice(1)], {
    stdio: "inherit",
    env: { ...process.env, RB033_INNER: "1" },
  });
  process.exit(r.status ?? 1);
}

// --- inner ------------------------------------------------------------------
const sh = (cmd, args) => {
  const r = spawnSync(cmd, args, { encoding: "utf8" });
  if (r.status !== 0) throw new Error(`${cmd} ${args.join(" ")}: ${r.stderr || r.error}`);
  return r.stdout;
};
const failures = [];
const check = (ok, what) => {
  if (!ok) failures.push(what);
};

for (const b of ["radeau-relay", "radeau-headless"]) {
  if (!existsSync(join(BIN, b))) skip(`${join(BIN, b)} not built`);
}
const work = mkdtempSync(join(tmpdir(), "rb033-"));
chmodSync(work, 0o755);
const children = [];
const result = {};
try {
  sh("ip", ["link", "set", "lo", "up"]);
  sh("ip", ["link", "add", "rbRelay", "type", "veth", "peer", "name", "rbDevice"]);
  sh("ip", ["link", "set", "rbRelay", "up"]);
  sh("ip", ["link", "set", "rbDevice", "up"]);
  if (LIBPCAP) {
    const up = join(work, "ovl-up");
    const wk = join(work, "ovl-work");
    sh("mkdir", ["-p", up, wk]);
    sh("mount", [
      "-t",
      "overlay",
      "overlay",
      "-o",
      `lowerdir=${LIBPCAP}:/usr/lib/x86_64-linux-gnu,upperdir=${up},workdir=${wk}`,
      "/usr/lib/x86_64-linux-gnu",
    ]);
  }
  const plain = join(work, "relay-plain");
  const capped = join(work, "relay-capped");
  for (const p of [plain, capped]) {
    copyFileSync(join(BIN, "radeau-relay"), p);
    chmodSync(p, 0o755);
  }
  sh("setcap", ["cap_net_raw+ep", capped]);
  const asNobody = ["--reuid=65534", "--regid=65534", "--clear-groups", "--"];

  // 1. No capability: a readable refusal naming setcap.
  const refused = spawnSync("setpriv", [...asNobody, plain, "--raw", "rbRelay", "--listen", `127.0.0.1:${RELAY_PORT}`], {
    encoding: "utf8",
    timeout: 5000,
  });
  const refusal = `${refused.stdout}${refused.stderr}`.trim();
  result.withoutCapability = { exit: refused.status, message: refusal.split("\n").pop() };
  check(refused.status !== 0, `RB-033 relay started without cap_net_raw: ${refusal}`);
  check(/setcap cap_net_raw\+ep/.test(refusal), `RB-033 refusal does not name setcap: ${refusal}`);

  // 2. Only cap_net_raw, as nobody: frames on the wire as configured.
  const pcap = join(work, "device-side.pcap");
  const dump = spawn(TCPDUMP, ["-Z", "root", "-i", "rbDevice", "-U", "-n", "-w", pcap], { stdio: ["ignore", "ignore", "pipe"] });
  children.push(dump);
  let dumpErr = "";
  dump.stderr.on("data", (d) => (dumpErr += d));
  const relay = spawn("setpriv", [...asNobody, capped, "--raw", "rbRelay", "--listen", `127.0.0.1:${RELAY_PORT}`], {
    stdio: ["ignore", "pipe", "pipe"],
  });
  children.push(relay);
  let relayOut = "";
  relay.stdout.on("data", (d) => (relayOut += d));
  relay.stderr.on("data", (d) => (relayOut += d));
  await sleep(1000);
  check(relay.exitCode === null, `RB-033 relay with cap_net_raw exited: ${relayOut}`);
  const caps = readFileSync(`/proc/${relay.pid}/status`, "utf8");
  // setpriv execs the relay in place: same pid.
  const eff = /CapEff:\s*([0-9a-f]+)/.exec(caps)?.[1];
  const uid = /Uid:\s*(\d+)/.exec(caps)?.[1];
  result.relayProcess = { uid, capEff: eff };
  check(uid === "65534", `RB-033 relay runs as uid ${uid}`);
  check(eff === "0000000000002000", `RB-033 relay effective capabilities ${eff} (want cap_net_raw only)`);

  const headless = spawn(join(BIN, "radeau-headless"), ["--port", "0", "--data-dir", join(work, "data"), "--config-dir", join(work, "cfg")], {
    stdio: ["ignore", "pipe", "ignore"],
  });
  children.push(headless);
  const ready = JSON.parse(
    await new Promise((resolve) => {
      let buf = "";
      headless.stdout.on("data", (d) => {
        buf += d;
        if (buf.includes("\n")) resolve(buf.split("\n")[0]);
      });
    }),
  );
  const rpc = await rpcClient(ready.port);
  const config = {
    version: 1,
    name: "rb033",
    nodes: [{ name: "Zone", mac: "02:00:00:00:00:21", ip: "10.0.0.21", vlan: { id: 10, pcp: 3 } }],
    messages: [
      {
        name: "Cyclic",
        node: "Zone",
        cycleMs: 10,
        type: "udp",
        dst: { ip: "10.0.0.99", port: 30490, mac: "02:00:00:00:00:99" },
        srcPort: 40000,
        payload: "C0 FF EE 00",
        counters: [{ offset: 3, bits: 8 }],
      },
    ],
  };
  const loaded = await rpc("restbus_load", { text: JSON.stringify(config) });
  check(loaded.result?.loaded === true, `RB-033 load: ${JSON.stringify(loaded)}`);
  const started = await rpc("restbus_start", { target: { kind: "remote", address: `127.0.0.1:${RELAY_PORT}` } });
  check(started.result?.running === true, `RB-033 start on the relay: ${JSON.stringify(started)}`);
  await sleep(2000);
  const status = await rpc("restbus_status", {});
  await rpc("restbus_stop", {});
  await sleep(300);
  dump.kill("SIGINT");
  await sleep(300);

  check(existsSync(pcap), `RB-033 tcpdump wrote nothing: ${dumpErr}`);
  const all = existsSync(pcap) ? readPcap(pcap) : [];
  result.tcpdump = { frames: all.length, note: dumpErr.trim().split("\n").pop() };
  const frames = all.filter((f) => f.length >= 18 && f.readUInt16BE(12) === 0x8100);
  const mac = (b, at) => [...b.subarray(at, at + 6)].map((x) => x.toString(16).padStart(2, "0")).join(":");
  const ip = (b, at) => [...b.subarray(at, at + 4)].join(".");
  const ours = frames.filter((f) => f.readUInt16BE(16) === 0x0800 && f[27] === 17 && f.readUInt16BE(40) === 30490);
  const counters = ours.map((f) => f[f.length - 1]);
  const first = ours[0];
  result.deviceSide = {
    frames: ours.length,
    relayStatus: status.result?.remote ?? null,
    first: first && {
      dst: mac(first, 0),
      src: mac(first, 6),
      vid: first.readUInt16BE(14) & 0x0fff,
      pcp: first[14] >> 5,
      srcIp: ip(first, 30),
      dstIp: ip(first, 34),
      srcPort: first.readUInt16BE(38),
      payload: first.subarray(46).toString("hex"),
    },
  };
  check(ours.length >= 150 && ours.length <= 230, `RB-033 ${ours.length} frames on the device side in ~2 s (10 ms cycle)`);
  check(!!first, "RB-033 no tagged frame captured on the device side");
  if (first) {
    const f = result.deviceSide.first;
    check(f.dst === "02:00:00:00:00:99" && f.src === "02:00:00:00:00:21", `RB-033 MACs ${f.src} -> ${f.dst}`);
    check(f.vid === 10 && f.pcp === 3, `RB-033 VLAN ${f.vid} PCP ${f.pcp}`);
    check(f.srcIp === "10.0.0.21" && f.dstIp === "10.0.0.99" && f.srcPort === 40000, `RB-033 IPs/ports ${JSON.stringify(f)}`);
    check(f.payload.startsWith("c0ffee"), `RB-033 payload ${f.payload}`);
  }
  const steps = counters.slice(1).map((c, i) => (c - counters[i] + 256) % 256);
  check(steps.every((s) => s === 1), `RB-033 alive counter steps ${[...new Set(steps)]}`);
} catch (e) {
  failures.push(String(e?.stack ?? e));
} finally {
  for (const c of children) {
    try {
      c.kill("SIGKILL");
    } catch {
      /* gone */
    }
  }
  await sleep(200);
  rmSync(work, { recursive: true, force: true });
}

console.log(JSON.stringify(result));
if (failures.length > 0) {
  console.error(`FAIL (${failures.length}):\n- ${failures.join("\n- ")}`);
  process.exit(1);
}
console.log("e2e-relay-raw: RB-033 passed");
process.exit(0);

// --- helpers ------------------------------------------------------------------

function rpcClient(port) {
  return new Promise((resolve, reject) => {
    const sock = createConnection({ host: "127.0.0.1", port }, () => {
      let id = 0;
      let buf = "";
      const waiting = new Map();
      sock.on("data", (d) => {
        buf += d;
        let nl;
        while ((nl = buf.indexOf("\n")) >= 0) {
          const msg = JSON.parse(buf.slice(0, nl));
          buf = buf.slice(nl + 1);
          waiting.get(msg.id)?.(msg);
          waiting.delete(msg.id);
        }
      });
      resolve(
        (method, params) =>
          new Promise((res) => {
            id += 1;
            waiting.set(id, res);
            sock.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
          }),
      );
    });
    sock.on("error", reject);
  });
}

/** Frames of a classic pcap file (either byte order). */
function readPcap(path) {
  const b = readFileSync(path);
  const le = b.readUInt32LE(0) === 0xa1b2c3d4 || b.readUInt32LE(0) === 0xa1b23c4d;
  const u32 = (at) => (le ? b.readUInt32LE(at) : b.readUInt32BE(at));
  const out = [];
  for (let at = 24; at + 16 <= b.length; ) {
    const incl = u32(at + 8);
    out.push(b.subarray(at + 16, at + 16 + incl));
    at += 16 + incl;
  }
  return out;
}
