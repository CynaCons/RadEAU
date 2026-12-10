//! SD-002..SD-007 on the simulator's monitor stream, the last three checked
//! against RadEAU's passive SD model (`radeau_engine::sd_state`).

use crate::{
    generate_accelerated,
    sd_lifecycle::{self, initial_wait_ms, parse_fault, Fault, BAD_EVENTGROUP, EVENTGROUP},
    Record, NODES,
};
use radeau_catalog::Catalog;
use radeau_engine::sd_state::{SdModel, SdSnapshot, ServiceState, SubscriptionState};
use radeau_proto::{
    ethernet::{self, EthernetFrame},
    ipv4::{self, Ipv4Packet},
    sd, someip,
    udp::UdpDatagram,
};
use std::collections::HashMap;

fn catalog() -> Catalog {
    radeau_catalog::from_arxml(include_str!("../../../../catalog/sensor-fusion.arxml"))
        .map(|(catalog, _)| catalog)
        .expect("checked-in extract")
}

fn records(seconds: u64, seed: u64, faults: &[&str]) -> Vec<Record> {
    let faults: Vec<Fault> = faults.iter().map(|f| parse_fault(f).unwrap()).collect();
    let mut out = Vec::new();
    generate_accelerated(seconds, seed, &catalog(), &faults, |record| {
        out.push(record);
        Ok(())
    })
    .unwrap();
    out
}

/// (source IPv4, destination IPv4, SOME/IP message) of a UDP frame.
fn udp(record: &Record) -> Option<([u8; 4], [u8; 4], &[u8])> {
    let frame = EthernetFrame::parse(&record.frame).ok()?;
    if frame.ethertype != ethernet::ETHERTYPE_IPV4 {
        return None;
    }
    let ip = Ipv4Packet::parse(frame.payload).ok()?;
    if ip.protocol != ipv4::PROTOCOL_UDP {
        return None;
    }
    Some((ip.src, ip.dst, UdpDatagram::parse(ip.payload).ok()?.payload))
}

struct SdFrame {
    ms: u64,
    src: [u8; 4],
    dst: [u8; 4],
    flags: u8,
    session: u16,
    entries: Vec<sd::SdEntry>,
}

fn sd_frame(record: &Record) -> Option<SdFrame> {
    let (src, dst, message) = udp(record)?;
    let (header, body) = someip::parse(message).ok()?;
    if header.service_id != someip::SD_SERVICE_ID {
        return None;
    }
    let message = sd::parse(body).ok()?;
    Some(SdFrame {
        ms: record.time / 1_000_000,
        src,
        dst,
        flags: message.flags,
        session: header.session_id,
        entries: message.entries,
    })
}

/// Service id of a SOME/IP notification (UDP, TP segments included).
fn event_service(record: &Record) -> Option<u16> {
    let (_, _, message) = udp(record)?;
    let (header, _) = someip::parse(message).ok()?;
    (header.service_id != someip::SD_SERVICE_ID
        && header.message_type & !0x20 == someip::MSG_NOTIFICATION)
        .then_some(header.service_id)
}

fn offers_of(records: &[Record], node: usize) -> Vec<(u64, u32)> {
    records
        .iter()
        .filter_map(sd_frame)
        .filter(|f| f.src == NODES[node].ip)
        .flat_map(|f| {
            f.entries
                .into_iter()
                .filter(|e| e.entry_type == sd::ENTRY_OFFER_SERVICE)
                .map(move |e| (f.ms, e.ttl))
        })
        .collect()
}

// SD-006 / SD-007: per node, offers at the seeded initial wait (10–100 ms),
// then 30, 60, 120 ms apart, then every second with TTL 3; Find on the
// client's own initial-wait and repetition cadence, for unseen services only.
#[test]
fn offer_and_find_cadence_follows_the_configured_phases_sd_006_sd_007() {
    let mut waits_by_seed = Vec::new();
    for seed in [7, 8] {
        let records = records(5, seed, &[]);
        let mut waits = Vec::new();
        for node in 0..NODES.len() {
            let t0 = initial_wait_ms(seed, node, 0);
            assert!((10..=100).contains(&t0), "initial wait {t0}");
            waits.push(t0);
            let expected: Vec<(u64, u32)> = [0, 30, 90, 210, 1210, 2210, 3210, 4210]
                .into_iter()
                .map(|at| (t0 + at, 3))
                .filter(|(at, _)| *at <= 5000)
                .collect();
            assert_eq!(
                offers_of(&records, node),
                expected,
                "node {node} seed {seed}"
            );
        }
        waits_by_seed.push(waits);

        // Find: at the client's initial wait and its repetitions only, each
        // listing exactly the wanted services not offered before it.
        let first_offer = |service: u16| {
            let node = NODES.iter().position(|n| n.service == service).unwrap();
            offers_of(&records, node)[0].0
        };
        for f in records.iter().filter_map(sd_frame) {
            let finds: Vec<u16> = f
                .entries
                .iter()
                .filter(|e| e.entry_type == sd::ENTRY_FIND_SERVICE)
                .map(|e| e.service_id)
                .collect();
            if finds.is_empty() {
                continue;
            }
            let client = NODES.iter().position(|n| n.ip == f.src).unwrap();
            let t0 = initial_wait_ms(seed, client, 0);
            assert!([t0, t0 + 30, t0 + 90, t0 + 210].contains(&f.ms));
            for service in finds {
                assert!(first_offer(service) >= f.ms, "found an offered service");
            }
        }
    }
    assert_ne!(
        waits_by_seed[0], waits_by_seed[1],
        "the initial wait is seeded"
    );
}

