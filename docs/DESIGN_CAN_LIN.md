# Design — CAN, CAN FD, DBC and LIN

Design, 2026-12-22. Approved to build: release 1 (v0.1.90 to v0.1.98), which
cannot send. v0.1.100 onwards, LIN included, needs a new approval. Requirements:
[SRS_can.md](SRS_can.md) (CN-) and [SRS_lin.md](SRS_lin.md) (LN-). Tasks:
`PLAN.md` v0.1.90 to v0.1.106. Section 9 briefs each work package so it can be
picked up from this file alone.

## 1. Where CAN enters

```mermaid
flowchart TB
  subgraph src["Sources"]
    eth["Ethernet capture\n(as today)"]
    files["Files\npcapng · ASC · BLF · candump"]
    sim["ecu-netsim\nCAN + CAN FD + LIN buses"]
    dev["CAN devices\nradeau-can (new)"]
  end
  tag["Frame + bus kind + channel (new)"]
  eth --> tag
  files --> tag
  sim --> tag
  dev --> tag
  tag --> reader["Capture reader\none thread, as today"]
  reader --> classify{"bus kind"}
  classify -- Ethernet --> ec["Ethernet classifier\n(unchanged)"]
  classify -- CAN / LIN --> cc["CAN / LIN classifier (new)"]
  ec --> ring["Frame ring · recording · replay"]
  cc --> ring
  db["Catalog\nARXML + DBC / LDF (new)"] --> dec["Signal decoder\n(shared)"]
  ring --> dec
  dec --> ui["Trace · Signals · Network · Protocols"]
  dec --> mcp["Agents (MCP)"]
```

The one structural change is the tag. Today a frame is a bare byte vector
that every consumer parses as Ethernet; `radeau-pcap` already knows the link
type and skips everything that is not Ethernet-like. The tag has to exist
before anything else, so v0.1.90 adds it and changes nothing visible.

## 2. Contracts

### 2.1 Frame

- `BusKind { Ethernet = 0, Can = 1, Lin = 2 }` and `channel: u8` travel with
  the wire bytes in `ChannelRead::Frame`, `GenFrame`, the ring, the recorder
  queue, replay and the simulator link. Channel 0 is the only Ethernet channel.
- CAN wire bytes = the link-type-227 record: identifier and flags (u32 big
  endian: bit 31 extended, bit 30 remote, bit 29 error), length, FD flags
  (`0x01` BRS, `0x02` ESI, `0x04` FDF), reserved, len8 DLC, then `length` data
  bytes. Padding seen on the wire (Linux pads to 16 or 72) is removed.
- Batch columns: `p` = `PROTO_CAN` (29), `PROTO_LIN` (30); the identifier is
  `sv << 16 | m` with bit 15 of `sv` set for 29-bit identifiers; `ty` = Data 0,
  Remote 1, Error 2, plus flags FD 16, BRS 32, ESI 64; `l` = data length;
  `po` = 8; `se`, `rc`, `vl` = -1; addresses 0. One new column, `ch: u8`.
  `codes.rs` and `wireCodes.ts` stay mirrors.
- Consumers that parse Ethernet (`analysis`, `topology`, `doip`,
  `doip_console`, `someip_stream`, `uds_decode`, `ptp_state`, `sd_state`) skip other
  bus kinds at their entry, not inside their parsers.
- Ring capacity: 65,536 frames is about 16 s of two half-loaded 500 kbit/s buses
  (roughly 2,000 frames/s each). The byte limit stays; the count limit rises to
  262,144 and is checked against CN-004.

### 2.2 Recording

`PcapngWriter` takes a list of `(name, link type)` and writes one interface
block each; packets name their interface. Ethernet-only recordings stay byte
for byte what they are today, so old files and tests are untouched.

### 2.3 Catalog

```mermaid
flowchart LR
  dbc["DBC text\nUTF-8 or cp1252"] --> p["can-dbc parser"]
  ldf["LDF text"] --> q["own small parser"]
  p --> m["FrameDb\nmessages by identifier"]
  q --> m
  m --> s["Signal\nexisting type + mux"]
  arxml["ARXML\n(as today)"] --> sv["Service / Event"] --> s
  s --> d["decode · decode_scaled"]
  s --> e["rest-bus encoder"]
```

- `Catalog` gains `databases: Vec<FrameDb>` with
  `FrameDb { id, name, kind: dbc|ldf, channels: Option<Vec<u8>>, nodes, messages }` and
  `BusMessage { frame: u32, name, length, fd, cycle_ms, sender, signals }`.
  `frame` uses bit 31 for 29-bit identifiers, the same convention DBC files use.
