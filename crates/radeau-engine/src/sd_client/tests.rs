use super::*;
use radeau_proto::sd::{
    ENTRY_FIND_SERVICE, ENTRY_OFFER_SERVICE, ENTRY_SUBSCRIBE_EVENTGROUP,
    ENTRY_SUBSCRIBE_EVENTGROUP_ACK,
};

fn sub(service: u16, eventgroup: u16, port: u16) -> Subscription {
    Subscription {
        name: String::new(),
        service_id: service,
        instance_id: ANY_INSTANCE,
        eventgroup_id: eventgroup,
        major_version: ANY_MAJOR,
        ttl: 3,
        event_port: port,
        enabled: true,
    }
}

fn config(subs: Vec<Subscription>) -> SdClientConfig {
    SdClientConfig {
        local_ip: "10.0.0.1".into(),
        subscriptions: subs,
        ..SdClientConfig::default()
    }
}

const ECU: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 20), 30490);

/// An SD message as an ECU sends it.
fn ecu_sd(entries: &[radeau_proto::sd::SdEntry]) -> Vec<u8> {
    let mut payload = Vec::new();
    radeau_proto::sd::build_entries(0xC0, entries, &mut payload);
    let h = radeau_proto::someip::SomeIpHeader {
        service_id: 0xFFFF,
        method_id: 0x8100,
        length: 8 + payload.len() as u32,
        client_id: 0,
        session_id: 1,
        protocol_version: 1,
        interface_version: 1,
        message_type: radeau_proto::someip::MSG_NOTIFICATION,
        return_code: 0,
    };
    let mut out = Vec::new();
    radeau_proto::someip::build(&h, &payload, &mut out);
    out
}

fn offer(service: u16, instance: u16, ttl: u32) -> Vec<u8> {
    ecu_sd(&[radeau_proto::sd::SdEntry {
        entry_type: ENTRY_OFFER_SERVICE,
        service_id: service,
        instance_id: instance,
        major_version: 1,
        ttl,
        minor_version: 0,
    }])
}

fn ack(service: u16, instance: u16, eventgroup: u16, ttl: u32) -> Vec<u8> {
    ecu_sd(&[radeau_proto::sd::SdEntry::eventgroup(
        ENTRY_SUBSCRIBE_EVENTGROUP_ACK,
        service,
        instance,
        1,
        ttl,
        eventgroup,
    )])
}

/// (SD flags, session id, entries, raw options) of a message we sent.
fn decode(out: &Out) -> (u8, u16, Vec<radeau_proto::sd::SdEntry>, Vec<u8>) {
    let (h, payload) = radeau_proto::someip::parse(&out.bytes).unwrap();
    assert_eq!((h.service_id, h.method_id), (0xFFFF, 0x8100));
    assert_eq!(h.length as usize, out.bytes.len() - 8);
    let msg = radeau_proto::sd::parse(payload).unwrap();
    let entries_len = u32::from_be_bytes(payload[4..8].try_into().unwrap()) as usize;
    let options = payload[8 + entries_len + 4..].to_vec();
    (msg.flags, h.session_id, msg.entries, options)
}

