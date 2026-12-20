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

| ID | Requirement | Priority | Status | Verification |
|---|---|---|---|---|
| MO-001 | The whole workspace (desktop app, radeau-headless, ecu-netsim, radeau-mcp, radeau-relay, doip-ecu-sim) builds for `aarch64-apple-darwin` and `x86_64-apple-darwin`, and its unit tests and clippy pass on macOS | Must | Verified | CI job `macos` (macos-latest, Apple Silicon): `cargo test --workspace`, `cargo clippy -D warnings`; release job `macos` builds both targets |
| MO-002 | Live capture loads the system libpcap (`/usr/lib/libpcap.A.dylib`, in the dyld shared cache since macOS 11) and reads its structures with the BSD layouts: `timeval` with a 32-bit `tv_usec`, `sockaddr` with a length byte and an 8-bit family (`AF_INET6` = 30), `poll` with a 32-bit `nfds_t` | Must | Verified | Unit (radeau-livecap ffi): packet-header offsets and sockaddr family per platform; CI `macos` smoke: `capture_list_sources` lists `lo0` with 127.0.0.1 and a live capture on `lo0` records the simulator's UDP with times that run forward with the wall clock |
| MO-003 | Without read access to `/dev/bpf*` a live capture fails with a remedy that names Wireshark's ChmodBPF (the `access_bpf` group) or sudo; Settings › Dependencies shows libpcap as installed on macOS (not "Linux only") and says whether `/dev/bpf*` is readable; the live source is offered when libpcap loads | Must | Implemented | Unit (radeau-livecap): the permission message maps to the ChmodBPF remedy on macOS; web unit: the platform of a WebKit-on-macOS user agent is the libpcap one |
| MO-004 | The web bundle targets the WKWebView of macOS 13 (Safari 16) besides Chromium; the app bundle declares macOS 13 as its minimum and carries the `.icns` icon | Must | Implemented | `vite build` with `safari16`; `tauri.conf.json` `bundle.macOS.minimumSystemVersion` |
| MO-005 | CI builds the macOS app bundle and drives it: the desktop app replays the 5 s fixture with the example catalog and a plotted signal, and `ui_stats` reports frames from the WebView and the chart engine used (`scripts/macos-smoke.py`). The release publishes `RadEAU_<v>_universal.dmg` and `RadEAU-<v>-macos-universal.tar.gz` (universal helpers, ad-hoc signed, README-macos.md); a pull request that changes the release workflow builds every platform without publishing | Must | Verified | CI job `macos` (smoke `app`); release workflow on its own pull request: the dmg and the tarball as run artifacts |
| MO-006 | Gatekeeper: the app and the helpers are ad-hoc signed (Apple Silicon refuses unsigned code), not notarized; README-macos.md tells the user how to allow the first open (Privacy & Security › Open Anyway, or `xattr -dr com.apple.quarantine`) | Must | Implemented | Release job: `codesign --sign -` on each helper, `signingIdentity "-"` for the app; first open on a real Mac not checked |

## 2. Not verified without a real Mac

- Opening the downloaded `.dmg` through Gatekeeper on a user's Mac (quarantine
  set by the browser), and the ChmodBPF route (the CI runner captures as root
  through `sudo`).
- WebGL2 on a real GPU: the CI runner is a virtual machine; `ui_stats.graph`
  records which engine it drew with there.
- A USB or Thunderbolt Ethernet adapter on an automotive bench (`en*`),
  VLAN-tagged frames on macOS's BPF.
- Window behaviour: the window has no system title bar (`decorations: false`,
  as on the other platforms), so there are no macOS traffic-light buttons;
  RadEAU's own bar moves, minimises, maximises and closes it.
