# SRS — macOS support

RadEAU runs on macOS 13 (Ventura) and newer, Apple Silicon and Intel, from
one universal build. The engine, the decoders and the helper binaries are the
same Rust code as on Linux and Windows; what differs is how live capture
reaches the network (the system libpcap over `/dev/bpf*`), the WebView
(WKWebView, the Safari engine) and how the app is packaged and opened
(an ad-hoc signed `.dmg`, not notarized).

Owns the `MO-` prefix ([REQUIREMENT_IDS.md](REQUIREMENT_IDS.md)). Capture
semantics are [SRS_capture.md](SRS_capture.md); the user-facing notes ship as
[README-macos.md](README-macos.md) in the macOS tarball.

## 1. Requirements

The `CI` job `macos` named below ran on every push until it moved, unchanged,
to `release-checks.yml` ([TESTING.md](TESTING.md)).

| ID | Requirement | Priority | Status | Verification |
|---|---|---|---|---|
| MO-001 | The whole workspace (desktop app, radeau-headless, ecu-netsim, radeau-mcp, radeau-relay, doip-ecu-sim) builds for `aarch64-apple-darwin` and `x86_64-apple-darwin`, and its unit tests and clippy pass on macOS. BSD behaviour is handled: accepted sockets inherit the listener's non-blocking flag (ecu-netsim's monitor link set them back to blocking), `EINPROGRESS` is 36 (the DoIP tester's connect), and timing threads (the rest-bus loops of RadEAU and radeau-relay, the DoIP tester loop, doip-ecu-sim's scripted answers) ask for the Mach time-constraint policy, because macOS coalesces the timers of ordinary threads | Must | Verified | CI job `macos` (macos-latest, Apple M1 virtual, 3 CPUs), 2026-12-20: `cargo test --workspace` 784 passed, clippy `-D warnings` clean. Measured on the runner first: `sleep(1 ms)` 5.06 ms and `sleep(10 ms)` 34 ms median for an ordinary thread, 4.06 / 26.4 ms with user-interactive QoS, 1.09 / 10.15 ms with the time-constraint policy; unit `mo_001_precise_wakeups_on_macos`; RB-015 (10 ms grid over 3 s, 0 missed, mean lateness under 1 ms) and DG-020 (TesterPresent every 500 ± 5 ms) pass on macOS; release job builds both targets and `lipo` reports `x86_64 arm64` for every helper |
| MO-002 | Live capture loads the system libpcap (`/usr/lib/libpcap.A.dylib`, in the dyld shared cache since macOS 11) and reads its structures with the BSD layouts: `timeval` with a 32-bit `tv_usec`, `sockaddr` with a length byte and an 8-bit family (`AF_INET6` = 30), `poll` with a 32-bit `nfds_t` | Must | Verified | Unit (radeau-livecap ffi): packet-header offsets and sockaddr family per platform. CI `macos` (`scripts/e2e-macos.mjs live`, under sudo): `capture_list_sources` lists `lo0` with 127.0.0.1, ::1, fe80::1; a live capture on `lo0` recorded 937 frames of ecu-netsim's UDP in 5 s (SOME/IP, SD, PTP, DoIP, DHCP, DNS), times in order, 500 rows spanning 2.06 s; radeau-headless stopped with exit 0 |
| MO-003 | Without read access to `/dev/bpf*` a live capture fails with a remedy that names Wireshark's ChmodBPF (the `access_bpf` group) or sudo; Settings › Dependencies shows libpcap as installed on macOS (not "Linux only") and says whether `/dev/bpf*` is readable; the live source is offered when libpcap loads | Must | Verified | Unit (radeau-livecap): the permission message maps to the ChmodBPF remedy; CI `macos` as the unprivileged runner user: `mo_003_live_capture_on_macos_runs_or_names_chmodbpf` (radeau-headless `--live lo0` exits 3 naming ChmodBPF) and the bogus-device tests get the BPF remedy first; web unit: a WebKit-on-macOS user agent is a libpcap platform |
| MO-004 | The web bundle targets the WKWebView of macOS 13 (Safari 16) besides Chromium; the app bundle declares macOS 13 as its minimum and carries the `.icns` icon | Must | Implemented | `vite build` with `safari16`; `tauri.conf.json` `bundle.macOS.minimumSystemVersion`; the app ran in the runner's WKWebView (MO-005), macOS 13 itself not run |
| MO-005 | A macOS check (`release-checks.yml`, started by hand) builds the app bundle and drives it: the desktop app replays the 5 s fixture with the example catalog and a plotted signal, and `ui_stats` reports frames from the WebView and the chart engine used (`scripts/e2e-macos.mjs app`). The release publishes `RadEAU_<v>_universal.dmg` and `RadEAU-<v>-macos-universal.tar.gz` (universal helpers, ad-hoc signed, README-macos.md); a pull request that changes the release workflow builds every platform without publishing | Must | Verified | CI `macos`, debug `.app`: catalog of 6 services imported, `plot_set` applied, `ui_stats` fps 39.1, 8 batches/s, graph `webgl2: 2`, no context loss or fallback (WebGL2 works in WKWebView on the virtual GPU), app closed by `app_shutdown` with exit 0; screenshot in the run's `macos-smoke` artifact. Release workflow on this pull request: `RadEAU_0.1.79_universal.dmg` (19.1 MB) and the 11.5 MB tarball as run artifacts, nothing published |
| MO-006 | Gatekeeper: the app and the helpers are ad-hoc signed (Apple Silicon refuses unsigned code), not notarized; README-macos.md tells the user how to allow the first open (Privacy & Security › Open Anyway, or `xattr -dr com.apple.quarantine`) | Must | Implemented | Release job log: `Signing with identity "-"` for the app, `codesign --sign -` on each helper; the first open of a downloaded dmg on a real Mac not checked |

## 2. Not verified without a real Mac

- Opening the downloaded `.dmg` through Gatekeeper on a user's Mac (quarantine
  set by the browser), and the ChmodBPF route (the CI runner captures as root
  through `sudo`).
- WebGL2 on a real GPU: the CI runner is a virtual machine (WebGL2 ran
  there, at 39 fps).
- Timing on a real Mac: the time-constraint policy was measured on the
  runner only; on battery, a real Mac may coalesce differently.
- A USB or Thunderbolt Ethernet adapter on an automotive bench (`en*`),
  VLAN-tagged frames on macOS's BPF.
- Window behaviour: the window has no system title bar (`decorations: false`,
  as on the other platforms), so there are no macOS traffic-light buttons;
  RadEAU's own bar moves, minimises, maximises and closes it.