#[test]
fn sc_002_configs_are_checked_and_ids_read_as_hex_or_numbers() {
    let v = json!({
        "localIp": "192.168.1.10",
        "subscriptions": [
            {"serviceId": "0x1101", "eventgroupId": 1, "eventPort": 40001},
            {"name": "radar", "serviceId": 4354, "instanceId": "0x0002", "eventgroupId": "0x10",
             "majorVersion": 1, "ttl": 5, "eventPort": 40002, "enabled": false}
        ]
    });
    let c = parse_config(&v).unwrap();
    assert_eq!(c.sd_port, 30490);
    assert_eq!(c.group, "224.244.224.245");
    assert_eq!(c.subscriptions[0].instance_id, 0xFFFF);
    assert_eq!(c.subscriptions[0].major_version, 0xFF);
    assert_eq!(c.subscriptions[0].ttl, 3);
    assert!(c.subscriptions[0].enabled);
    assert_eq!(c.subscriptions[1].service_id, 0x1102);
    // Stored with hex ids, and read back equal.
    let stored = serde_json::to_value(&c).unwrap();
    assert_eq!(stored["subscriptions"][1]["serviceId"], "0x1102");
    assert_eq!(serde_json::from_value::<SdClientConfig>(stored).unwrap(), c);

    let bad = json!({
        "localIp": "300.1.1.1",
        "group": "x",
        "sdPort": 30490,
        "subscriptions": [
            {"serviceId": "0x1101", "eventgroupId": 1, "eventPort": 30490, "ttl": 0},
            {"serviceId": "0x1101", "eventgroupId": 1, "eventPort": 40001},
            {"serviceId": "0x1101", "eventgroupId": 1, "eventPort": 40001},
        ]
    });
    let p = parse_config(&bad).unwrap_err();
    let all = p.join("\n");
    for needle in [
        "localIp \"300.1.1.1\"",
        "group \"x\"",
        "subscriptions[0]: ttl",
        "subscriptions[0]: eventPort 30490 is the SD port",
        "subscriptions[2]: the same service, instance and eventgroup as subscriptions[1]",
    ] {
        assert!(all.contains(needle), "{needle} missing in {all}");
    }
    let typo = json!({"subscriptions": [{"serviceId": 1, "eventGroupId": 1, "eventPort": 1}]});
    assert!(parse_config(&typo).unwrap_err()[0].contains("unknown key \"eventGroupId\""));
    assert!(parse_config(&json!({"localip": "1.2.3.4"})).unwrap_err()[0].contains("unknown key"));
    assert!(parse_config(
        &json!({"subscriptions": [{"serviceId": "0x10000", "eventgroupId": 1, "eventPort": 1}]})
    )
    .is_err());
    // An empty local address may be saved, but not started.
    let draft = parse_config(
        &json!({"subscriptions": [{"serviceId": 1, "eventgroupId": 1, "eventPort": 40001}]}),
    )
    .unwrap();
    assert!(Core::new(&draft).is_err());
    let mut none = config(vec![sub(1, 1, 40001)]);
    none.subscriptions[0].enabled = false;
    assert!(Core::new(&none)
        .unwrap_err()
        .join(" ")
        .contains("no enabled subscription"));
}

#[test]
fn sc_003_finds_until_an_offer_once_a_second() {
    let mut c = Core::new(&config(vec![
        sub(0x1101, 1, 40001),
        sub(0x1101, 2, 40001),
        sub(0x2202, 1, 40002),
    ]))
    .unwrap();
    let t0 = Instant::now();
    let out = c.tick(t0);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].to, SocketAddrV4::new(DEFAULT_GROUP, 30490));
    let (flags, session, entries, options) = decode(&out[0]);
    assert_eq!(flags, 0xC0, "reboot + unicast");
    assert_eq!(session, 1);
    assert!(options.is_empty());
    // Two services (the two 0x1101 rows share one find).
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().all(|e| e.entry_type == ENTRY_FIND_SERVICE
        && e.instance_id == 0xFFFF
        && e.major_version == 0xFF));
    assert!(c.tick(t0 + Duration::from_millis(500)).is_empty());
    let again = c.tick(t0 + Duration::from_millis(1000));
    assert_eq!(decode(&again[0]).1, 2, "the session counts up");
    // Offered services are no longer searched for.
    c.on_sd(t0 + Duration::from_millis(1100), ECU, &offer(0x1101, 1, 3));
    let later = c.tick(t0 + Duration::from_millis(2000));
    let finds: Vec<_> = later
        .iter()
        .filter(|o| o.to.port() == 30490 && *o.to.ip() == DEFAULT_GROUP)
        .collect();
    assert_eq!(finds.len(), 1);
    let (_, _, entries, _) = decode(finds[0]);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].service_id, 0x2202);
    assert_eq!(c.counters.finds_sent, 5);
}

