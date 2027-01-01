# SRS — CAN and CAN FD

RadEAU reads, decodes, plots, records and (from the second release) sends
classical CAN and CAN FD frames next to automotive Ethernet. DBC files name
the messages and signals. This document owns the `CN-` prefix
([REQUIREMENT_IDS.md](REQUIREMENT_IDS.md)). How it is built, the diagrams and
the work packages are in [DESIGN_CAN_LIN.md](DESIGN_CAN_LIN.md); LIN is
[SRS_lin.md](SRS_lin.md).

Release 1 (v0.1.90 to v0.1.98) is being built; each row's Status says how far it is.

## 1. Scope

In scope: classical CAN 2.0 A/B (11 and 29-bit identifiers, remote and error
frames) and CAN FD (up to 64 bytes, bit-rate switch, error-state indicator).

Not in scope here, in the order they would follow: diagnostics over CAN
(ISO-TP and UDS), Ethernet and CAN captured live in one session, CAN clusters
from ARXML, MF4 logs, J1939 naming, end-to-end protection of CAN payloads,
CAN XL, FlexRay.

## 2. Support levels

A device driver carries exactly one label, shown in the channel picker, the
README and the release notes. The label is data in the driver table and moves
only with evidence recorded in §4.

| Label | Meaning |
|---|---|
| Verified on hardware | The checklist CN-050 passed on a real adapter and a two-node bus |
| Tested on virtual channels | Passed against the driver vendor's own virtual channel, no bus |
| Experimental | Passed only against RadEAU's simulated device or stand-in library |

## 3. Requirements