- `Signal` gains `mux: Option<Mux { selector: String, ranges: Vec<(u64, u64)> }>`.
  A signal decodes only if its selector decodes and its raw value is in a
  range; selectors nest, loops are refused at import. The existing
  "missing in this message" result carries a non-selected signal to the UI.
- Bit positions: Intel, byte = start / 8, slice offset = start % 8 (LSB0).
  Motorola, byte = start / 8, slice offset = 7 - start % 8 (MSB0). These are
  exactly the two conventions `BitSlice` already has.
- **Known gap to fix:** `field()` refuses slices that span more than 8 bytes, so
  a 64-bit signal that starts inside a byte (9 bytes) would vanish. Read the
  span as `u128`; change `bit_position` and the two decoders together. Slices of
  floats are refused too and must be allowed when 32 or 64 bits wide.
- `SignalKey` becomes untagged: `{service, event, signal}` as today or
  `{db, frame, signal}`. Saved plots and MCP calls of today stay valid.
- Import slots: one ARXML (as today) plus a list of databases.

### 2.4 Devices

```mermaid
flowchart TB
  picker["Settings / capture_start\nchannels, bit rates, listen-only"] --> mgr["Channel manager\none thread per channel\nbounded queue, losses counted"]
  mgr --> api["CanPort: list · open · read · write · state"]
  api --> l["SocketCAN\nLinux"]
  api --> s["slcan\nserial, all systems"]
  api --> g["gs_usb\nUSB, Windows + macOS"]
  api --> v["Vendor drivers\nWindows"]
  api --> vb["Virtual bus\nin process, all systems"]
  v --> v1["CANlib"]
  v --> v2["XL Driver Library"]
  v --> v3["PCAN-Basic"]
  l --> lk["any adapter with\na Linux kernel driver"]
```

- New crate `radeau-can`. `CanPort` is an enum (CP-001: static dispatch), not a
  trait object. `read` waits at most 100 ms and returns a frame, a state change
  or nothing. `state` returns active, warning, passive, bus-off or lost, with
  counters where the driver has them.
- `SourceSpec::Can { channels: Vec<{ driver, id, bitrate?, dataBitrate?, listenOnly = true, name? }> }`.
- Timestamps: device clocks are mapped to the host clock at open and
  checked every second; a jump over 1 ms is logged. SocketCAN's receive times
  are already the host clock, so there is nothing to map. Frames of several channels
  are delivered in arrival order.
- Vendor libraries are loaded with `libloading`, on Windows only from the system
  directory (`LOAD_LIBRARY_SEARCH_SYSTEM32`), so a file next to a capture cannot
  be picked up. The pattern exists in `radeau-livecap/src/ffi.rs`. Bindings are
  written from the public API documentation; no vendor header, library or logo
  enters the repository.

## 3. Library choices

Versions and licences read from crates.io on 2026-12-22.

| Need | Choice | Licence | Reason |
|---|---|---|---|
| DBC | `can-dbc` 10.0.0 | MIT or Apache-2.0 | Widely used. Checked: same result as cantools on a synthetic file with both byte orders, 29-bit identifiers, nested multiplexing, a float, cp1252 text |
| Linux | `socketcan` 4.0.0 | MIT | Widely used; or 200 lines of own code over `libc` if its dependencies are too many |
| Serial | `serial2` 0.2.41 | BSD-2-Clause or Apache-2.0 | `serialport` is MPL-2.0: allowed here, but permissive is simpler |
| USB | `nusb` 0.2.9 | MIT or Apache-2.0 | Pure Rust. The `gs_usb` crate is new, little used and built on libusb, so the protocol (about 600 lines) is written here |
| ASC, BLF, candump | own readers in `radeau-pcap` (`canlog`) | | `blf_asc` 0.2.0 reads the frames but drops other objects uncounted and reports no position of damage, both of which CN-007 asks for; python-can stays the reference for the fixtures |
| LDF | own parser | | No suitable Rust crate found; the grammar is small |
| Test reference only | cantools, ldfparser (MIT), python-can (LGPL-3.0), tshark (GPL) | | Run as tools to make or check fixtures. Never linked or shipped |

`cargo deny` must stay green. No crate that covers all vendors is ready:
`can-hal-rs` describes itself as unstable and not for production.

## 4. Screens

No new entry in the main rail. CAN uses the views that exist.

