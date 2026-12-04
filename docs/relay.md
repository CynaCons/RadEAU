# radeau-relay — run the rest-bus on another host's network

`radeau-relay` is a small sidecar (about 1 MB, no runtime dependencies in UDP
mode) for driving a device on a lab network your PC is not on. Copy it to a
host that is on that network, start it there, and pick **Remote relay** as the
rest-bus target in RadEAU. Requirements: [SRS_restbus.md](SRS_restbus.md)
RB-030..RB-038.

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
- **One client at a time.** A second client gets `another client holds the relay`.

## Protocol

One TCP connection, records of a 16-byte header and a body: magic `RR`,
version `1`, kind, sequence number, body length (big-endian), CRC-32 of header
and body. Kinds: `Hello`/`HelloAck`, `Load` (config JSON), `Start`, `Stop`,
`Edit` (JSON), `Ping` from RadEAU; `Ack`, `Status` (JSON counters), `Error`
(code, suppressed count, message) from the relay. A corrupt record or another
protocol version is answered with an error and the connection is closed.
Details in `crates/radeau-relay/src/wire.rs`.

## What was verified, and where

In a Linux container, with network namespaces standing in for the PC, the
relay host and the device, and a TCP proxy adding 0–250 ms of random delay per
chunk between PC and relay (see the PR for numbers): UDP mode as an
unprivileged user and raw mode with only `cap_net_raw`, both captured on the
device side; cycles held to their period on the device side despite the
jittery link; live payload edits, one-shot sends, multicast/broadcast refusal,
loopback-only listening, disconnect and silence stops. Not yet done: a run
against a real device on a real lab network, and running the relay on Windows.