#[test]
fn sc_004_an_offer_is_answered_with_a_subscribe_carrying_our_endpoint() {
    let mut c = Core::new(&config(vec![
        sub(0x1101, 1, 40001),
        sub(0x1101, 2, 40002),
        sub(0x3303, 1, 40003),
    ]))
    .unwrap();
    let t0 = Instant::now();
    let out = c.on_sd(t0, ECU, &offer(0x1101, 7, 3));
    assert_eq!(
        out.len(),
        1,
        "one message for both eventgroups of the server"
    );
    assert_eq!(out[0].to, ECU, "unicast to the offer's SD endpoint");
    let (flags, session, entries, options) = decode(&out[0]);
    assert_eq!(flags, 0xC0);
    assert_eq!(session, 1);
    assert_eq!(entries.len(), 2);
    for (e, eg) in entries.iter().zip([1u16, 2]) {
        assert_eq!(e.entry_type, ENTRY_SUBSCRIBE_EVENTGROUP);
        assert_eq!(
            (e.service_id, e.instance_id, e.major_version, e.ttl),
            (0x1101, 7, 1, 3)
        );
        assert_eq!(e.eventgroup_id(), eg);
    }
    // Option runs: entry 0 -> option 0, entry 1 -> option 1, one option each.
    let raw = &out[0].bytes[16 + 8..];
    assert_eq!(&raw[1..4], &[0, 0, 0x10]);
    assert_eq!(&raw[16 + 1..16 + 4], &[1, 0, 0x10]);
    assert_eq!(
        options,
        [
            [0, 9, 4, 0, 10, 0, 0, 1, 0, 0x11, 0x9C, 0x41],
            [0, 9, 4, 0, 10, 0, 0, 1, 0, 0x11, 0x9C, 0x42]
        ]
        .concat()
    );
    let rows = c.status_rows(t0);
    assert_eq!(rows[0].state, "subscribing");
    assert_eq!(rows[0].instance_id, "0x0007");
    assert_eq!(rows[0].server.as_deref(), Some("10.0.0.20:30490"));
    assert_eq!(rows[2].state, "searching");
    // Another instance pinned in the config is not taken.
    let mut pinned = sub(0x1101, 1, 40001);
    pinned.instance_id = 2;
    let mut c = Core::new(&config(vec![pinned])).unwrap();
    assert!(c.on_sd(t0, ECU, &offer(0x1101, 7, 3)).is_empty());
    // Our own find looped back is ignored.
    let me = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), 30490);
    let mut c = Core::new(&config(vec![sub(0x1101, 1, 40001)])).unwrap();
    assert!(c.on_sd(t0, me, &offer(0x1101, 1, 3)).is_empty());
    assert_eq!(c.counters.sd_received, 0);
}

#[test]
fn sc_005_ack_nack_renewal_and_expiry() {
    let mut c = Core::new(&config(vec![sub(0x1101, 1, 40001), sub(0x1101, 2, 40002)])).unwrap();
    let t0 = Instant::now();
    c.on_sd(t0, ECU, &offer(0x1101, 1, TTL_INFINITE));
    c.on_sd(
        t0,
        ECU,
        &ecu_sd(&[
            radeau_proto::sd::SdEntry::eventgroup(
                ENTRY_SUBSCRIBE_EVENTGROUP_ACK,
                0x1101,
                1,
                1,
                3,
                1,
            ),
            radeau_proto::sd::SdEntry::eventgroup(
                ENTRY_SUBSCRIBE_EVENTGROUP_ACK,
                0x1101,
                1,
                1,
                0,
                2,
            ),
        ]),
    );
    let rows = c.status_rows(t0);
    assert_eq!((rows[0].state, rows[0].acks), ("acked", 1));
    assert_eq!(rows[0].ttl_left_s, Some(3.0));
    assert_eq!(rows[0].reason, "Ack from 10.0.0.20, TTL 3 s");
    assert_eq!((rows[1].state, rows[1].nacks), ("nacked", 1));
    // An Ack from another host or for another instance changes nothing.
    let stranger = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 99), 30490);
    c.on_sd(t0, stranger, &ack(0x1101, 1, 2, 3));
    c.on_sd(t0, ECU, &ack(0x1101, 9, 2, 3));
    assert_eq!(c.status_rows(t0)[1].state, "nacked");
    // The offer has no expiry and is not repeated: renewal at half the TTL.
    assert!(c.tick(t0 + Duration::from_millis(1400)).is_empty());
    let renew = c.tick(t0 + Duration::from_millis(1500));
    assert_eq!(renew.len(), 1);
    let (_, session, entries, _) = decode(&renew[0]);
    assert_eq!(session, 2, "per-peer unicast session");
    assert_eq!(entries.len(), 1, "the nacked row waits for the next offer");
    assert_eq!(entries[0].eventgroup_id(), 1);
    // No Ack to the renewal: expired after the first Ack's TTL, then resent.
    let t3 = t0 + Duration::from_millis(3000);
    let out = c.tick(t3);
    assert_eq!(c.status_rows(t3)[0].state, "expired");
    assert_eq!(out.len(), 1, "an expired row asks again");
    c.on_sd(t3, ECU, &ack(0x1101, 1, 1, 3));
    assert_eq!(c.status_rows(t3)[0].state, "acked");
    let log: Vec<_> = c.log.iter().map(|l| (l.row, l.from, l.to)).collect();
    assert_eq!(
        log,
        [
            (0, "searching", "subscribing"),
            (1, "searching", "subscribing"),
            (0, "subscribing", "acked"),
            (1, "subscribing", "nacked"),
            (0, "acked", "expired"),
            (0, "expired", "acked"),
        ]
    );
}