// SD-003: no event of a service before its subscriber's SubscribeAck; the
// configured bad eventgroup is Nacked.
#[test]
fn no_event_precedes_the_subscribe_ack_sd_003() {
    let records = records(10, 7, &[]);
    for node in NODES {
        let ack = records
            .iter()
            .position(|r| {
                sd_frame(r).is_some_and(|f| {
                    f.src == node.ip
                        && f.entries.iter().any(|e| {
                            e.entry_type == sd::ENTRY_SUBSCRIBE_EVENTGROUP_ACK
                                && e.service_id == node.service
                                && e.eventgroup_id() == EVENTGROUP
                                && e.ttl > 0
                        })
                })
            })
            .unwrap_or_else(|| panic!("no Ack for {:#x}", node.service));
        let subscribe = records
            .iter()
            .position(|r| {
                sd_frame(r).is_some_and(|f| {
                    f.dst == node.ip
                        && f.entries.iter().any(|e| {
                            e.entry_type == sd::ENTRY_SUBSCRIBE_EVENTGROUP
                                && e.service_id == node.service
                        })
                })
            })
            .unwrap();
        let first_event = records
            .iter()
            .position(|r| event_service(r) == Some(node.service))
            .unwrap_or_else(|| panic!("no event for {:#x}", node.service));
        assert!(subscribe < ack && ack < first_event, "{:#x}", node.service);
    }
    let nacks = records
        .iter()
        .filter_map(sd_frame)
        .filter(|f| f.src == NODES[2].ip && f.dst == NODES[4].ip)
        .flat_map(|f| f.entries)
        .filter(|e| e.is_nack() && e.eventgroup_id() == BAD_EVENTGROUP)
        .count();
    assert!(
        nacks >= 10,
        "the bad eventgroup is Nacked on every renewal ({nacks})"
    );
}

// SD-003: when the only subscriber falls silent its subscription expires
// and the events stop; a StopOffer stops them at once.
#[test]
fn events_stop_with_the_subscription_or_the_offer_sd_003() {
    let records = records(10, 7, &["pause_node:fusion@4", "stop_offer:radar@6"]);
    let last_ack_to_fusion = records
        .iter()
        .filter_map(sd_frame)
        .filter(|f| {
            f.dst == NODES[4].ip
                && f.entries
                    .iter()
                    .any(|e| e.entry_type == sd::ENTRY_SUBSCRIBE_EVENTGROUP_ACK && e.ttl > 0)
        })
        .map(|f| f.ms)
        .max()
        .unwrap();
    assert!(last_ack_to_fusion < 4000);
    let last_camera_event = records
        .iter()
        .filter(|r| event_service(r) == Some(0x1101))
        .map(|r| r.time / 1_000_000)
        .max()
        .unwrap();
    assert!(last_camera_event < last_ack_to_fusion + 3000);
    assert!(
        last_camera_event > 4000,
        "acked events still flow until the TTL"
    );
    // Fusion itself is silent from 4 s.
    assert!(
        records
            .iter()
            .filter(|r| r.time >= 4_000_000_000 && event_service(r) == Some(0x1201))
            .count()
            == 0
    );
    let stop = records
        .iter()
        .filter_map(sd_frame)
        .find(|f| {
            f.src == NODES[1].ip
                && f.entries
                    .iter()
                    .any(|e| e.entry_type == sd::ENTRY_OFFER_SERVICE && e.ttl == 0)
        })
        .expect("StopOffer");
    assert_eq!(stop.ms, 6000);
    assert!(records
        .iter()
        .all(|r| r.time <= 6_000_000_000 || event_service(r) != Some(0x1102)));
}

/// Feeds the stream into RadEAU's passive model, advancing on every frame.
fn observe(model: &mut SdModel, records: &[Record], from_ms: u64) {
    for (idx, record) in records.iter().enumerate() {
        if record.time < from_ms * 1_000_000 {
            continue;
        }
        let t_s = record.time as f64 / 1e9;
        model.advance(t_s);
        if let Some((src, dst, message)) = udp(record) {
            model.observe_message(
                t_s,
                idx as u64,
                u32::from_be_bytes(src),
                u32::from_be_bytes(dst),
                message,
            );
        }
    }
}

fn snapshot(model: &SdModel, now_s: f64) -> SdSnapshot {
    model.snapshot(now_s, None, &HashMap::new())
}

