# SRS — Headless mode (`radeau-headless`)

`radeau-headless` runs RadEAU without a window: the same engine and the same
JSON-RPC automation port as the desktop app, for a bench machine with no
screen driven by a test runner. The first target is the Linux bench machine
next to 1M59-LinuxB, where the runner starts one instance per run and talks
to it on the same machine.

Owns the `HL-` prefix ([REQUIREMENT_IDS.md](REQUIREMENT_IDS.md)). The methods
are [SRS_automation.md](SRS_automation.md); capture and recording semantics are
[SRS_capture.md](SRS_capture.md).

## 1. Structure

```
            crates/radeau-engine  (HL-001)
  capture · decoding · recording · replay · rest-bus · DoIP · catalog ·
  settings · JSON-RPC automation port          Engine = all shared state
                     │  every window update: Engine::emit → EventSink (HL-002)
          ┌──────────┴───────────┐
   src-tauri (desktop)      crates/radeau-headless
   WindowSink → WebView     no sink: nothing is encoded, no batches are
   60 thin #[tauri::command] accumulated, capture does not wait for a UI
   wrappers, window events   CLI, ready line, signals, exit codes (HL-003..006)
```

- `Engine` holds what Tauri's managed state held before (capture, catalog,
  recording, replay, rest-bus, DoIP, settings, signals, UI stats). Its
  `state::<T>()` and `State<'_, T>` mirror Tauri's, so the moved code reads as
  it did.
- The desktop app's commands keep their names, parameters and results; the
  WebView is unchanged. A `trace:cleared` event (AU-023) is the only new event.
- Capture already sent its updates through one trait (`CaptureEvents`); the
  engine applies the same idea to every module.

## 2. Command line

```
radeau-headless [--port N] [--bind IP --allow IP...] [--capture JSON | --live IFACE [--filter BPF]]
                [--record PATH] [--catalog ARXML] [--data-dir DIR] [--config-dir DIR]
                [--recordings-dir DIR] [--version] [--help]
```