#[test]
fn sc_005_offers_that_stop_or_run_out_send_the_row_back_to_searching() {
    let mut c = Core::new(&config(vec![sub(0x1101, 1, 40001)])).unwrap();
    let t0 = Instant::now();
    c.on_sd(t0, ECU, &offer(0x1101, 1, 3));
    c.on_sd(t0, ECU, &ack(0x1101, 1, 1, 3));
    // Cyclic offers re-subscribe and keep it acked.
    let t1 = t0 + Duration::from_secs(1);
    let out = c.on_sd(t1, ECU, &offer(0x1101, 1, 3));
    assert_eq!(out.len(), 1);
    assert_eq!(c.status_rows(t1)[0].state, "acked");
    // StopOffer.
    c.on_sd(t1, ECU, &offer(0x1101, 1, 0));
    let r = &c.status_rows(t1)[0];
    assert_eq!(
        (r.state, r.reason.as_str(), r.server.clone()),
        ("searching", "StopOffer from 10.0.0.20", None)
    );
    let finds = c.tick(t1);
    assert_eq!(decode(&finds[0]).2[0].entry_type, ENTRY_FIND_SERVICE);
    // A silent server: the offer's TTL runs out.
    c.on_sd(t1, ECU, &offer(0x1101, 1, 2));
    let t4 = t1 + Duration::from_secs(2);
    c.tick(t4);
    assert_eq!(c.status_rows(t4)[0].reason, "offer TTL ran out");
    assert_eq!(c.status_rows(t4)[0].state, "searching");
}

#[test]
fn sc_004_an_any_instance_row_stays_with_the_first_instance_offered() {
    let mut c = Core::new(&config(vec![sub(0x1101, 1, 40001)])).unwrap();
    let t0 = Instant::now();
    let out = c.on_sd(t0, ECU, &offer(0x1101, 7, 3));
    assert_eq!(decode(&out[0]).2[0].instance_id, 7);
    // The same ECU offers a second instance: the row does not move to it.
    assert!(c.on_sd(t0, ECU, &offer(0x1101, 8, 3)).is_empty());
    c.on_sd(t0, ECU, &ack(0x1101, 7, 1, 3));
    let row = &c.status_rows(t0)[0];
    assert_eq!((row.state, row.instance_id.as_str()), ("acked", "0x0007"));
    // Instance 8 going away is not this row's StopOffer.
    c.on_sd(t0, ECU, &offer(0x1101, 8, 0));
    assert_eq!(c.status_rows(t0)[0].state, "acked");
    c.on_sd(t0, ECU, &offer(0x1101, 7, 0));
    assert_eq!(c.status_rows(t0)[0].state, "searching");
    // Free again, it takes whichever instance is offered next.
    let out = c.on_sd(t0, ECU, &offer(0x1101, 8, 3));
    assert_eq!(decode(&out[0]).2[0].instance_id, 8);
}

