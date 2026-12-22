# radeau-relay — run the rest-bus on another host's network, and capture it

`radeau-relay` is a small sidecar (about 1 MB, no runtime dependencies in UDP
mode) for driving a device on a lab network your PC is not on, and for
watching that network. Copy it to a host that is on that network, start it
there, and pick **Remote relay** as the rest-bus target or as the capture
source in RadEAU. Requirements: [SRS_restbus.md](SRS_restbus.md)
RB-030..RB-038 (rest-bus), [SRS_capture.md](SRS_capture.md) CP-029..CP-032
(capture).

```
 PC (RadEAU)  ── SSH tunnel ──▶  relay host (radeau-relay)  ── lab network ──▶  device
   config + live edits             runs the schedule on its own clock
   ◀── counters, errors ──
```

RadEAU does not stream frames. It sends the rest-bus config once (with any
edits you already made), then live edits; the relay compiles the same config
with the same engine and sends on its own clock. A slow or jittery link
between the PC and the relay therefore cannot bunch cyclic PDUs. Counters
(sent, missed, lateness, errors per message) come back four times a second
and show on the Rest-bus page as usual.

The relay carries Ethernet only, for the rest-bus and for capture: CAN is
not forwarded.

## Quick start

On the relay host:

```sh
radeau-relay --allow-multicast            # UDP mode, no root, listens on 127.0.0.1:47800
```

On the PC:

```sh
ssh -N -L 47800:127.0.0.1:47800 user@relay-host
```

In RadEAU: Simulation → Rest-bus → load a config → **Transmit on: Remote relay
(another host)** → address `127.0.0.1:47800` → **Start**. Agents do the same
with `restbus_start {"target": {"kind": "remote", "address": "127.0.0.1:47800"}}`.

## Modes

| | `--udp` (default) | `--raw <interface>` |
|---|---|---|
| Privilege | none | `cap_net_raw` (Linux) or Npcap (Windows) |
| What goes out | the UDP payload of each IPv4/UDP message, through ordinary sockets | the whole frame as configured: MACs, 802.1Q tag and priority, IPs, ports |
| Source IP / MAC | the relay host's | the configured node's |
| VLAN | none unless you `--bind` to an address on a VLAN interface | as configured |
| Raw-Ethernet messages (`type: raw`) | cannot be sent: reported as a warning at start and as errors on that row | sent |
| Source port | the configured one when it can be bound (ports below 1024 need privilege), else an ephemeral port with a warning | as configured |

Raw mode on Linux:

```sh
sudo setcap cap_net_raw+ep "$(command -v radeau-relay)"
radeau-relay --raw eth1 --allow-multicast
radeau-relay --list-interfaces           # names usable with --raw
```

Without the capability, raw mode stops at start with
`… Operation not permitted — raw mode needs cap_net_raw: sudo setcap …`.

## Safety

- **Loopback only.** The relay listens on `127.0.0.1:47800` and refuses a
  non-loopback `--listen` address unless `--allow-remote-clients` is given.
  The stream is not authenticated: reach it through SSH, which also encrypts it.
- **No group traffic by surprise.** A config that sends to a multicast
  destination (IPv4 224.0.0.0/4 or a group MAC) or to broadcast
  (255.255.255.255 or `ff:ff:ff:ff:ff:ff`) is refused at start, naming the
  messages, unless the relay was started with `--allow-multicast` /
  `--allow-broadcast`.
- **Stops with the session.** The relay stops sending the moment the TCP
  connection closes, or after 5 s without any record (RadEAU pings every
  second), so a crashed PC or a dropped tunnel never leaves it sending.
- **One client of each kind.** One rest-bus client and one capture client at a
  time; a second one gets `another client holds the relay's rest-bus` or
  `another client is capturing through the relay`.
- **Capture can be turned off.** `--no-capture` refuses remote capture.

## Remote capture, reduced to fit the link

The relay captures on its host's interface and streams the packets to RadEAU,
which shows them like any other capture (Trace, Signals, Network, recording).
Settings › Interface › Capture source **Remote relay (another host)**: relay
address, the interface on the relay host (`radeau-relay --list-interfaces`),
an optional BPF filter, and rules. Agents use
`capture_start {"source": {"kind": "remote", "address": "127.0.0.1:47800",
"interface": "eth1", "rules": ["drop udp dport 50000", "headers avtp"]}}`.