| View | Change |
|---|---|
| Settings › Capture | New source "CAN bus": a row per channel with adapter, support label, bit rate, FD data rate, listen-only (on), and the databases applied |
| Trace | The Channel column (already specified) fills; "Service:Method" becomes "Service:Method / ID"; name, type, length and payload as today; Protocol filter gets CAN, CAN FD, LIN |
| Trace › catalog popover | A list: the ARXML, then each DBC with its message count, channels, remove. "Import…" takes .arxml, .dbc, .ldf |
| Signals | Explorer: one group per database, then message, then signal; the message row shows the identifier. Multiplexed signals show their selector value |
| Protocols › CAN | One strip per channel (state, rates, load, errors), then the per-identifier table |
| Network | A bus is a horizontal bar with its nodes |
| Simulation › Rest-bus | "Add from catalog" lists DBC messages; the target picker lists CAN channels; "Allow sending" per real channel |
| Welcome, file drop | .dbc, .asc, .blf, .log, .ldf join the accepted files |

## 5. Test design

```mermaid
flowchart BT
  u["Unit + property tests\nevery platform, every PR"] --> r["Reference check\ncantools · tshark · ldfparser"]
  r --> i["Virtual CAN on Linux CI\nreal kernel interface"]
  i --> s["Simulated adapters + stand-in drivers\nLinux, macOS, Windows CI"]
  s --> e["End to end\nheadless on vcan, desktop app, MCP client"]
  e --> v["Vendor virtual channels\none Windows PC, by hand"]
  v --> h["Two real adapters\none terminated bus, by hand"]
```

The first five levels need no hardware and run by hand or in `release-checks.yml`
([TESTING.md](TESTING.md)); CI runs only quick checks. The sixth needs a Windows
PC with a free driver. Only the seventh can move a driver to "Verified on hardware".

**Checked on 2026-12-22.** A one-off CI run (50985881585) on the hosted Ubuntu runner loaded `vcan`, sent
11-bit, 29-bit, remote and CAN FD frames and captured all four; libpcap reports
link type 227 for the interface. `vxcan`, `can_isotp` and `can_gw` load as well.
In an unpaced flood of 200,000 frames, `candump` kept 146,567: throughput tests
must pace the sender. libpcap's send call returned success on `vcan0`, but the
receiver's output was not captured, so sending uses CAN sockets.

### 5.1 Test artifacts and where they come from

Everything is synthetic, generated by scripts in the repository, and committed
with its generator, so nobody needs the Python tools to run the tests.

| Artifact | Generator | Used by |
|---|---|---|
| `fixtures/can/vehicle-chassis.dbc`, `vehicle-powertrain-fd.dbc` | written by hand for an invented vehicle; every DBC feature of CN-021 at least once | import, simulator, demo |
| `fixtures/can/broken.dbc` | by hand, one planted error per diagnostic | CN-022 |
| `fixtures/can/decode-vectors.json` | `gen_can_fixtures.py`: values encoded and decoded by cantools | CN-023, CN-062 |
| `can-classic.pcap`, `can-fd.pcapng`, `mixed-eth-can.pcapng` | same script, own pcap packer | CN-005, CN-006 |
| `drive.asc`, `drive.blf`, `drive.log` | same script through python-can, the same 1,000 frames each | CN-007 |
| `truncated.*`, `garbage.*` | same script, cut and overwritten at a fixed seed | CN-003, CN-007 |
| `fixtures/lin/body.ldf`, `lin.pcapng`, `lin-vectors.json` | `gen_lin_fixtures.py`, checked with ldfparser | LN-001 to LN-004 |

`requirements.txt` beside the scripts pins the tools. The generators run by hand
with `--check`, which regenerates into a temporary folder and compares the decoded
content, and with `--tshark`, which reads the captures with tshark
([TESTING.md](TESTING.md)).

### 5.2 Test programs

- `can-adapter-sim` (new binary): speaks slcan on a pseudo-terminal or a TCP
  port, and can stall, unplug, corrupt and flood.
- `radeau-can-standin` (new, test-only library, never packaged): exports the
  driver functions RadEAU calls, under the vendor's function names, backed by an
  in-memory bus. It proves our calls, structures, error handling and unloading. It
  cannot prove that a real driver behaves as its documentation says.
- `scripts/e2e-can.sh`: creates two `vcan` interfaces, runs `radeau-headless`,
  sends with can-utils, compares recording and trace through MCP.
- `scripts/can-hardware-check.py`: the guided checklist of CN-050 and CN-051; it
  writes a dated report with versions, counts and pass or fail per step.

### 5.3 What stays unproven without a device

Bit timing on a real bus, error frames and bus-off, hardware timestamps and
their drift, listen-only truly not acknowledging, driver behaviour when
unplugged, USB throughput at full load. Until CN-050 passes, the README says
"Experimental" or "Tested on virtual channels" for that driver.

