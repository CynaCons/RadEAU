# SRS — One-click demo and files dropped on the window

Requested 2026-12-20 (Constantin, launch-readiness spec, section 1): "New
users currently have to run `ecu-netsim --monitor-port 5560` in a terminal,
select 'Simulator link', and click Start before seeing anything." A first-time
user should see decoded SOME/IP signals plotted live in one click, with no
terminal, from any release bundle (the Windows zip, the bare AppImage and the
Linux tarball), and the empty state should make clear that capture and ARXML
files can be dropped on the window.

Before v0.1.80 the simulator was only a separate program (`ecu-netsim`, not
inside the AppImage), and the window took no dropped files at all
(`dragDropEnabled` is off so signal drags work; PLAN backlog "ARXML import via
window drag-drop").

Owns the `DM-` prefix ([REQUIREMENT_IDS.md](REQUIREMENT_IDS.md)). The
simulator itself is [SRS_ecu_netsim.md](SRS_ecu_netsim.md); the capture source
it feeds is the Simulator link of [SRS_capture.md](SRS_capture.md).

## 1. Behaviour

```
 Trace (stopped, empty) › Welcome panel ── Try demo ──► demo_start (Tauri)
                                                         ├ ecu_netsim::spawn_embedded  (thread, 127.0.0.1:5560 / 5561)
                                                         └ CatalogState::use_embedded  (sensor-fusion ARXML)
                       WebView: Simulator link capture on the returned address
                                plot panes [speeds] [ranges] → Signals view

 drop on the window ── dropped_file_save (raw bytes) ──► <app data>/dropped/<name>
                       .arxml → catalog import (path)   .pcap/.pcapng/.cap(.gz) → replay open (path) → Trace
```

- **In-process simulator.** `ecu-netsim` is a library as well as a binary. The
  desktop app links it and runs the built-in sensor-fusion scenario on a
  background thread the first time the demo starts; it stays up until the app
  exits. It listens on loopback only: the monitor link on 5560 and the control
  channel on 5561 as the standalone simulator does, or free ports when those
  are taken (for example by a standalone simulator already running). No UDP is
  emitted. Agents trigger faults on the demo (`stop_offer`, `clock_step`, ...)
  with `sim_fault`, as on a standalone simulator (SRS_automation AU-037).
- **One press.** Try demo ends an opened capture file (Close file, CP-044) and a
  running capture, makes the embedded sensor-fusion catalog active (the
  simulator's payloads follow it; not remembered for the next start), starts a
  Simulator link capture on the in-process simulator, plots two panes and
  opens Signals in live follow. Try demo replaces the plotted signals and the
  active catalog without asking: it is meant for the first screen. The source
  stays the Simulator link afterwards (and is remembered); Start and Stop in
  the app bar work as usual, and after a restart Start brings the in-process
  simulator back on that loopback port when nothing else answers there
  (DM-006).
- **Dropped files, two routes.** On Windows the window keeps HTML5 drag and
  drop (WebView2's native drop handler would take the signal drags too), so a
  dropped file has no path: the WebView reads it and hands its bytes to the
  core, which keeps it under the app data folder's `dropped/` and returns that
  path to the usual path-based import and replay. Up to 512 MiB; bigger files
  are refused with a pointer to Recorder › Replay › Browse. Kept copies are
  not removed by the app (a remembered ARXML points at its copy). On Linux
  WebKitGTK gives an HTML5 drop no files, so `tauri.linux.conf.json` turns the
  native drop handler on: it only takes drags of file URIs (signal drags in the
  app still reach the page, checked on the running app) and hands over the
  files' own paths, with no copy and no size limit. macOS (built since v0.1.79) keeps HTML5 drag and drop like Windows and takes the same route; a drop on a Mac has not been checked.

## 2. Requirements

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| DM-001 | Try demo, in one press and without a terminal or a second program, starts the companion simulator inside the app (once per run; monitor 127.0.0.1:5560 and control 127.0.0.1:5561, free loopback ports when taken), makes the embedded sensor-fusion catalog active, ends an opened file or running capture, and starts a Simulator link capture on it; a failure is shown under the button | Must | Verified | Unit: `dm_001_embedded_simulator_listens` (spawn on free ports, the monitor link accepts); web: `demo.test.ts` (the start sequence, the error shown); desktop app on Linux: §3, decoded SOME/IP rows in the Trace and samples in Signals within 10 s of the press; Windows zip: §3 (by hand) |
| DM-002 | The demo plots, in live follow, pane 1 VehicleDynamics.DynamicsState.VehicleSpeed and FusedObjects.FusedTrackList.LeadSpeed (m/s) with the CAN signal vehicle-chassis.VehicleMotion.AccelX (CN-041) and pane 2 RadarTargets.TargetList.NearestRange and FusedObjects.FusedTrackList.LeadRange (m), and opens the Signals view; signals the catalog lacks are left out | Must | Verified | Web: `dm_002` cases in `demo.test.ts`; desktop app on Linux: §3 screenshot |
| DM-003 | A stopped Trace with no frames shows the welcome panel instead of the one-line empty state: a primary **Try demo** button with what it does, the drop target (DM-005) and where to start a real capture; a running capture with no frames yet keeps the one-line empty state. In a plain browser the demo button is disabled and says the demo runs in the desktop app | Must | Verified | Web: `WelcomePanel.render.test.tsx`; desktop app on Linux: §3 screenshot |
| DM-004 | Files dropped anywhere on the window open: `.pcap`, `.pcapng`, `.cap`, the CAN logs `.asc`, `.blf`, `.log` (CN-007) and their `.gz` form as a capture file in the Trace (as Recorder › Replay; a running capture stops first), `.arxml` as the network description (as Import ARXML; with a capture in the same drop, the ARXML first). While files are dragged over the window an overlay says what each kind does; after the drop a chip says what opened or why not (unknown kind, import error, over 512 MiB). Windows (HTML5 drop): the file is kept under `<app data>/dropped/` with a name of letters, digits, `.`, `-`, `_`; Linux (native drop): the file's own path is opened. Drags inside the app (signals) are not affected | Must | Verified | Unit: `dm_004_safe_names`, `dm_004_saves_under_dropped_folder`; web: `fileDrop.test.ts` (kinds, file drags only, ARXML before capture, refusals); desktop app on Linux: §3 (the fixture pcap and ARXML dropped from a GTK drag source, then a signal dragged onto a pane); Windows zip: §3 (by hand) |
| DM-005 | The welcome panel's drop target names the file kinds the window opens and offers the same as buttons: **Open capture…** (the capture file dialog) and **Import ARXML…** | Should | Verified | Web: `WelcomePanel.render.test.tsx` |
| DM-006 | Starting a Simulator link capture from the window on a loopback address where nothing listens starts the in-process simulator on that port first (once per run), so the Simulator link source the demo leaves in the settings works after a restart; an address where something answers, or a non-loopback one, is left alone | Must | Verified | Unit: `dm_006_sim_link_on_a_silent_loopback_port_starts_the_simulator`; desktop app on Linux: §3 (restart after the demo, Start) |
| DM-007 | A plotted signal of the demo's CAN databases is there again after a restart: when the remembered source is a loopback Simulator link and the saved plot holds such a signal, the demo's databases load before the plot is restored | Should | Implemented | Unit: `dm_007_a_saved_demo_can_plot_asks_for_the_demo_databases` |

## 3. Checks on a running app

- **Linux (cloud, Xvfb):** fresh settings folder, app started, Trace shows the
  welcome panel; press Try demo; the time from the press to the first plotted
  sample and the Trace's decoded rows are recorded in the PR. Drop the
  release tarball's `sensor-fusion-5s.pcap` and `sensor-fusion.arxml` on the
  window (from a small GTK drag source offering `text/uri-list`), then drag a
  signal onto a pane to check the native handler leaves app drags alone.
- **Windows zip (by hand):** unzip, start `radeau.exe`, press Try
  demo (no `ecu-netsim.exe` started by hand): Signals plots four curves within
  10 s. Drag `sensor-fusion-5s.pcap` from Explorer onto the window: the Trace
  lists the file. Drag `sensor-fusion.arxml`: the chip says it is the network
  description. A first launch may show a Windows Firewall prompt only if the
  simulator binds beyond loopback, which it does not.
