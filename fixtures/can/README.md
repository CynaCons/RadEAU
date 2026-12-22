# CAN test data

Synthetic: an invented vehicle with a chassis bus (classical CAN, channel 0)
and a powertrain bus (CAN FD, channel 1). The DBC files are written by hand;
everything else comes from `scripts/can/gen_can_fixtures.py`, which uses
cantools and python-can as the independent reference. Do not edit the outputs.

| File | What it holds |
|---|---|
| `vehicle-chassis.dbc` (Windows-1252), `vehicle-powertrain-fd.dbc` (UTF-8) | every DBC feature of CN-021 |
| `broken.dbc` | one planted error per diagnostic of CN-022 |
| `decode-vectors.json` | data bytes with the raw and physical value of every signal present |
| `can-classic.pcap`, `can-fd.pcapng`, `mixed-eth-can.pcapng` | link type 227 captures, alone and mixed with Ethernet |
| `drive.asc`, `drive.blf`, `drive.log`, `drive.pcapng` | the same 1,000 frames in each format |
| `truncated.*`, `garbage.*` | the same files cut, or overwritten in the middle |