Capturing needs `cap_net_raw,cap_net_admin` on Linux:

```sh
sudo setcap cap_net_raw,cap_net_admin+ep "$(command -v radeau-relay)"
```

A vehicle network often carries more than the link to the PC (a VPN, a shared
switch, Wi-Fi). Rules, one per line, make the stream fit by dropping streams
you do not need and cutting bulk streams to their headers **on the relay**,
before they are sent. The first rule that matches a packet decides; packets
no rule matches are sent whole.

| Rule | Effect |
|---|---|
| `drop <terms>` | The packet is not sent (counted per rule). |
| `headers <terms>` | Only the headers are sent: Ethernet and VLAN tags, IPv4 or IPv6, UDP or TCP, and a SOME/IP header when one follows; for AVTP its 24-byte stream header, for PTP its 34-byte header. |
| `keep N <terms>` | The first N bytes are sent. |

Terms, all of which must hold: `udp`, `tcp`, `proto N`, `avtp`, `ether N`
(EtherType, `0x22f0` or decimal), `vlan N`, `host A`, `src A`, `dst A` (an
address or a prefix such as `10.0.0.0/24`, IPv4 or IPv6), `port N`, `sport N`,
`dport N`, `greater N` (length on the wire at least N). `#` starts a comment.

```
drop udp dport 50000          # the front camera: not needed for this test
headers udp dport 30501       # point clouds: who sends what, when, how much
headers avtp                  # audio/video streams: stream ids and timing
keep 128 host 10.0.0.7 greater 1000
```

A cut packet keeps its **length on the wire**, so frame sizes, byte counts and
data rates in RadEAU are the real ones, and the Trace detail says
`58 of 1258 bytes captured`. Its headers still decode (addresses, ports,
SOME/IP service, method, session); signals past the cut are not shown.

**Nothing is lost silently.** The counters under the source in Settings (and
`capture_status.stats.remote`) show what the relay captured and sent, with
rates now and at peak, what the rules left out, and what was **lost**: by the
link (the relay's 16 MiB send queue overflowed because the link stayed slower
than the reduced stream), by the kernel or by the interface. Lost packets also
count in the Trace **Dropped** chip. If you see link losses, add or tighten a
rule.

Measured in Linux namespaces with the link shaped to 100 Mbit/s
(`scripts/relay-capture-bench.sh`, 20 s of a 400 Mbit/s mix: camera 200 Mbit/s,
point clouds 160 Mbit/s, small SOME/IP events 40 Mbit/s): without rules
1,038,960 of 1,389,338 packets were lost on the link, all counted; with
`drop udp dport 50000` and `headers udp dport 30501` the link carried about
53 Mbit/s and every kept packet arrived, 0 lost.

## Protocol

One TCP connection, records of a 16-byte header and a body: magic `RR`,
version `2`, kind, sequence number, body length (big-endian), CRC-32 of header
and body. Kinds: `Hello`/`HelloAck`, `Load` (config JSON), `Start`, `Stop`,
`Edit` (JSON), `Ping`, `CaptureStart` (JSON: interface, filter, rules),
`CaptureStop` from RadEAU; `Ack`, `Status` (JSON counters), `Error` (code,
suppressed count, message), `Packets` (a batch of captured packets: timestamp,
length on the wire, captured length, bytes) and `CaptureStatus` (JSON
counters) from the relay. A corrupt record or another protocol version is
answered with an error and the connection is closed: RadEAU and the relay must
come from the same release. Details in `crates/radeau-relay/src/wire.rs`.

## What was verified, and where

In a Linux container, with network namespaces standing in for the PC, the
relay host and the device, and a TCP proxy adding 0–250 ms of random delay per
chunk between PC and relay (see the PR for numbers): UDP mode as an
unprivileged user and raw mode with only `cap_net_raw`, both captured on the
device side; cycles held to their period on the device side despite the
jittery link; live payload edits, one-shot sends, multicast/broadcast refusal,
loopback-only listening, disconnect and silence stops. Remote capture: the
bench above, and the app following it through the shaped link. Not yet done:
a run against a real device on a real lab network, and running the relay on
Windows.