fn down_at(snapshot: &SdSnapshot, service: u16) -> Option<(f64, String)> {
    snapshot
        .transitions
        .iter()
        .find(|t| t.service == service && t.eventgroup.is_none() && t.to == "down")
        .map(|t| (t.t_s, t.reason.clone()))
}

// SD-002: a killed node's service is down in RadEAU within TTL + one cycle;
// a stop-offered one at its StopOffer; the others stay up.
#[test]
fn killed_or_stop_offered_node_is_down_within_ttl_plus_one_cycle_sd_002() {
    let records = records(12, 7, &["pause_node:camera@5", "stop_offer:radar@6"]);
    let mut model = SdModel::default();
    observe(&mut model, &records, 0);
    let snap = snapshot(&model, 12.0);
    let (camera_down, reason) = down_at(&snap, 0x1101).expect("camera goes down");
    assert_eq!(reason, "TTL expired");
    let ttl_plus_cycle =
        f64::from(sd_lifecycle::OFFER_TTL_S) + sd_lifecycle::CYCLIC_OFFER_MS as f64 / 1000.0;
    assert!(
        camera_down > 5.0 && camera_down - 5.0 <= ttl_plus_cycle,
        "{camera_down}"
    );
    assert_eq!(down_at(&snap, 0x1102), Some((6.0, "StopOffer".to_string())));
    for row in &snap.services {
        let expected = if matches!(row.service, 0x1101 | 0x1102) {
            ServiceState::Down
        } else {
            ServiceState::Up
        };
        assert_eq!(row.state, expected, "{:#x}", row.service);
    }
    for row in snap.subscriptions.iter().filter(|r| r.service == 0x1101) {
        assert_eq!(
            row.state,
            SubscriptionState::Expired,
            "no stale subscription"
        );
    }
    // Also live: the model alone (no frames after 6 s) counts the camera down.
    let mut until_six = SdModel::default();
    observe(
        &mut until_six,
        &records[..records.partition_point(|r| r.time <= 6_000_000_000)],
        0,
    );
    let later = snapshot(&until_six, 9.5);
    assert_eq!(
        later
            .services
            .iter()
            .find(|r| r.service == 0x1101)
            .unwrap()
            .state,
        ServiceState::Down
    );
}

// SD-004: a rebooted node (session 1, reboot flag) is detected; its offers
// and subscriptions are discarded and relearnt, none left stale.
#[test]
fn reboot_is_detected_and_state_relearnt_sd_004() {
    let records = records(12, 7, &["reboot_node:lidar@6"]);
    let first_after = records
        .iter()
        .filter_map(sd_frame)
        .find(|f| f.src == NODES[2].ip && f.ms >= 6000)
        .unwrap();
    assert_eq!(first_after.session, 1);
    assert_eq!(first_after.flags & sd::FLAG_REBOOT, sd::FLAG_REBOOT);
    assert_eq!(first_after.ms, 6000 + initial_wait_ms(7, 2, 1));

    let mut model = SdModel::default();
    observe(&mut model, &records, 0);
    let snap = snapshot(&model, 12.0);
    assert_eq!(snap.reboots, 1);
    assert!(snap
        .transitions
        .iter()
        .any(|t| t.service == 0x1103 && t.to == "discarded" && t.reason == "reboot"));
    let lidar = snap.services.iter().find(|r| r.service == 0x1103).unwrap();
    assert_eq!(lidar.state, ServiceState::Up);
    assert!(lidar.since_s >= 6.0, "relearnt after the reboot");
    let mut lidar_subs: Vec<_> = snap
        .subscriptions
        .iter()
        .filter(|r| r.service == 0x1103)
        .map(|r| (r.eventgroup, r.state, r.since_s >= 6.0))
        .collect();
    lidar_subs.sort_by_key(|s| s.0);
    assert_eq!(
        lidar_subs,
        [
            (EVENTGROUP, SubscriptionState::Acked, true),
            (BAD_EVENTGROUP, SubscriptionState::Nacked, true)
        ]
    );
}

// SD-005: RadEAU attached 4 s after the scenario start converges, within
// one TTL, to the same states as when attached from the start.
#[test]
fn late_attach_converges_to_the_same_state_sd_005() {
    let records = records(10, 7, &["stop_offer:radar@2"]);
    let states = |from_ms: u64| {
        let mut model = SdModel::default();
        observe(&mut model, &records, from_ms);
        let s = snapshot(&model, 10.0);
        (
            s.services
                .iter()
                .filter(|r| r.state == ServiceState::Up)
                .map(|r| (r.service, r.server.clone()))
                .collect::<Vec<_>>(),
            s.subscriptions
                .iter()
                .filter(|r| r.state != SubscriptionState::Expired)
                .map(|r| (r.service, r.eventgroup, r.client.clone(), r.state))
                .collect::<Vec<_>>(),
        )
    };
    let early = states(0);
    assert_eq!(early.0.len(), 4, "radar stopped, four services up");
    assert_eq!(early.1.len(), 5, "four acked, one nacked");
    assert_eq!(states(4000), early);
}