Cheapest way to settle it: two low-cost open-hardware USB adapters that accept both
slcan and `gs_usb` firmware, wired together with termination. One adapter alone
cannot do it: a CAN frame needs a second node to acknowledge it. The same pair
covers slcan, `gs_usb` and, on Linux, SocketCAN. CAN FD depends on the firmware
and has to be checked per adapter. Each vendor driver still needs one adapter of
that vendor.

## 6. Order of device support

1. **SocketCAN (Linux).** One interface for every adapter with a kernel driver;
   fully testable in CI except for bus errors.
2. **slcan (serial).** All three systems, no driver to install, cheapest devices.
3. **gs_usb.** The open USB protocol, for Windows and macOS.
4. **CANlib (Windows).** Its free driver installs two virtual channels, so it can
   be tried without hardware.
5. **XL Driver Library (Windows).** Free library, also offers virtual channels.
6. **PCAN-Basic (Windows).** No virtual channel found, so it stays Experimental
   until a device is there. On macOS a closed third-party library offers an almost
   identical API; not planned.

The order follows how far each one can be tested, not market share, which was
not researched.

Changed on 2026-12-28: receive-only vendor capture was brought ahead of
sending, starting with CANlib. [SRS_can.md](SRS_can.md) §3a has the licence
check. The stand-in is `crates/radeau-can/examples/canlib_standin.rs`.

## 7. LIN

LIN is a slow single-wire bus where one commander polls the others by schedule.
Devices have no common interface: the Linux patch series (2024) treats
LIN as a special case of CAN but was not found merged. So: files, LDF and
simulator first (all testable), then one serial adapter in listen mode, then
schedules. Everything above the device reuses the CAN path: frame identifier in
the same column, LDF frames as a `FrameDb`, link type 212 in pcapng.

Unverified: the exact header of link type 212 and the BLF LIN objects were not
read in full; v0.1.104 starts by checking them against tshark output.

## 8. Risks

| Risk | Answer |
|---|---|
| The bus tag breaks an Ethernet path | v0.1.90 is separate, changes nothing visible, and must pass every existing test and the perf gate unchanged |
| Sending on a real vehicle bus causes harm | Release 1 cannot send. Release 2: off by default, allowed per channel and per session (CN-060) |
| A vendor changes its licence or API | Nothing of theirs is shipped; the user installs the driver |
| `blf_asc` or `can-dbc` stops being maintained | Both sit behind our own types; fixtures and vectors stay |
| Agent-written driver code looks right and is not | Stand-ins with planted faults, then the vendor's virtual channel, then hardware; the label tells users which |

## 9. Work packages

Rules for every package: read this file, the SRS rows named, and
`CONTRIBUTING.md`. Put the requirement ID in a comment at the code and in the
test name, move the SRS row's Status with its evidence, run
`node scripts/trace-matrix.mjs`, add a CHANGELOG entry, tick the PLAN tasks.
Checks: `npm run ci`, `npm run lint:trace`, `cargo fmt --all -- --check`,
`cargo test --workspace --locked`,
`cargo clippy --workspace --all-targets --locked -- -D warnings`. UI work needs a
screenshot from the running app. Public text names no vendor or product; only
synthetic data. One package is one pull request.

A merge to `main` that changes the version in `package.json` publishes a release
by itself. So v0.1.90 to v0.1.97 leave the version alone and collect their notes
under "Unreleased" in the CHANGELOG; only the v0.1.98 pull request bumps it, and
it is merged after Constantin has tried a build of it.

```mermaid
flowchart TB
  A["v0.1.90 Bus tag"] --> C["v0.1.92 CAN in Trace"]
  B["v0.1.91 Test data"] --> C
  C --> D["v0.1.93 DBC + Signals"]
  C --> F["v0.1.95 Live CAN, Linux"]
  C --> G["v0.1.96 Log formats"]
  D --> E["v0.1.94 Simulator + demo"]
  D --> H["v0.1.97 Protocols › CAN"]
  E --> H
  F --> R1["v0.1.98 Release 1\nread, decode, plot"]
  G --> R1
  H --> R1
  R1 --> S["v0.1.100 Sending"]
  R1 --> T["v0.1.101 Serial + USB adapters"]
  R1 --> U["v0.1.102 Vendor drivers"]
  S --> R2["v0.1.103 Hardware check, Release 2"]
  T --> R2
  U --> R2
  R1 --> L1["v0.1.104 LIN files + LDF"]
  L1 --> L2["v0.1.105 LIN adapter"]
  L2 --> L3["v0.1.106 LIN schedules"]
```

