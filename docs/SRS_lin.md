# SRS — LIN

LIN support, planned after CAN ([SRS_can.md](SRS_can.md)). Owns the `LN-`
prefix ([REQUIREMENT_IDS.md](REQUIREMENT_IDS.md)). Design:
[DESIGN_CAN_LIN.md](DESIGN_CAN_LIN.md) §7. All rows are Planned; no code.

LIN has no common device interface on any system: the Linux patches that
would present LIN as a SocketCAN device were still in review in the versions
found (May 2024), so LIN starts with recorded files and the simulator, and
reaches devices one adapter at a time.

| ID | Requirement | Priority | Status | Verification |
|---|---|---|---|---|
| LN-001 | pcap and pcapng files with link type 212 and LIN frames in BLF logs open in Trace: channel, frame identifier 0 to 63, name, data, checksum kind and result, and errors (no response, checksum, parity, framing) | Must | Planned | Synthetic files; tshark shows the same identifiers, data and errors |
| LN-002 | Protected identifier parity and both checksum models (classic, enhanced) are computed and compared with the captured values | Must | Planned | Vectors for all 64 identifiers and both models from an independent Python script |
| LN-003 | LDF files import: nodes, signals, frames, encodings with units and text values, schedule tables; errors are diagnostics naming the line | Must | Planned | Every frame of `body.ldf` compared with ldfparser |
| LN-004 | LIN signals decode, plot, filter (`lin.id`, `lin.channel`, `lin.error`) and answer agents like CAN signals | Must | Planned | Decode vectors from ldfparser; filter corpus |
| LN-005 | Protocols › LIN lists each frame with its schedule slot, measured period, missing responses and checksum errors | Should | Planned | Unit against the simulator's schedule |
| LN-006 | `ecu-netsim` provides a LIN bus with a schedule table and faults for a missing response and a wrong checksum | Must | Planned | Unit; RadEAU reports exactly the planted faults |
| LN-007 | One low-cost serial LIN adapter works in listen mode on Windows, Linux and macOS | Should | Planned | Adapter simulator; then the hardware checklist on a real bus |
| LN-008 | RadEAU can run a schedule table as the commander and answer as a responder, with the sending rules of CN-060 | Could | Planned | Simulated bus; then a real responder |
