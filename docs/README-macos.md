# RadEAU — macOS (Apple Silicon and Intel)

`RadEAU_<version>_universal.dmg` holds the application: open it and drag
RadEAU to Applications. It runs on macOS 13 (Ventura) and newer, natively on
both Apple Silicon and Intel Macs.

## First open: Gatekeeper

RadEAU is ad-hoc signed but not notarized by Apple (the project has no Apple
Developer ID). The first time you open it, macOS says it "could not verify
RadEAU is free of malware" and offers only *Done* or *Move to Trash*. To allow
it once:

1. Click *Done*.
2. Open *System Settings → Privacy & Security*, scroll to *Security*, and
   click *Open Anyway* next to "RadEAU was blocked". Confirm with your
   password or Touch ID.

Or, in Terminal, remove the download quarantine before the first open:

```sh
xattr -dr com.apple.quarantine /Applications/RadEAU.app
```

The same applies to the command-line helpers of the tarball
(`xattr -dr com.apple.quarantine RadEAU-<version>-macos-universal`).

## Live capture

macOS ships libpcap, so nothing needs installing. Capturing reads
`/dev/bpf*`, which only root may open by default. Either:

- install Wireshark's *ChmodBPF* package (in the Wireshark disk image); it
  creates the `access_bpf` group, adds you to it and opens `/dev/bpf*` to the
  group at every boot. Log out and in once afterwards; or
- start RadEAU (or `radeau-headless`) with `sudo`.

*Settings → Dependencies* shows libpcap and says whether `/dev/bpf*` is
readable for you. The loopback interface is `lo0`; Ethernet adapters are
`en0`, `en1`, … (USB adapters get the next free number).

## Helpers (`RadEAU-<version>-macos-universal.tar.gz`)

- `ecu-netsim`: the companion simulator
  (`./ecu-netsim --monitor-port 5560 --udp-target 127.0.0.1`).
- `sensor-fusion-5s.pcap` and `sensor-fusion.arxml`: a replay fixture and its
  network description.
- `radeau-mcp`: the MCP server that lets an AI agent drive the running app
  (project README, "Agent access").
- `radeau-relay`: runs a rest-bus on another host's lab network
  (docs/relay.md in the project repository). Raw mode needs `/dev/bpf`
  access as above.
- `doip-ecu-sim`: a scripted DoIP entity for trying the DoIP tester
  (`./doip-ecu-sim --listen 127.0.0.1:13400`).
- `radeau-headless`: RadEAU without a window, for a bench machine or a test
  runner (`./radeau-headless --help`).

Settings and logs live in `~/Library/Application Support/com.cynacons.radeau`
and `~/Library/Logs/com.cynacons.radeau`.