| Version | Start in | Watch out for |
|---|---|---|
| v0.1.90 | `engine/channel.rs`, `frame.rs`, `dissect.rs` (ring), `recording.rs`, `replay.rs`, `simlink.rs`; `radeau-pcap` writer | The simulator link needs a bus field: bump `LINK_VERSION` and accept version 1. The remote relay stays Ethernet only and says so |
| v0.1.91 | new `fixtures/can/`, `.github/workflows/ci.yml` | Commit outputs and generator together; fixed seeds; keep the set under 2 MB |
| v0.1.92 | `radeau-proto/src/can.rs` (new), `classify.rs`, `codes.rs` + `wireCodes.ts`, `dissect.rs`, `frameModel.ts`, `traceColumns.ts`, `filter_expr.rs` + `filterExpr.ts` | `link_supported` in `radeau-pcap` now passes 227 through without an Ethernet header; the "skipped CAN" test and SRS_capture text change |
| v0.1.93 | `radeau-catalog/src/dbc.rs` (new) and `lib.rs`, `engine/catalog.rs`, `signals.rs`, `plot.rs`, `SignalsView.tsx`, `signalLists.ts`, `fileDrop.ts` | §2.3 nine-byte gap; new struct fields break test literals in `signals.rs` and `topology.rs`; settings need a `uiSetting` or a row in SRS_visual_ui §4.3a |
| v0.1.94 | `ecu-netsim/src/` (`scenario.rs`, `classic_traffic.rs` as a model, `faults.rs`, `control.rs`), `demo.ts` | Payloads encode from the committed DBC; the gateway repeats one signal on SOME/IP |
| v0.1.95 | new `radeau-can` crate, `engine/channel.rs`, `SettingsView.tsx`, `captureSource.ts`, CI job | Build on Windows and macOS with the SocketCAN part compiled out; the CI job installs `linux-modules-extra` if `modprobe vcan` fails |
| v0.1.96 | `engine/capfile.rs` | Convert once into a temporary pcapng, as gzip files are today; replay, Trace file mode and Signals then work unchanged. ASC times are relative: take the date from the header |
| v0.1.97 | `engine/analysis.rs`, new `can_state.rs`, `ProtocolsView.tsx`, `topology.rs`, `radeau-mcp` | Bus load counts stuffing bits from the real frame bits, not an average |
| v0.1.98 | all | §5 levels 1 to 5 complete; every CN row of release 1 Verified or listed as open in the release notes |
| v0.1.100 | `radeau-restbus` (`config.rs`, `engine.rs`, `catalog_bind.rs`), `RestbusPage.tsx` | Nodes need no MAC for CAN; frames are built once and patched, as today |
| v0.1.101 | `radeau-can` (`slcan.rs`, `gs_usb.rs`), new `can-adapter-sim` | slcan has no standard for FD: support one documented FD command set and detect the firmware by its version reply |
| v0.1.102 | `radeau-can` (`canlib.rs`, `xl.rs`, `pcan.rs`), stand-in library, Windows CI | Test structure sizes and offsets against the documentation; never call a driver from the UI thread |
| v0.1.103 | `scripts/can-hardware-check.py` | Needs the two adapters and a Windows PC; labels move only with a report |
| v0.1.104 to .106 | `radeau-catalog/src/ldf.rs`, `radeau-proto/src/lin.rs` | Confirm the link-type-212 header first |

## Sources

Link type 227: <https://tcpdump.org/linktypes/LINKTYPE_CAN_SOCKETCAN.html>.
Link type 212: <https://www.tcpdump.org/linktypes.html>.
CANlib virtual channels: <https://kvaser.com/developer-blog/use-kvaser-virtual-device-channel-bus/>.
XL Driver Library: <https://www.vector.com/en/business-unit/testing-validation-diagnostics/products/network-interfaces/xl-driver-library/>,
virtual channels: <https://doc.qt.io/qt-6.8/qtserialbus-vectorcan-overview.html>.
PCAN-Basic: <https://www.peak-system.com/products/software/development-packages/pcan-basic/?&L=1>;
macOS: <https://mac-can.github.io/drivers/libPCBUSB.html>.
`gs_usb` firmware:
<https://github.com/candle-usb/candleLight_fw>.
LIN on Linux: <https://lwn.net/Articles/972207/>.
Rust crates: <https://github.com/can-hal-rs-contributors/can-hal-rs>, <https://docs.rs/crate/blf_asc/latest>, <https://docs.rs/crate/can-dbc/latest>.
