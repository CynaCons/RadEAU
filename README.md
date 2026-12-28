# RadEAU

**Measure, simulate and diagnose Automotive Ethernet, and read CAN, in one free tool.**
RadEAU is not another trace viewer: it is a measurement, simulation and
diagnostics suite. Drop in your AUTOSAR ARXML and SOME/IP becomes named
signals; plot every sample on the GPU; simulate the rest-bus; test ECUs over
DoIP; and let an AI agent query and plot your traces over MCP. Windows,
Linux and macOS, MIT licensed.

![Two Signals panes plotting decoded SOME/IP signals live](docs/images/signals.png)

**[Download the latest release](https://github.com/CynaCons/RadEAU/releases/latest)** ·
[Website](https://cynacons.github.io/RadEAU/) ·
[5-minute quick start](#quick-start-no-car-needed) ·
[Use it with your agent](#agent-access-mcp) ·
[What it doesn't do yet](#what-it-doesnt-do-yet)

## What you get

- **A full packet trace, decoded like your catalog.** Capture from a NIC
  (Npcap or libpcap), a pcap or pcapng file, a Wireshark capture or a remote
  relay. 29 protocol classes with layered dissection; SOME/IP payloads become
  named signals with units and compu texts, straight from the ARXML extract
  (service-based and signal-based events, E2E, SecOC, SOME/IP-TP).
- **CAN and CAN FD with your DBC, read-only.** Frames in the same Trace and
  plots as Ethernet, decoded with DBC files: bus load, error frames and each
  message's cycle and gaps, and the senders of each bus in the network view.
  RadEAU cannot send on a CAN bus yet.
- **Signals, every sample, on the GPU.** A WebGL2 plot that never
  decimates, with split panes, cursors, sample-and-hold, FFT and CSV export.
  Replays follow a playhead.
- **Protocol views.** SOME/IP-SD monitor with TTL countdowns and every
  subscription transition, gPTP sync tree with offset and rate charts, and a
  network topology drawn from the traffic.
- **A DoIP tester in the same window.** Raw UDS with NRC names, P2/P2\*
  timing, ECU reset recovery timing, ODX-D and DEXT import, and a diagnostic
  console rebuilt from any recording.
- **Rest-bus simulation.** Send the PDUs of the ECUs that aren't on the
  bench, from JSON or straight from the catalog, with alive counters,
  E2E Profile 6 and SecOC, edited live, on a NIC, a virtual bus or a remote
  relay.
- **Built for agents and test benches.** A free, open-source MCP server
  (92 methods) lets Claude Code, Codex or any MCP client capture, replay,
  query the trace, plot signals, send UDS, drive the rest-bus and trigger
  faults in the simulator, while you watch it happen in the UI. A headless binary runs the same engine on a
  bench machine with no screen.

| | |
|---|---|
| ![SOME/IP frame decoded into named signals from the ARXML](docs/images/trace-arxml-decode.png) | ![SOME/IP-SD monitor with service states and subscriptions](docs/images/sd-monitor.png) |
| ![DoIP console rebuilt from a recording, two testers](docs/images/doip-console.png) | ![Rest-bus message with E2E-stamped signals edited live](docs/images/restbus-signals.png) |

![gPTP sync tree: grandmaster, bridge and four end stations](docs/images/ptp-sync.png)

All screenshots are the real app running against the bundled ECU network
simulator.

## Quick start (no car needed)

1. Download `RadEAU-<version>-win64.zip` (Windows), the Linux AppImage and
   tarball, or the macOS `.dmg` and tarball from the
   [latest release](https://github.com/CynaCons/RadEAU/releases/latest),
   and unzip.
2. Run `radeau` and press **Try demo** on the first screen. The app starts its
   built-in simulator — a PTP-synchronized SOME/IP sensor-fusion network
   (camera, radar, lidar, dynamics, fusion) — loads its ARXML and opens
   **Signals** with decoded signals plotting live. No terminal needed.
3. Open **Trace** and expand a SOME/IP frame; drag more signals from the
   **Signals** tree into the plot; look at **Protocols › SOME/IP-SD** and
   **PTP**.
4. Drop your own `.pcap` / `.pcapng` capture or `.arxml` file anywhere on
   the window to open it.
5. Point it at your own network: install [Npcap](https://npcap.com/#download)
   on Windows, pick your NIC in **Settings › Interface**, and load your
   extract with **Import ARXML…** in the Trace view.

No simulator at hand? **Settings › Interface › pcap file** replays the bundled
`sensor-fusion-5s.pcap`.

## What it doesn't do yet

- CAN is read-only: no sending and no rest-bus on CAN. No LIN or FlexRay.
  Live Ethernet and CAN in the same session is not possible (a recording
  that holds both opens).
- ARXML: imports AUTOSAR Adaptive extracts (R19-11 and later; signal-based
  events from R22-11) and Classic System Descriptions (R4.0 and later,
  through the SoAd PDU routes), built against the AUTOSAR schema and tested
  on synthetic extracts. Classic secured, container and multiplexed PDUs
  and transformer-serialized signals are named in an import diagnostic but
  not decoded. E2E and SecOC on classic PDUs and TLV serialization are not
  read at all. If your extract trips the importer, please
  [open an issue](https://github.com/CynaCons/RadEAU/issues) with the
  diagnostic it shows.
- The DoIP tester, the SOME/IP-SD client and the rest-bus have run against
  the bundled simulators and recorded captures, not yet against a real ECU.
- The Linux build has had less bench time than the Windows one; the macOS
  build is new, checked on CI runners only, and not notarized by Apple.
- One maintainer; no commercial support.

## Status and documentation

v0.1.x is a bench build that grows quickly; every release is listed with its
changes in [CHANGELOG.md](CHANGELOG.md).

- Product requirements: [PRD.md](PRD.md)
- Software specifications: [docs/](docs/) (`SRS_<functionality>.md`)
- Implementation plan: [PLAN.md](PLAN.md)
- Contributing and reporting problems: [CONTRIBUTING.md](CONTRIBUTING.md)

## CAN support

| What | Where | Status |
|---|---|---|
| pcap and pcapng with SocketCAN frames, ASC and BLF logs, `candump -L` logs | Windows, Linux, macOS | Tested on synthetic files |
| Live capture through SocketCAN (`can*`, `vcan*`), classical and FD | Linux | Tested on virtual channels |
| Live capture from a Kvaser adapter through its installed driver, listen-only | Windows | Experimental: tested against a stand-in library only |
| Live capture from other adapters | Windows, macOS | Not supported yet |
| Sending | all | Not supported yet |

No adapter has been checked on real hardware. CAN databases are DBC files.
Where a file or source states no bit rate, bus load assumes 500 kbit/s and
2 Mbit/s and says so.

## Download

Each [release](https://github.com/CynaCons/RadEAU/releases) ships:

- **Windows 10/11 x64** — `RadEAU-<version>-win64.zip`, portable (no
  installer): unzip and run `radeau.exe`; install
  [Npcap](https://npcap.com/#download) separately for live capture. See
  "Bench test on another machine" below for the contents and first-run steps.
- **Linux x64** — `RadEAU_<version>_amd64.AppImage` (`chmod +x`, run), plus
  `RadEAU-<version>-linux-x64.tar.gz` with the simulator, the replay fixture
  and the catalog extract. Live capture binds your distribution's `libpcap`
  at runtime and needs the usual packet-capture privileges. The Linux build
  is built on GitHub and has had less bench time than the Windows one.
- **macOS 13+ (Apple Silicon and Intel)** — `RadEAU_<version>_universal.dmg`,
  plus `RadEAU-<version>-macos-universal.tar.gz` with the same helpers,
  fixture and catalog. Ad-hoc signed, not notarized: the first open is
  blocked by Gatekeeper until you allow it in *System Settings › Privacy &
  Security › Open Anyway*. Live capture uses the system libpcap and needs
  access to `/dev/bpf*` (Wireshark's ChmodBPF, or `sudo`). Details:
  [docs/README-macos.md](docs/README-macos.md).

Releases are built and published by [`.github/workflows/release.yml`](.github/workflows/release.yml)
when main's version (`package.json`) has no `v<version>` tag yet: merging a
version bump to main is the release, and the workflow creates the tag. A push
that leaves the version alone publishes nothing. "Run workflow" on main does
the same on request, and pushing a `v*` tag by hand still works. The release
body is that version's [CHANGELOG.md](CHANGELOG.md) section.

**Release checklist** (before merging the version bump):

- [ ] The release gate in [docs/TESTING.md](docs/TESTING.md): CI's quick checks
      green, `npm run verify` on Linux, `npm run verify -- --e2e` on Windows,
      and `release-checks.yml` when CAN or macOS code changed.
- [ ] Overnight soak on a machine that stays up, release builds
      (`cargo build --release -p radeau-headless -p ecu-netsim`, and the
      release app for `--app`):
      `node scripts/soak.mjs --profile overnight` and
      `node scripts/soak.mjs --profile overnight --app` (Linux, X display).
      Both exit 0: resident-memory slope over the last 7 h at most
      **5 MB/h headless** and **20 MB/h app**, the frame count rising at every
      sample, no process exit (PF-007). Link the two `summary.json` bundles
      from the version's CHANGELOG section.

## Stack

Tauri 2 (Rust core + WebView), React 19 + TypeScript + Vite, MUI (dark),
a planned custom WebGL2 chart engine with a wrapped Canvas2D fallback, and a
companion ECU network simulator (`ecu-netsim`) that generates a
PTP-synchronized SOME/IP sensor-fusion network for development, testing, and
demos.

## Canonical build

Exactly one supported command produces the shipping binary:

```
npm run tauri build
```

Development:

```
npm install
npm run tauri dev     # full app (Rust core + WebView)
npm run dev           # UI only, in a plain browser
```

## Running against the ECU network simulator

The companion simulator streams a PTP-synchronized SOME/IP sensor-fusion
network (camera, radar, lidar, dynamics, fusion) over a loopback monitor
link that the app consumes live:

```
cargo run -p ecu-netsim          # monitor link on 127.0.0.1:5560
npm run tauri dev                # in a second terminal
```

In the app: **Settings › Interface › Simulator link** (the address defaults
to `127.0.0.1:5560`), then **Start** from the app bar. Frames appear with
their source node names from the link handshake; the link chip in the Trace
header shows the link state. `--monitor-port` and `--seed` adjust the port and
the deterministic traffic; `--udp-target 127.0.0.1` additionally sends the
SOME/IP, SD and DoIP datagrams from real sockets so a live NIC or the Npcap
loopback adapter sees them. Debug builds default to the built-in **Dev
generator** source, which needs no external process; release builds default
to the physical interface when Npcap is installed, otherwise to pcap replay.

## Checks

```
npm run verify        # everything portable, incl. Rust tests (docs/TESTING.md)
npm run ci            # typecheck + unit tests + color lint + ID lint + dependency check
npm run test:e2e      # launches the real binary, asserts the UI is visible and streaming
npm run test:e2e:release  # after build:portable — release exe, no vite, pcap fixture
```

Note: a **debug** binary compiled by `npm run tauri dev` loads the vite dev
server (`localhost:1420`) and shows *Page not found* without it. For a
double-clickable executable use `npm run tauri build` (release, canonical),
`npm run build:portable` (portable Windows zip — see below), or
`npm run build:debug` (debug profile with embedded assets, much faster —
note it recompiles `target/debug/radeau.exe` into standalone mode until the
next `tauri dev`).

## Agent access (MCP)

RadEAU is built to be driven by an AI agent as fully as by the operator: an
agent can start and stop capture on any source, record to pcapng, open a
recording and replay it (play, pause, step, seek, speed), and read the trace —
query rows with filters, fetch any frame's full dissection, get per-protocol
statistics, export decoded JSONL. Specification:
[docs/SRS_automation.md](docs/SRS_automation.md).

The running app serves a loopback automation endpoint (`127.0.0.1:5555`);
`radeau-mcp` (shipped next to `radeau` in the release zip / tarball, built with
`cargo build --release -p radeau-mcp`) is the MCP server an agent talks to over
stdio, with 92 methods. Start RadEAU first, then register the bridge with your agent:

Claude Code:

```
claude mcp add radeau -- C:\path\to\RadEAU\radeau-mcp.exe
```

Codex (`~/.codex/config.toml`):

```toml
[mcp_servers.radeau]
command = 'C:\path\to\RadEAU\radeau-mcp.exe'
```

Any MCP client works the same way (`command` = the `radeau-mcp` binary, no
arguments). `RADEAU_AUTOMATION_PORT` overrides the port. Everything an agent
does shows up in the UI — the run control, the record switch and the replay
bar follow it, an **Agent** chip appears in the app bar while a client is
connected, and every call is written to `radeau.log`.

**A first thing to ask.** Press **Try demo** in the app, then give your agent
this prompt:

> Trigger a fault on the radar in the simulator. Then work out from the
> traffic alone what happened, plot the signals it affects, and bring the
> radar back.

`sim_fault` can stop a service's offers, drop or delay its events, step or
drift an ECU's gPTP clock, reboot or pause an ECU, or take a link down for a
moment. It only ever reaches the simulator being captured, never a real
network ([docs/SRS_automation.md](docs/SRS_automation.md) §6).

Large answers can be filtered before they reach the agent's context: every
method takes an optional `view`, for example

```json
{"limit": 500, "view": {"jq": "[.rows[] | select(.name | test(\"speed\"; \"i\")) | {idx, name}]", "maxBytes": 20000, "dump": true}}
```

`jq` keeps what the program selects, `maxBytes` cuts the rest on whole array
elements, and `dump` saves the full answer to a file in the app's
`automation-dumps` folder. The answer says how much was left out
([docs/SRS_automation.md](docs/SRS_automation.md) §3).

## DoIP tester (diagnostics)

RadEAU is also a DoIP tester, driven by agents over MCP (a Protocols › DoIP
page follows). `doip_connect` opens a named connection to an ECU or gateway
(routing activation, protocol version 3 by default, tester and ECU
addresses), `uds_request {hex: "22 F1 90"}` sends raw UDS and reports the
ack, every 0x78, the answer with NRC names, P2/P2\* overruns and latency;
`uds_result` long-polls requests that run longer than 20 s. Service 0x29
works with raw frames: the agent signs the challenge with its own backend.
With a live capture of the same interface, every message is matched to its
captured frame and timed from the wire. `doip_tester_present` keeps
sessions open (functional on a fixed cadence; off means nothing more is
sent), `doip_silent` makes the tester write nothing but alive-check answers
and your requests, and after a loss the connection comes back by itself
(fresh attempt every 200 ms). An ECU reset is timed until its first
positive answer, with every step stamped (`doip_status.lastRecovery`;
`doip_recovery_arm` for other cases). DoIP methods are refused to
automation clients on other machines unless Settings › Automation › *Allow
diagnostics from remote clients* is on. `doip-ecu-sim` (shipped in the
workspace) is a scripted DoIP entity for trying it without a vehicle. Spec:
[docs/SRS_diagnostics.md](docs/SRS_diagnostics.md).

## Rest-bus simulation

**Simulation → Rest-bus** sends the PDUs of the ECUs that are not on the
bench. Open a rest-bus config (JSON, format and limits in
[docs/SRS_restbus.md](docs/SRS_restbus.md)) or **Load example**
([fixtures/restbus/example.json](fixtures/restbus/example.json)), pick where
to transmit, and **Start**:

- **Virtual bus** — nothing leaves the PC; a `virtual` capture starts and the
  frames show in Trace, tagged Tx. Use it to check a config.
- **A NIC** — frames go out through Npcap (Windows) or libpcap (Linux;
  transmitting needs the same privilege as capturing). A live capture on the
  same NIC shows them tagged Tx.
- **Remote relay** — for a device on a lab network the PC is not on. Run
  `radeau-relay` (shipped next to `radeau`) on a host on that network and
  point RadEAU at it, usually through an SSH tunnel
  (`ssh -N -L 47800:127.0.0.1:47800 user@relay-host`, address
  `127.0.0.1:47800`). The relay receives the config and runs the schedule on
  its own clock, so a slow link cannot bunch cyclic PDUs; edits are forwarded
  live and its counters show in the table. UDP mode needs no root; raw mode
  (`--raw eth1`, needs `cap_net_raw`) sends the frames exactly as configured,
  VLAN tag and MACs included. See [docs/relay.md](docs/relay.md).

Message types: `someipEvent`, `someipSdOffer`, `udpNm`, `pduContainer`
(SoAd PDU header), `udp`, `raw`; each with `cycleMs` (0 = on demand),
`offsetMs`, alive `counters` and optional `secoc` (AES-128-CMAC). While
running, the table edits enable, cycle and payload live and sends any message
once. Per message it shows sent, missed slots, lateness and errors. Agents get
the same through `restbus_load`, `restbus_start`, `restbus_update`,
`restbus_send`, `restbus_status`, `restbus_stop`.

Payloads can be built from named signals instead of hex: **Add from
catalog** binds a SOME/IP event of the loaded network description, with its
layout, byte order, value tables, interface version and E2E Profile 6
header (stamped every send). Expand a message to set each signal with a
slider and field or a value-table choice; the next frame carries it. UdpNm
messages take a node-id/CBV layout (for example CBV at byte 0, no node id)
and expose NodeId, ControlBitVector and PNC bits as signals. Agents use
`restbus_catalog_add`, `restbus_signals`, `restbus_set_signal` and
`restbus_export`.

A loaded config also teaches the Trace its UdpNm ports, PDU-container ports
and SecOC layouts (with keys, MACs are verified) — load one with every
message disabled to use it as a decode profile only.

## Bench test on another machine

Download the release zip, or build one on a development PC (Node + Rust
required here only):

```
npm run build:portable
```

That produces `dist-portable/RadEAU-<version>-win64.zip` containing:

| File | Purpose |
|---|---|
| `radeau.exe` | Release app with embedded UI (no vite / `localhost:1420`) |
| `ecu-netsim.exe` | Local ECU network simulator |
| `sensor-fusion-5s.pcap` | Fixture for pcap-file replay |
| `sensor-fusion.arxml` | Catalog extract |
| `README-portable.md` | Target-machine instructions |

**Prerequisites on the bench machine (Windows 10/11):** WebView2 (already on
updated Windows) and [Npcap](https://npcap.com/#download) for live capture —
leave **"Restrict Npcap driver's access to Administrators only"** unchecked.
Vector VN hardware is not supported.

**First-run checklist:** unzip → double-click `radeau.exe` → **Settings ›
Dependencies** (confirm Npcap) → **Settings › Interface** (Physical /
Simulator / pcap) → **Start** from the app bar → **Export** buffered frames
as pcap when you need to keep a capture.

Optional local demo without a bench NIC:

```
ecu-netsim.exe --monitor-port 5560 --udp-target 127.0.0.1
```

then choose **Simulator link** at `127.0.0.1:5560`.

**How to report a problem:** copy the **Settings › Diagnostics** report, attach
`%LOCALAPPDATA%\com.cynacons.radeau\logs\radeau.log`, and attach a pcap export
of the buffered frames when useful.

## Headless mode (bench machine without a screen)

`radeau-headless` (in the Linux tarball) is RadEAU without a window: the same
engine and the same automation methods as the app, on port **5570** by
default, for a test runner on a bench machine. It prints one line when ready
and logs JSON lines on stderr:

```
$ radeau-headless --live eth1 --record /evidence/run-42.pcapng
{"ready":true,"port":5570,"version":"0.1.38","pid":41723}
```

Exit codes: 0 stopped (SIGTERM, SIGINT or `app_shutdown`), 2 bad arguments,
3 capture source unavailable (libpcap missing, no capture rights, unknown
interface), 4 port in use. Grant capture rights once per copy with
`sudo setcap cap_net_raw+ep radeau-headless`. For test runs, `trace_clear`,
`recording_start {path}` and `message_stats` (count, first/last UTC time,
min/mean/max interval per message over the whole session) work in both the
app and the headless binary; every `trace_query` row carries its `utc` time.
Point `radeau-mcp` at it with `RADEAU_AUTOMATION_PORT=5570`. Details and the
deployment checklist: [docs/SRS_headless.md](docs/SRS_headless.md).

## License

[MIT](LICENSE). RadEAU is a personal open-source project; it is not affiliated
with, sponsored or endorsed by any company or standards body.

The app bundles the Roboto and Roboto Mono fonts (SIL Open Font License 1.1,
through `@fontsource`); other dependencies keep their own licences
(`cargo deny check licenses` and `package-lock.json` list them).

AUTOSAR, Wireshark, Npcap, Kvaser, Vector, CANoe and other names are trademarks of
their owners and are used here only to describe compatibility. The ISO and
AUTOSAR specifications are not reproduced here; code tables carry only the
standard value names and clause references. All ARXML, ODX, DEXT and
capture files in this repository are synthetic: written by hand, generated
by the scripts beside them, or recorded from RadEAU's own simulators.