| ID | Requirement | Priority | Status | Verification |
|---|---|---|---|---|
| CN-001 | Every frame carries its bus kind (Ethernet, CAN, LIN) and a channel number from the source to the ring, Trace, recording and replay. Code that reads Ethernet headers never sees a frame of another bus | Must | Verified | Unit: a mixed ring of the three kinds through analysis, topology, DoIP console, SOME/IP streams and export; no CAN frame is reported as Ethernet. All existing Ethernet tests pass unchanged |
| CN-002 | A CAN frame is held and stored as the 8-byte SocketCAN header (identifier and flags big endian, length, FD flags) followed by its data without padding, the layout of pcap link type 227 | Must | Verified | Unit: byte vectors for 11-bit, 29-bit, remote, error, FD and FD with bit-rate switch; tshark reads the same identifiers, lengths and data |
| CN-003 | Each CAN frame is one Trace row; a frame whose header is too short or whose length exceeds its kind (8 or 64) is a Malformed row, never dropped and never a panic | Must | Verified | Unit and property test: random bytes of 0 to 80 through classify and dissect |
| CN-004 | The frame ring keeps at least 60 s of two 500 kbit/s buses at 50 % load, within 150 MB of memory | Must | Verified | Unit with generated frames; memory measured in the headless binary |
| CN-005 | pcap and pcapng files with link type 227 open in Trace, Signals and replay, also when one pcapng file mixes Ethernet and CAN interfaces; each capture interface becomes a channel with its name | Must | Verified | Fixtures `can-classic.pcap`, `can-fd.pcapng`, `mixed-eth-can.pcapng`: row count and every identifier equal to tshark's |
| CN-006 | A recording writes one pcapng interface per channel with its link type and name; recording, reopening and re-recording keeps every identifier, flag, byte, channel, direction and timestamp | Must | Verified | Round-trip unit test; tshark opens the recording without a warning; job `can-linux` reads a recording with tshark |
| CN-007 | ASC, BLF and candump `-L` logs open like a capture file. Objects RadEAU does not read are counted by kind and shown in the open summary | Must | Verified | The same 1,000 synthetic frames in each format give the same rows as the pcapng; a damaged file reports the position where reading stopped and keeps the frames before it; a compressed BLF block that fails its check is left out whole, because it may hold invented frames |
| CN-010 | Trace shows for a CAN row: channel name, protocol `CAN` or `CAN FD`, identifier (3 hex digits, or 8 for 29-bit), the DBC message name, type (Data, Remote, Error, with BRS/ESI), data length and data bytes | Must | Verified | Render test on the fixture rows; screenshot from the running app; render test `TraceView.can.test.tsx` |
| CN-011 | Fixed mode keeps one row per channel and identifier; the per-key delta is the message's live cycle time. An 11-bit and a 29-bit identifier of equal value are different rows | Must | Verified | Unit on the key; render test |
| CN-012 | The Trace filter accepts `can.id`, `can.channel`, `can.fd`, `can.dlc`, `can.error` and `can.name`, in the UI and in `trace_query` | Must | Verified | Rows added to `fixtures/filter-corpus.json`, run by both the Rust and the TypeScript evaluator |
| CN-013 | Expanding a CAN row shows the header fields, the data bytes and, with a DBC, the decoded signal table used for SOME/IP | Must | Verified | Unit on the layer tree; render test |
| CN-020 | A DBC file imports by menu, by drop on the window and by `catalog_import`. A loaded ARXML stays active: ARXML and one or more DBC files are used together | Must | Implemented | Unit; desktop E2E drops `vehicle-chassis.dbc` with an ARXML loaded and both decode |
| CN-021 | Import covers messages (11 and 29-bit, FD lengths), senders, signals of 1 to 64 bits in both byte orders, signed, unsigned, float and double, factor, offset, unit, value tables, comments, simple and extended multiplexing, and the cycle-time attribute; text is read as UTF-8 or Windows-1252 | Must | Verified | Every message of the synthetic DBC files compared field by field with cantools (`dbc-fields.json`) |
| CN-022 | A signal outside its message, a duplicate identifier, an unknown multiplexer or a multiplexer loop is a diagnostic naming the line or message; the rest of the file still loads. A file with no usable message is refused and the previous state stays | Must | Verified | Unit on `broken.dbc`, one diagnostic per planted error |
| CN-023 | Decoded raw and physical values equal cantools for every vector, including signals that span nine bytes; a multiplexed signal has a value only when its selector matches, and is missing otherwise | Must | Verified | `fixtures/can/decode-vectors.json`, at least 500 frames including every message, minimum, maximum and random values; absolute difference at most 1e-9 relative |
| CN-024 | Each database applies to all channels or to the channels the user picks; when two databases describe the same identifier on a channel, the first in the list decodes it and a diagnostic says so | Must | Verified | Unit; render test of the picker |
| CN-025 | Imported databases and their channel choice are restored at the next start; a file that is gone is reported and the others load | Should | Verified | Unit on settings; restart check |
| CN-030 | Signals lists each database as a group, then its messages and signals. CAN signals are dragged, plotted, measured, exported and saved like SOME/IP signals and share the time axis with them | Must | Verified | Unit on signal keys (old saved plots still load); render test; screenshot of a CAN and a SOME/IP signal in one pane |
| CN-031 | `plot_*`, `signal_subscribe`, `trace_query`, `trace_frame`, `catalog_*` and `capture_*` accept and return CAN sources, identifiers and signals; the MCP tool schemas document them | Must | Verified | Automation tests; an MCP client imports the DBC, opens the log, finds a message and plots a signal: `cn_031_an_agent_imports_a_dbc_opens_a_log_finds_a_message_and_reads_a_signal` |
| CN-032 | Protocols › CAN shows per channel: state, bit rates, estimated bus load, frame and error counts; and per identifier: name, sender, count, expected and measured cycle, jitter and gaps. The same report is `can_state` for agents | Must | Verified | Unit against the simulator's known schedule: periods within 1 %, load within 2 percentage points of a bit-exact count |
| CN-033 | Network draws a CAN bus as one bar with the DBC's senders on it. A sender is shown as seen only while its messages arrive, because a CAN frame carries no sender address | Should | Verified | Unit on the snapshot; render test |
| CN-040 | `ecu-netsim` provides a 500 kbit/s classical bus and a CAN FD bus from a built-in schedule, with faults for a missing message, a stuck value, a wrong cycle and an error burst. One signal set leaves on CAN and again on SOME/IP through the gateway | Must | Verified | Unit on schedule and payload; the simulator's frames decoded by RadEAU equal the values it was asked to send |
| CN-041 | Try demo keeps starting with one click and also shows CAN rows and one CAN signal | Should | Verified | Desktop E2E: first plotted CAN sample; screenshot |
| CN-042 | Without any adapter, an in-process virtual CAN bus carries frames between sending and capture on every platform | Must | Implemented | `cargo test -p radeau-can` on Linux, Windows and macOS (docs/TESTING.md) |
| CN-043 | On Linux, RadEAU captures every SocketCAN interface (`can*`, `vcan*`), classical and FD, with error frames, kernel timestamps and the kernel's drop counter. It shows the interface's bit rate and never changes it; a down interface is reported with the command that brings it up | Must | Verified (v0.1.95; job `can-linux` on a hosted Ubuntu runner) | `scripts/e2e-can.sh` on virtual CAN: 11/29-bit, FD, remote frames sent by an independent tool arrive identical |
| CN-044 | A capture opens one or more CAN channels at once; each frame shows its channel, and losing one channel leaves the others running and names the lost one | Must | Verified (v0.1.95; job `can-linux`) | `scripts/e2e-can.sh`: two virtual interfaces, one removed while running |
| CN-045 | 18,000 frames/s over two channels for 60 s (two 1 Mbit/s buses full of 8-byte frames) are captured and recorded with no loss | Must | Verified (v0.1.95; job `can-linux`, GitHub hosted runner, kernel 7.0: 1,080,000 sent, received and recorded at 17,999 frames/s) | `scripts/e2e-can.sh`: sent, received and recorded counts equal; result recorded with the machine's name |
| CN-046 | Serial-line adapters (slcan protocol) work on Windows, Linux and macOS: list, open with a bit rate, classical frames, FD frames where the firmware has them, unplug and reopen | Must | Planned | Against `can-adapter-sim` on Linux and macOS (pseudo-terminal) and Windows (TCP transport); real device: CN-050 |
| CN-047 | USB adapters with the open `gs_usb` protocol work on Windows and macOS without an extra driver package from RadEAU; on Linux the kernel's own driver is used through SocketCAN | Should | Planned | Protocol unit tests against an in-memory device; real device: CN-050 |
| CN-048 | On Windows, vendor adapters work through the driver the user already installed. RadEAU loads the library at run time from the system folder, ships none of it, and names the missing driver when it is absent | Must | Implemented (Kvaser only, against the stand-in; no real driver run yet) | A Windows run with stand-in libraries built from this repository; then the vendor's free virtual channel (CN-051). Kvaser: `cargo test -p radeau-can` (`tests/kvaser.rs`) |
| CN-049 | A driver call that fails, blocks or returns a bad length never freezes the window or crashes the engine; the channel goes to an error state with the driver's text | Must | Implemented (Kvaser) | Stand-in library and adapter simulator with planted faults: error code, 5 s stall, over-long frame, unplug. `cn_049_*` in `radeau-can` and `radeau-engine` |
| CN-050 | Hardware checklist, per driver, on a terminated two-node bus: wrong and right bit rate, FD, listen-only leaves the bus untouched, error passive and bus-off, timestamps against the second adapter, unplug, 10 minutes at full load | Must | Planned | Run by hand with `scripts/can-hardware-check.py`, which writes a report; the report is attached to the support-level change |
| CN-051 | Virtual-channel checklist on a Windows PC with the vendor's free driver: list, open, send and receive between two channels, FD where offered | Must | Planned | `scripts/can-hardware-check.py --virtual`, report attached. Kvaser: `scripts/can/kvaser_virtual_check.py` (not yet run against the driver) |
| CN-060 | Sending is off for every real channel until the user allows it for that channel in the running session; the choice is never saved. Agents get an error until then | Must | Planned | Unit on every send path; automation test |
| CN-061 | Adapters open in listen-only mode by default where the driver has it. Where it does not, or on Linux where the system decides, the picker says that RadEAU's adapter acknowledges frames | Must | Implemented (Kvaser and SocketCAN) | Unit on the open parameters given to each driver; render test |
| CN-062 | The rest-bus sends CAN and CAN FD messages picked from the DBC: cycle, offset, signal values, counters, multiplexed groups, one-shot send, and its own frames marked Tx | Must | Planned | Encoded bytes equal cantools; cycle error on virtual CAN under 1 ms mean at 100 messages; RB-015 still passes |
| CN-063 | A bus that goes bus-off or an adapter that is unplugged stops sending on that channel, says why, and does not resume by itself | Must | Planned | Stand-in library and adapter simulator |