| Item | Behaviour |
|---|---|
| Port | `--port`, default **5570** (the desktop app keeps 5555, so both can run on one machine); `0` picks a free port and the ready line names it |
| Bind | loopback by default; another address needs `RADEAU_AUTOMATION_TOKEN` (32+ characters) and at least one `--allow` (AU-002). Unlike the desktop app, a refused bind exits 2 instead of falling back to loopback |
| Ready line | once the port is open and the launch options have run, exactly one line on stdout: `{"ready":true,"port":5570,"version":"0.1.38","pid":1234}`. Nothing else is ever written to stdout |
| Logs | JSON lines on **stderr** (and in `<data-dir>/logs/radeau.log`); a failure's last stderr line carries `exitCode` |
| Exit codes | `0` stopped · `2` bad arguments, refused bind, bad `--capture`, catalog that does not import · `3` capture source unavailable, including libpcap missing or no capture permission · `4` port in use · `101` a crash (the panic is logged first) |
| Stop | SIGTERM, SIGINT or `app_shutdown`: rest-bus stopped, capture stopped, recording closed, exit 0 within 2 s (a watchdog exits at 1.9 s if a stop hangs) |
| One instance per port | the port is the lock: a second instance on a used port exits 4 without a ready line |
| State | settings and presets in `$XDG_CONFIG_HOME/com.cynacons.radeau.headless`, data in `$XDG_DATA_HOME/com.cynacons.radeau.headless`; nothing is restored at start (unlike the desktop app's VU-031), so every run begins the same |

## 3. Requirements

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| HL-001 | Capture, decoding, recording, replay, the rest-bus, DoIP, the network description, settings and the automation port live in the `radeau-engine` crate; the desktop app is a host that forwards its Tauri commands (same names, parameters, results) to the engine and behaves as before | Must | Verified | Unit: engine state is shared between clones; every pre-split Rust test passes unchanged in the engine (220 + 2 desktop tests). Running desktop app (Linux, Xvfb): simulator capture through the automation port, 51 batches/s and 60 fps reported by the WebView, emitted = received, trace view live |
| HL-002 | Every update meant for a window leaves the engine through one interface (`EventSink`), already encoded as JSON; the desktop app forwards it to its WebView; the headless engine has no sink, encodes nothing, keeps no frame batches and does not wait for a UI before ending a session | Must | Verified | Unit: a windowed engine forwards the encoded payload; a headless one drops events without error |
| HL-003 | `radeau-headless` prints one ready line `{ready, port, version, pid}` on stdout once its port is open and its launch options ran; exit codes 0 stopped, 2 bad arguments, 3 capture source unavailable, 4 port in use; one instance per port | Must | Verified | Process test: ready line with the bound port and the child's pid; a second instance on that port exits 4 with no stdout; `--port nope` exits 2; `--live` on a missing interface exits 3 with `exitCode: 3` on the last stderr line |
| HL-004 | Logs are JSON lines on stderr, written by the log thread so a slow reader never blocks capture; stdout carries only the ready line | Must | Verified | Process test: every stderr line parses as JSON |
| HL-005 | Same methods and message format as the desktop app, so `radeau-mcp` (with `RADEAU_AUTOMATION_PORT=5570`) and runner clients work with both; `ui_stats` stays and answers `-32004` "not supported by radeau-headless" | Must | Verified | Unit: headless `ui_stats` returns -32004; process test: `capture_status` and `ui_stats` over TCP |
| HL-006 | SIGTERM, SIGINT and `app_shutdown` stop the rest-bus and the capture, close the recording and exit 0 within 2 s | Must | Verified | Process test: SIGTERM during a capture with `--record` exits 0 in under 2 s and the recording file is a complete pcapng; `app_shutdown` exits 0. Cloud run: SIGTERM exit in 8 ms with a 220 KB recording |
| HL-007 | One Linux x64 binary built on Ubuntu 22.04 (runs on glibc 2.35 and newer), shipped in the Linux release tarball; libpcap is loaded at run time, so a machine without it starts and answers, and a live capture then fails with exit 3 / `-32000` naming the package to install; capture rights come from `cap_net_raw` on the binary | Must | Verified | Release workflow builds it on `ubuntu-22.04` and now fails when a tarball binary needs a glibc symbol version above 2.35 (weak references excluded). v0.1.63 (`crates/radeau-headless/tests/portability.rs`): even built on Ubuntu 24.04 (glibc 2.39) the binary's strongest requirement is GLIBC_2.34 (2.39 only for std's weak `pidfd_spawnp`/`pidfd_getpid`), libpcap is not linked; without libpcap `--live lo` exits 3 "libpcap is not installed", with it (root) the capture runs. Earlier cloud run: as user `nobody` with `setcap cap_net_raw+ep`, `--live lo` captured and recorded; without the capability it exits 3 naming `setcap` |

## 4. Deployment (LinuxB)

1. Check the machine: `ldd --version` (glibc 2.35 or newer) and
   `ldconfig -p | grep libpcap` (install `libpcap0.8` on Ubuntu/Debian if it
   is missing; RadEAU starts without it but cannot capture live).
2. Put the binary next to the relay, one folder per version, e.g.
   `/opt/radeau/radeau-headless-<version>/radeau-headless` beside
   `radeau-relay-0.1.30`.
3. Grant capture rights once per copy (a new copy loses them):
   `sudo setcap cap_net_raw+ep /opt/radeau/radeau-headless-<version>/radeau-headless`.
   `cap_net_raw` alone was enough for a live capture in the cloud check; the
   error message still mentions `cap_net_admin`, which also works.
4. The runner starts it per run and waits for the ready line:

   ```
   radeau-headless --port 5570 --catalog /path/extract.arxml \
       --live eth1 --filter "udp or tcp port 13400" --record /evidence/run-42/start.pcapng
   ```

   Per case: `trace_clear`, `recording_start {path: ".../case-N.pcapng"}`,
   the case, `message_stats {key, minCount}` for cycle times,
   `recording_stop`. At the end `app_shutdown` (or SIGTERM).
5. Capture is local, so the relay is not needed on this machine. To drive it
   from an agent, point `radeau-mcp` at it with `RADEAU_AUTOMATION_PORT=5570`.

Not checked yet: LinuxB itself (glibc version, libpcap, interface names), and
the release workflow's build of the binary (runs at the next tag).
