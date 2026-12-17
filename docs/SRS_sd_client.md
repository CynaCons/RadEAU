# SRS — SOME/IP-SD client (subscriptions)

Requested 2026-12-17 (Constantin): "Is there a way for us to configure
subscriptions? For SD? We need one, with normal user configs. And storable in
terms of user settings." Until then RadEAU only followed SOME/IP-SD passively
(the SD monitor, NV-002) and the rest-bus could only send Offers (RB-005);
nothing sent a Subscribe, so an ECU whose events flow only to subscribers
(SD-003) stayed silent unless another client on the network asked for them.

The SD client makes RadEAU a SOME/IP-SD client of its own: the user lists the
eventgroups to subscribe to, RadEAU finds the services, subscribes to every
matching offer, renews, and shows what the ECUs answered and how many events
arrive. The list is a user setting (`settings.json` › `sdClient`).

Owns the `SC-` prefix ([REQUIREMENT_IDS.md](REQUIREMENT_IDS.md)). The methods
are listed in [SRS_automation.md](SRS_automation.md); the SD wire format is
[SRS_ecu_netsim.md](SRS_ecu_netsim.md) §SD and
[SRS_protocols.md](SRS_protocols.md).

## 1. Behaviour

```
 Protocols › SOME/IP-SD › Subscriptions  ─┐        sd_client_* (automation, MCP)
                                          ▼
                     crates/radeau-engine/src/sd_client.rs
        Core (sans I/O): rows, timers, wire  ◄── thread "sd-client": UDP sockets
                                                  SD port (group joined) + event ports
```

- **Sockets, not the capture driver.** The client uses ordinary UDP sockets on
  the local address the user chose: the SD port (default 30490, bound with
  SO_REUSEADDR to the wildcard so multicast arrives, the SD group joined on the
  local address's interface) and one socket per event port bound to the local
  address. No capture privilege is needed, the operating system answers ARP
  for the address, and a capture on the same interface shows the exchange in
  the Trace and the SD monitor like any other client's.
- **Find.** Every enabled row that has seen no offer is searched for with
  FindService (instance and major as configured, "any" = 0xFFFF / 0xFF) sent
  to the SD group, one message per second for all of them.
- **Subscribe.** An OfferService (TTL > 0) that matches a row (service, the
  instance unless "any", the major version unless "any") is answered with a
  SubscribeEventgroup sent unicast to the offer's SD endpoint (source address
  and port of the offer): offered instance and major, the row's TTL and
  eventgroup, and one IPv4 endpoint option (local address, UDP, the row's
  event port). Rows for the same server go in one message and share equal
  options. A row stays with the server whose offer it took until that offer
  goes away. Each cyclic offer renews the subscription; without offers it is
  renewed at half its TTL.
- **Answers.** SubscribeEventgroupAck → `acked` with the Ack's TTL counting
  down; Ack with TTL 0 (Nack) → `nacked` (asked again at each offer, the row
  staying `nacked` until an Ack);
  an Ack TTL that runs out → `expired` (asked again every second while the
  offer stands); StopOffer or an offer TTL that runs out → `searching`.
- **Events.** A datagram on an event port counts for the rows with that port
  whose service id the SOME/IP header carries; one matching no row is counted
  as `otherEvents`. Events carry no eventgroup, so rows that share a port and
  a service show the same count, marked `shared port`; give each
  eventgroup its own port to count them apart.
- **Stop.** StopSubscribeEventgroup (TTL 0) to each server for every row that
  asked or was acked; then the sockets close. The app does the same when it
  exits. The final status stays readable.
- **SD header.** Session ids count from 1 (multicast and each unicast peer
  separately), the reboot flag is set until a counter wraps, the unicast flag
  always.
- **Never by itself.** The list comes back at start; the client starts only
  when the user (or an agent) starts it, because it sends on the network.
  The list cannot be changed while the client runs.

## 2. Panel (Protocols › SOME/IP-SD, above the SD monitor)

Fields: Local address, SD port, SD group, Start / Stop. A table with one row
per subscription: On, Name, Service, Instance (`any` or an id), Eventgroup,
Major (`any` or 0..254), TTL s, Event port, then the live State (dot and word
with the TTL left when acked and the reason, which names the server), Ack / Nack, Events (count and age of the
last), and a remove button; Add subscription under it. Ids are typed as
`0x…` hex or decimal. A field that does not read gets the dashed 2 px outline
(VU-023) and the list is not saved until it reads; otherwise it is saved
600 ms after the last change. The caption under the table says what was sent
and received.

## 3. Requirements