## 3a. Vendor licence check (2026-12-28)

Before any vendor code, the terms were read. RadEAU ships no vendor file and
loads only the driver the user installed.

| Vendor | What was read | Result |
|---|---|---|
| Kvaser | The BSD-new or GPLv2 header of the Linux SDK, and the licence (`Kvaser-EULA.pdf`) in the Windows driver 5.53.673 and CANlib SDK 5.53.676 installers, unpacked without being run (2026-12-31). Clause 2.1(g) bars using the drivers with hardware that emulates Kvaser's without written consent. Programs built with the software may be distributed on conditions, among them a copyright notice, limits on using Kvaser's name and holding Kvaser harmless; only files marked redistributable may be shipped | Built, with bindings written from the BSD header; RadEAU ships no Kvaser file. The owner reads and accepts the licence when installing |
| Vector | The public pages and the start of the XL Driver Library manual. The licence text that comes with the download has not been read; the header says all rights reserved | Not built: the manual's CAN FD structures could not be read, and the licence in the download is still to be read |
| PEAK | The end user licence agreement and the PCAN-Basic read-me. Clause 4.4 forbids developing works based on the documentation; use with other makers' hardware is prohibited | Not built. The owner decides |

The driver licences were not reviewed by a lawyer.

## 4. Verified on hardware

No device has been checked. Each entry will give the date, driver, adapter
kind, firmware, operating system, report file and what failed.
