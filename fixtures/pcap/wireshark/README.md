# Wireshark fixtures (CP-038..041, GR-019)

Real files written by Wireshark's tools (dumpcap, tshark, editcap, mergecap;
Wireshark 4.2.2) on 2026-12-10, from the first 1.5 s of
`../sensor-fusion-5s.pcap` (ecu-netsim traffic) sent onto a veth pair.
Remade by `scripts/wireshark-fixtures/make.sh` (root, Linux).

| File | Made with | What it covers |
|---|---|---|
| `eth-veth.pcapng` | `dumpcap -i vws0` | The Ethernet original: 487 frames |
| `any-sll2.pcapng` | `dumpcap -i any -y LINUX_SLL2`, then `tshark -Y "sll.ifindex == …"` to keep vws0 | Linux cooked v2 (276), the default of a Linux "any" capture |
| `any-sll.pcap` | `dumpcap -i any -y LINUX_SLL -P`, receive side kept by `tshark -Y` | Linux cooked v1 (113), classic pcap |
| `vlan10.pcapng` | `dumpcap -i vws0`, frames sent tagged VLAN 10 | 802.1Q |
| `two-interfaces.pcapng` | `dumpcap -i vws0 -i vws2` | Two IDBs in one file (672 frames) |
| `tun-rawip.pcapng` | `dumpcap -i vwtun0`, the IPv4 packets written into a tun device | Raw IP (101): a VPN adapter (304 frames) |
| `eth-veth-ns.pcap` | `editcap -F nsecpcap eth-veth.pcapng` | Classic nanosecond pcap |
| `merged-eth-sll2.pcapng` | `mergecap eth-veth.pcapng any-sll2.pcapng` | Per-packet link types: an Ethernet and an SLL2 interface (974 frames) |
| `any-sll2.pcapng.gz` | `gzip -9` of `any-sll2.pcapng` | gzip (Wireshark 4.2's command-line tools cannot write gzip; its GUI writes the same format) |

`radeau-engine` tests (`tracefile::tests::cp_041_*`, `signals::tests::gr_019_*`)
check that each file decodes to the same rows and signal samples as
`eth-veth.pcapng`.