#[test]
fn sc_006_stop_sends_stop_subscribe_for_what_was_asked() {
    let mut c = Core::new(&config(vec![sub(0x1101, 1, 40001), sub(0x2202, 1, 40002)])).unwrap();
    let t0 = Instant::now();
    c.on_sd(t0, ECU, &offer(0x1101, 1, 3));
    c.on_sd(t0, ECU, &ack(0x1101, 1, 1, 3));
    let out = c.stop();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].to, ECU);
    let (_, _, entries, options) = decode(&out[0]);
    assert_eq!(entries.len(), 1);
    assert_eq!(
        (
            entries[0].entry_type,
            entries[0].ttl,
            entries[0].eventgroup_id()
        ),
        (ENTRY_SUBSCRIBE_EVENTGROUP, 0, 1)
    );
    assert_eq!(options.len(), 12);
    assert!(c.status_rows(t0).iter().all(|r| r.state == "off"));
    assert_eq!(c.counters.stop_subscribes_sent, 1);
}

#[test]
fn sc_007_events_are_counted_per_subscription() {
    let mut c = Core::new(&config(vec![sub(0x1101, 1, 40001), sub(0x2202, 1, 40001)])).unwrap();
    let t0 = Instant::now();
    let event = |service: u16| {
        let h = radeau_proto::someip::SomeIpHeader {
            service_id: service,
            method_id: 0x8001,
            length: 8 + 4,
            client_id: 0,
            session_id: 1,
            protocol_version: 1,
            interface_version: 1,
            message_type: radeau_proto::someip::MSG_NOTIFICATION,
            return_code: 0,
        };
        let mut out = Vec::new();
        radeau_proto::someip::build(&h, &[1, 2, 3, 4], &mut out);
        out
    };
    c.on_event(t0, 40001, &event(0x2202));
    c.on_event(t0, 40001, &event(0x2202));
    c.on_event(t0, 40001, &event(0x1101));
    c.on_event(t0, 40001, &event(0x5555));
    c.on_event(t0, 40001, &[1, 2]);
    let rows = c.status_rows(t0 + Duration::from_millis(250));
    assert_eq!((rows[0].events, rows[1].events), (1, 2));
    assert_eq!(rows[1].event_bytes, 40);
    assert_eq!(rows[1].last_event_ago_s, Some(0.25));
    assert_eq!(c.counters.other_events, 2);
    assert!(!rows[1].events_shared);
    // Events carry no eventgroup: two rows on one port and service share the count.
    let mut c = Core::new(&config(vec![sub(0x2202, 1, 40001), sub(0x2202, 2, 40001)])).unwrap();
    c.on_event(t0, 40001, &event(0x2202));
    let rows = c.status_rows(t0);
    assert_eq!((rows[0].events, rows[1].events), (1, 1));
    assert!(rows[0].events_shared && rows[1].events_shared);
}

#[test]
fn sc_005_a_nacked_row_asks_again_at_each_offer_without_flapping() {
    let mut c = Core::new(&config(vec![sub(0x1101, 9, 40001)])).unwrap();
    let t0 = Instant::now();
    c.on_sd(t0, ECU, &offer(0x1101, 1, 3));
    c.on_sd(t0, ECU, &ack(0x1101, 1, 9, 0));
    let out = c.on_sd(t0 + Duration::from_secs(1), ECU, &offer(0x1101, 1, 3));
    assert_eq!(out.len(), 1, "asked again");
    assert_eq!(c.status_rows(t0)[0].state, "nacked");
    c.on_sd(t0 + Duration::from_secs(1), ECU, &ack(0x1101, 1, 9, 0));
    assert_eq!(c.status_rows(t0)[0].nacks, 2);
    assert_eq!(
        c.log.len(),
        2,
        "searching -> subscribing -> nacked, then quiet"
    );
}

