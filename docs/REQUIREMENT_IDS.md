# Requirement-ID registry

The **single allocator** for requirement, plan, and test numbering
(PRD §9.2/§9.4). Every prefix is owned by exactly one SRS document; an ID is
defined (appears as a requirements-table row) in its owning document only, and
is never reused or renumbered — superseded requirements are marked, not
deleted. `scripts/check-req-ids.mjs` fails CI on duplicate definitions.

## Prefixes

| Prefix | Area | Owning document | Allocated | Next free |
|---|---|---|---|---|
| VU- | Visual and UI | SRS_visual_ui.md | 001–032, 033–036 reserved (v0.1.36), 037 (v0.1.40), 038–043 reserved (v0.1.42, v0.1.43), 044 (v0.1.68), 045–047 (v0.1.99), 048–051 (UI clean-up), 052 (Windows fixes) | 053 |
| GR- | Graphing / engines | SRS_graphing.md | 001–018, 019 (v0.1.45), 020–021 (v0.1.50), 022–023 (v0.1.71), 024 (v0.1.72), 025 (v0.1.73), 026 (v0.1.77) | 027 |
| ZM- | Zoom / interaction | SRS_graphing.md | 001–003 | 004 |
| AS- | Autoscale | SRS_graphing.md | 001–004, 005 (v0.1.73) | 006 |
| LM- | Live mode / render loop | SRS_graphing.md | 001–005 | 006 |
| MG- | Multi-pane graphing | SRS_graphing.md | 001–005, 006 (v0.1.49) | 007 |
| FF- | FFT view | SRS_graphing.md | 001–005 | 006 |
| PF- | Streaming / performance | SRS_streaming.md | 001–005, 006–007 (v0.1.64) | 008 |
| SP- | SOME/IP protocol + decode | SRS_ecu_netsim.md (elaborated in SRS_protocols.md) | 001–034, 035 (v0.1.57), 036 (v0.1.58), 037 (v0.1.74), 038–040 (v0.1.99) | 041 |
| SD- | Service discovery | SRS_ecu_netsim.md | 001–008 | 009 |
| PT- | PTP / time sync | SRS_ecu_netsim.md | 001–010, 011 (v0.1.99) | 012 |
| NS- | Network simulator | SRS_ecu_netsim.md | 001–006, 007–008 (v0.1.81) | 009 |
| NV- | Network view | SRS_ecu_netsim.md | 001–008 | 009 |
| TR- | Trace view | SRS_trace_view.md | 001–023, 024 reserved (v0.1.44), 025–026 (v0.1.45), 027–028 reserved (v0.1.59), 029 (v0.1.99) | 030 |
| CP- | Capture sources and backends | SRS_capture.md | 001–032, 033–037 reserved (v0.1.37), 038–041 reserved (v0.1.45), 042 (v0.1.46), 043 (v0.1.60), 044 (v0.1.69), 045–047 (v0.1.99), 048 (UI clean-up) | 049 |
| AU- | Automation server and agent access (MCP) | SRS_automation.md | 001–028, 029 (v0.1.45), 030–032 reserved (v0.1.65), 033–035 (v0.1.66), 036–037 (v0.1.81) | 038 |
| AN- | Trace analysis | SRS_analysis.md | 001–009 | 010 |
| RB- | Rest-bus simulation | SRS_restbus.md | 001–026, 027–029 reserved (v0.1.35), 030–038 (relay) | 039 |
| DG- | Diagnostics: DoIP tester, UDS, diagnostic databases | SRS_diagnostics.md | 001–008, 010–036 used (v0.1.32, v0.1.33), 040–048 planned (v0.1.34), 049–054 (v0.1.44), 055–057 reserved (v0.1.56), 058 (v0.1.67 review) | 059 |
| HL- | Headless mode (`radeau-headless`) and the engine split | SRS_headless.md | 001–007 | 008 |
| SC- | SOME/IP-SD client: subscriptions RadEAU sends (v0.1.76, v0.1.78) | SRS_sd_client.md | 001–014 | 015 |
| MO- | macOS support: build, system libpcap, packaging (v0.1.79) | SRS_macos.md | 001–006 | 007 |
| DM- | One-click demo and files dropped on the window (v0.1.80) | SRS_demo.md | 001–006 | 007 |
| CN- | CAN and CAN FD: capture, DBC, adapters, sending (v0.1.90–v0.1.103) | SRS_can.md | 001–063 reserved | 064 |
| LN- | LIN (v0.1.104–v0.1.106) | SRS_lin.md | 001–008 reserved | 009 |

## E2E test numbers

E2E scripts are numbered `NN-e2e-topic` (PRD §9.3). Allocated: none yet.
Next free: `01`.