| ID | Requirement | Priority | Status | Acceptance criteria |
|---|---|---|---|---|
| SC-001 | A subscription list (≤ 64 rows: name, serviceId, instanceId or any, eventgroupId, majorVersion or any, ttl 1..0xFFFFFF s, eventPort, enabled) with a local IPv4 address, SD port (30490) and SD group (224.244.224.245) is a user setting: `settings.json` › `sdClient`, written when it changes (autosave rules, VU-038), read back at start, never started by itself | Must | Verified | Unit: `sc_001_sc_008_methods_keep_the_list_in_settings_and_refuse_edits_while_running` (set, then a new settings state reads the same list); `every_core_setting_has_an_inventory_row_vu_039`; web: the panel shows the saved list and saves an edit (`SdClientPanel.render.test.tsx`); running app: see §4 |
| SC-002 | A config is checked before it is kept and every problem is named with its place: unknown keys, addresses, ports, TTL 0, an event port equal to the SD port, duplicate service/instance/eventgroup rows; start also needs a local address and an enabled row; the list cannot change while the client runs | Must | Verified | Unit: `sc_002_configs_are_checked_and_ids_read_as_hex_or_numbers`, the methods test refuses `sd_client_set` while running; web: an unreadable field is outlined and not saved, Start stays disabled without an address or an enabled row |
| SC-003 | Start opens the SD and event sockets on the local address (errors such as a taken port or an address not on this machine come back from start) and sends FindService to the SD group once a second for every enabled row without an offer; SD session ids count per destination, reboot flag until the counter wraps, unicast flag set | Must | Verified | Unit: `sc_003_finds_until_an_offer_once_a_second`, `sc_003_to_sc_007_client_subscribes_to_an_ecu_over_udp` (127.0.0.1 client, 127.0.0.2 ECU, real sockets) |
| SC-004 | A matching OfferService is answered with SubscribeEventgroup unicast to the offer's SD endpoint with the offered instance and major, the row's TTL and eventgroup and an IPv4 endpoint option (local address, UDP, event port); one message per server, equal options shared; a row stays with its server, and an `any` instance row with the first instance offered there, until that offer goes | Must | Verified | Unit: `sc_004_an_offer_is_answered_with_a_subscribe_carrying_our_endpoint` (byte layout of entries and options, pinned instance not taken, own multicast ignored), `sc_004_an_any_instance_row_stays_with_the_first_instance_offered`; UDP test above |
| SC-005 | Ack → acked with the TTL left; Nack → nacked; renewal on each offer and at half the TTL; an Ack TTL that runs out → expired and asked again; StopOffer or an offer TTL that runs out → searching; every change is logged with its reason | Must | Verified | Unit: `sc_005_ack_nack_renewal_and_expiry`, `sc_005_a_nacked_row_asks_again_at_each_offer_without_flapping`, `sc_005_offers_that_stop_or_run_out_send_the_row_back_to_searching` |
| SC-006 | Stop (and app exit) sends StopSubscribeEventgroup for every row that asked or was acked, closes the sockets and keeps the final status readable | Must | Verified | Unit: `sc_006_stop_sends_stop_subscribe_for_what_was_asked`; UDP test: the ECU receives the StopSubscribe, the ports can be bound again |
| SC-007 | Events on an event port are counted per row by SOME/IP service id (count, bytes, age of the last), rows sharing a port and service marked as sharing the count; others are counted apart | Should | Verified | Unit: `sc_007_events_are_counted_per_subscription`; UDP test: one event counted |
| SC-008 | `sd_client_get`, `sd_client_set {config}`, `sd_client_start`, `sd_client_stop`, `sd_client_status` on the automation port and MCP, the same methods the panel calls | Must | Verified | Unit: the methods test; radeau-mcp method list equals SRS_automation's; running app over 127.0.0.1:5555: see §4 |
| SC-009 | Protocols › SOME/IP-SD › Subscriptions panel as §2: edit the list, Start / Stop, per-row state with reason, server, acks / nacks, TTL left, events; editing closed while running | Must | Verified | Web: `SdClientPanel.render.test.tsx` (states, caption, locked fields, start/stop calls); running app: see §4 |

## 4. Checked in the running app

2026-12-17, Linux debug build under Xvfb (WebKitGTK). The ECU was
`scripts/examples/sd_ecu.py --ip 10.0.0.2 --service 0x1102:1:1,2 --service
0x1103:1:1 --period 50` in its own network namespace, RadEAU on 10.0.0.1 over
a veth pair, a live capture on that interface. Six rows: 0x1102 eventgroups 1
and 2 (port 40001), 0x1102 eventgroup 9 (not offered by the ECU), 0x1103
instance 1 major 1, 0x1104 (not offered), 0x1105 disabled.

- `sd_client_set` over 127.0.0.1:5555 wrote `sdClient` to `settings.json` with
  hex ids; after a restart the panel listed the six rows and the client was
  stopped.
- Start (pressed in the panel): within 6 ms of the first offer the three
  offered eventgroups were `acked` (TTL 3 s / 5 s counting down), eventgroup 9
  `nacked`, 0x1104 `searching`, 0x1105 `off`; four seconds in: 8 SD messages
  and offers received, 7 finds and 16 subscribes sent, 4 acks per acked row.
  The ECU logged one Subscribe per eventgroup with endpoint 10.0.0.1:40001 /
  40003. Events counted: 0x1103 85 in about 4 s (20/s), the two 0x1102 rows
  170 each, marked `shared port`.
- The SD monitor below, which reads the capture only, showed the four
  subscriptions from 10.0.0.1 (three `acked`, one `nacked`), so the wire
  carried what the panel claims.
- Stop: the ECU logged StopSubscribe for the three acked eventgroups and the
  SD monitor turned them `stopped`. `app_shutdown` with the client running
  did the same.
- Typing 70000 as a port: dashed outline, "Not saved", Start disabled;
  typing 40001 back saved it within a second (checked in the file).
- Found and fixed during the check: a nacked row flipped to `subscribing` and
  back at every offer, filling the log; the table did not fit a 1440 px window
  with the rail open (now only the remove buttons need the scrollbar there);
  two rows sharing a port and service counted every event on the first row
  only.

Not checked: a real ECU, Windows, an address that is not on this machine
(start returns the bind error), another SD stack on the same host and port.