/// A free UDP port on `ip`.
fn free_port(ip: Ipv4Addr) -> u16 {
    UdpSocket::bind(SocketAddrV4::new(ip, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// SC-003, SC-004, SC-005, SC-006, SC-007 over real sockets: an ECU on 127.0.0.2 answers the
/// client on 127.0.0.1 (unicast "group", so no multicast route is needed).
#[cfg(target_os = "linux")]
#[test]
fn sc_003_to_sc_007_client_subscribes_to_an_ecu_over_udp() {
    let client_ip = Ipv4Addr::LOCALHOST;
    let ecu_ip = Ipv4Addr::new(127, 0, 0, 2);
    let sd_port = free_port(ecu_ip);
    let event_port = free_port(client_ip);
    let ecu = UdpSocket::bind(SocketAddrV4::new(ecu_ip, sd_port)).unwrap();
    ecu.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let state = SdClientState::default();
    let cfg = SdClientConfig {
        local_ip: client_ip.to_string(),
        sd_port,
        group: ecu_ip.to_string(),
        subscriptions: vec![sub(0x1101, 1, event_port)],
    };
    state.start(&cfg).unwrap();
    assert!(state.start(&cfg).unwrap_err().contains("already running"));
    let mut buf = [0u8; 1500];
    // Find arrives from the client's SD port.
    let (n, from) = ecu.recv_from(&mut buf).unwrap();
    assert_eq!(
        from,
        SocketAddr::from(SocketAddrV4::new(client_ip, sd_port))
    );
    let find = decode(&Out {
        to: ECU,
        bytes: buf[..n].to_vec(),
    });
    assert_eq!(find.2[0].entry_type, ENTRY_FIND_SERVICE);
    ecu.send_to(&offer(0x1101, 1, 3), from).unwrap();
    // Subscribe with our endpoint.
    let subscribe = loop {
        let (n, _) = ecu.recv_from(&mut buf).unwrap();
        let d = decode(&Out {
            to: ECU,
            bytes: buf[..n].to_vec(),
        });
        if d.2[0].entry_type == ENTRY_SUBSCRIBE_EVENTGROUP {
            break d;
        }
    };
    let port = event_port.to_be_bytes();
    assert_eq!(
        subscribe.3,
        [0, 9, 4, 0, 127, 0, 0, 1, 0, 0x11, port[0], port[1]]
    );
    ecu.send_to(&ack(0x1101, 1, 1, 3), from).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let mut event = Vec::new();
    radeau_proto::someip::build(
        &radeau_proto::someip::SomeIpHeader {
            service_id: 0x1101,
            method_id: 0x8001,
            length: 9,
            client_id: 0,
            session_id: 1,
            protocol_version: 1,
            interface_version: 1,
            message_type: radeau_proto::someip::MSG_NOTIFICATION,
            return_code: 0,
        },
        &[42],
        &mut event,
    );
    ecu.send_to(&event, SocketAddrV4::new(client_ip, event_port))
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let st = state.status();
    assert!(st.running);
    assert_eq!(st.rows[0].state, "acked", "{st:?}");
    assert_eq!(st.rows[0].events, 1);
    let end = state.stop();
    assert!(!end.running);
    assert_eq!(end.rows[0].state, "off");
    assert_eq!(
        state.status().rows[0].events,
        1,
        "the final status stays readable"
    );
    let stop = loop {
        let (n, _) = ecu.recv_from(&mut buf).unwrap();
        let d = decode(&Out {
            to: ECU,
            bytes: buf[..n].to_vec(),
        });
        if d.2[0].entry_type == ENTRY_SUBSCRIBE_EVENTGROUP && d.2[0].ttl == 0 {
            break d;
        }
    };
    assert_eq!(stop.2[0].eventgroup_id(), 1);
    // The ports are free again.
    state.start(&cfg).unwrap();
    state.stop();
}

#[test]
fn sc_001_sc_008_methods_keep_the_list_in_settings_and_refuse_edits_while_running() {
    let dir = std::env::temp_dir().join(format!("radeau-sdc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let settings = SettingsState::default();
    settings.init(dir.clone());
    let state = SdClientState::default();
    let got = dispatch("sd_client_get", Value::Null, &state, &settings)
        .unwrap()
        .unwrap();
    assert_eq!(got["config"]["sdPort"], 30490);
    assert_eq!(got["status"]["running"], false);
    let config = json!({
        "localIp": "127.0.0.1",
        "subscriptions": [{"name": "radar", "serviceId": "0x1101", "eventgroupId": 1, "eventPort": free_port(Ipv4Addr::LOCALHOST)}]
    });
    let set = dispatch(
        "sd_client_set",
        json!({ "config": config }),
        &state,
        &settings,
    )
    .unwrap()
    .unwrap();
    assert_eq!(set["config"]["subscriptions"][0]["name"], "radar");
    let e = dispatch(
        "sd_client_set",
        json!({"config": {"subscriptions": [{"serviceId": 1}]}}),
        &state,
        &settings,
    )
    .unwrap()
    .unwrap_err();
    assert!(e.starts_with("invalid params"), "{e}");
    assert!(
        dispatch("sd_client_start", json!({"x": 1}), &state, &settings)
            .unwrap()
            .unwrap_err()
            .starts_with("invalid params")
    );
    assert!(dispatch("nope", Value::Null, &state, &settings).is_none());
    // Saved in settings.json and read back by the next start.
    let next = SettingsState::default();
    next.init(dir.clone());
    assert_eq!(next.get().sd_client, settings.get().sd_client);
    assert_eq!(next.get().sd_client.subscriptions[0].service_id, 0x1101);
    #[cfg(target_os = "linux")]
    {
        let mut c = settings.get().sd_client;
        c.group = "127.0.0.2".into();
        c.sd_port = free_port(Ipv4Addr::LOCALHOST);
        settings.update(|s| s.sd_client = c).unwrap();
        let started = dispatch("sd_client_start", Value::Null, &state, &settings)
            .unwrap()
            .unwrap();
        assert_eq!(started["running"], true);
        let e = dispatch(
            "sd_client_set",
            json!({ "config": config }),
            &state,
            &settings,
        )
        .unwrap()
        .unwrap_err();
        assert!(e.contains("stop the SD client"), "{e}");
        let stopped = dispatch("sd_client_stop", Value::Null, &state, &settings)
            .unwrap()
            .unwrap();
        assert_eq!(stopped["running"], false);
    }
    let _ = std::fs::remove_dir_all(dir);
}

fn temp_settings(tag: &str) -> (SettingsState, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("radeau-sdc-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let settings = SettingsState::default();
    settings.init(dir.clone());
    (settings, dir)
}

fn call(
    method: &str,
    params: Value,
    state: &SdClientState,
    settings: &SettingsState,
) -> Result<Value, String> {
    dispatch(method, params, state, settings).expect("an SD client method")
}

#[test]
fn sc_011_sc_012_sc_013_sets_are_files_and_the_default_comes_back() {
    let (settings, dir) = temp_settings("sets");
    let state = SdClientState::default();
    call(
        "sd_client_set",
        json!({"config": {"localIp": "192.168.0.100", "subscriptions": [
            {"name": "radar", "serviceId": "0x1102", "eventgroupId": 1, "eventPort": 40001},
            {"serviceId": "0x1103", "eventgroupId": 2, "eventPort": 40002, "enabled": false}
        ]}}),
        &state,
        &settings,
    )
    .unwrap();
    // SC-011: saved without the local address; a name is a file name.
    let saved = call(
        "sd_client_preset_save",
        json!({"name": "bench"}),
        &state,
        &settings,
    )
    .unwrap();
    assert_eq!(saved["subscriptions"], 2);
    let text = std::fs::read_to_string(saved["path"].as_str().unwrap()).unwrap();
    assert!(!text.contains("localIp"), "{text}");
    assert!(text.contains("\"0x1102\""), "{text}");
    let e = call(
        "sd_client_preset_save",
        json!({"name": "bench"}),
        &state,
        &settings,
    )
    .unwrap_err();
    assert!(e.contains("exists"), "{e}");
    call(
        "sd_client_preset_save",
        json!({"name": "bench", "overwrite": true}),
        &state,
        &settings,
    )
    .unwrap();
    assert!(call(
        "sd_client_preset_save",
        json!({"name": "../x"}),
        &state,
        &settings
    )
    .is_err());
    // SC-011: loading replaces the list and keeps this PC's address.
    let mut other = settings.get().sd_client;
    other.local_ip = "10.0.0.1".into();
    other.subscriptions.truncate(1);
    settings.update(|s| s.sd_client = other).unwrap();
    let got = call(
        "sd_client_preset_load",
        json!({"name": "bench"}),
        &state,
        &settings,
    )
    .unwrap();
    assert_eq!(got["config"]["localIp"], "10.0.0.1");
    assert_eq!(got["config"]["subscriptions"].as_array().unwrap().len(), 2);
    assert!(call(
        "sd_client_preset_load",
        json!({"name": "nope"}),
        &state,
        &settings
    )
    .is_err());
    // SC-012: export a set or the working list; import checks the file.
    let out = dir.join("out.json");
    let out_s = out.display().to_string();
    let x = call(
        "sd_client_preset_export",
        json!({"name": "bench", "path": out_s}),
        &state,
        &settings,
    )
    .unwrap();
    assert_eq!(x["subscriptions"], 2);
    let imported = call(
        "sd_client_preset_import",
        json!({"path": out_s, "name": "Lab 2"}),
        &state,
        &settings,
    )
    .unwrap();
    assert_eq!(imported["name"], "Lab 2");
    let bad = dir.join("bad.json");
    std::fs::write(&bad, r#"{"subscriptions":[{"serviceId":1}]}"#).unwrap();
    let e = call(
        "sd_client_preset_import",
        json!({"path": bad.display().to_string()}),
        &state,
        &settings,
    )
    .unwrap_err();
    assert!(e.contains("bad.json"), "{e}");
    let list = call("sd_client_presets", Value::Null, &state, &settings).unwrap();
    let names: Vec<_> = list["presets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].clone())
        .collect();
    assert_eq!(names, vec![json!("bench"), json!("Lab 2")]);
    // SC-013: the default must exist; at start it becomes the working list.
    assert!(call(
        "sd_client_options",
        json!({"defaultPreset": "nope"}),
        &state,
        &settings
    )
    .is_err());
    let o = call(
        "sd_client_options",
        json!({"defaultPreset": "Lab 2"}),
        &state,
        &settings,
    )
    .unwrap();
    assert_eq!(
        o,
        json!({"startWithSession": false, "defaultPreset": "Lab 2"})
    );
    settings
        .update(|s| s.sd_client.subscriptions.clear())
        .unwrap();
    let next = SettingsState::default();
    next.init(dir.clone());
    assert_eq!(presets::restore_default(&next), None);
    assert_eq!(next.get().sd_client.subscriptions.len(), 2);
    assert_eq!(next.get().sd_client.local_ip, "10.0.0.1");
    // Deleting the default clears it; a missing default is a note.
    call(
        "sd_client_preset_delete",
        json!({"name": "Lab 2"}),
        &state,
        &settings,
    )
    .unwrap();
    assert_eq!(settings.get().sd_client_options.default_preset, None);
    settings
        .update(|s| s.sd_client_options.default_preset = Some("gone".into()))
        .unwrap();
    let note = presets::restore_default(&settings).unwrap();
    assert!(note.contains("'gone'"), "{note}");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(target_os = "linux")]
#[test]
fn sc_014_a_live_session_starts_and_stops_the_client_when_asked() {
    let (settings, dir) = temp_settings("session");
    let state = SdClientState::default();
    let config = SdClientConfig {
        local_ip: "127.0.0.1".into(),
        sd_port: free_port(Ipv4Addr::LOCALHOST),
        group: "127.0.0.2".into(),
        subscriptions: vec![sub(0x1101, 1, free_port(Ipv4Addr::LOCALHOST))],
    };
    settings.update(|s| s.sd_client = config).unwrap();
    // Off: a session changes nothing.
    presets::on_capture_state(&state, &settings, Some(true));
    assert!(!state.is_running());
    call(
        "sd_client_options",
        json!({"startWithSession": true}),
        &state,
        &settings,
    )
    .unwrap();
    // A file replay is not a network to subscribe on.
    presets::on_capture_state(&state, &settings, Some(false));
    assert!(!state.is_running());
    presets::on_capture_state(&state, &settings, Some(true));
    assert!(state.is_running());
    assert!(state.status().started_by_session);
    presets::on_capture_state(&state, &settings, None);
    assert!(!state.is_running());
    // Started by hand, the client outlives the session.
    call("sd_client_start", Value::Null, &state, &settings).unwrap();
    presets::on_capture_state(&state, &settings, Some(true));
    presets::on_capture_state(&state, &settings, None);
    assert!(state.is_running());
    assert!(!state.status().started_by_session);
    call("sd_client_stop", Value::Null, &state, &settings).unwrap();
    // A list that cannot start says why.
    settings.update(|s| s.sd_client.local_ip.clear()).unwrap();
    presets::on_capture_state(&state, &settings, Some(true));
    assert!(!state.is_running());
    let note = state.status().session_note.unwrap();
    assert!(note.starts_with("Not started with the capture"), "{note}");
    let _ = std::fs::remove_dir_all(dir);
}
