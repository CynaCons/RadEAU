#![allow(clippy::needless_range_loop)] // node indices address NODES, NAMES and the clock model at once
//! PT-002, PT-003, PT-006 on the simulator's gPTP domain and monitor stream,
//! and NV-003 against RadEAU's passive gPTP model (`radeau_engine::ptp_state`).
//! Seeded and accelerated: simulated seconds, no wall clock.

use crate::{
    generate_accelerated,
    gptp_clock::{GptpDomain, CLOCK_STEP_NS, GM, SENSOR_JITTER_NS, SENSOR_LATENCY_NS, STAMP_LEN},
    node_mac,
    sd_lifecycle::{parse_fault, Fault},
    standard_traffic::SWITCH_MAC,
    Record, NODES,
};
use radeau_catalog::Catalog;
use radeau_engine::ptp_state::{PtpClockRow, PtpModel, PtpSnapshot};
use radeau_proto::{
    ethernet::{self, EthernetFrame},
    gptp::{self, PortIdentity, PtpBody, PtpMessage},
    ipv4::{self, Ipv4Packet},
    someip,
    udp::UdpDatagram,
};

const NAMES: [&str; 5] = ["camera", "radar", "lidar", "dynamics", "fusion"];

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

/// (source MAC, message) of a gPTP frame.
fn ptp_of(record: &Record) -> Option<([u8; 6], PtpMessage)> {
    let frame = EthernetFrame::parse(&record.frame).ok()?;
    (frame.ethertype == gptp::ETHERTYPE_GPTP)
        .then(|| (frame.src, gptp::parse_message(frame.payload).unwrap()))
}

fn mac_u64(mac: [u8; 6]) -> u64 {
    mac.into_iter().fold(0, |v, b| (v << 8) | u64::from(b))
}

/// RadEAU's passive model fed the stream; snapshot taken at `until_s`.
fn passive(records: &[Record], until_s: f64) -> PtpSnapshot {
    let mut model = PtpModel::default();
    for record in records {
        let t_s = record.time as f64 / 1e9;
        if t_s > until_s {
            break;
        }
        let Ok(frame) = EthernetFrame::parse(&record.frame) else {
            continue;
        };
        if frame.ethertype == gptp::ETHERTYPE_GPTP {
            model.observe_message(
                t_s,
                i128::from(record.time),
                mac_u64(frame.src),
                frame.payload,
            );
        }
    }
    let names = |mac: u64| {
        (0..NODES.len())
            .find(|&i| mac_u64(node_mac(NODES[i])) == mac)
            .map(|i| NAMES[i].to_string())
            .or_else(|| (mac == mac_u64(SWITCH_MAC)).then(|| "RadEAU-Switch".to_string()))
    };
    model.snapshot(until_s, names)
}

fn clock(snapshot: &PtpSnapshot, node: usize) -> &PtpClockRow {
    snapshot
        .clocks
        .iter()
        .find(|c| c.name.as_deref() == Some(NAMES[node]))
        .unwrap_or_else(|| panic!("clock of {}", NAMES[node]))
}

/// Runs a bare domain for `seconds`, returning its frames.
fn run_domain(
    domain: &mut GptpDomain,
    seconds: u64,
    mut each_ms: impl FnMut(&GptpDomain, u64),
) -> Vec<Record> {
    let mut out = Vec::new();
    for ms in 0..=seconds * 1000 {
        domain.tick(ms);
        for timed in domain.due(ms * 1_000_000 + 999_999) {
            out.push(Record {
                time: timed.time,
                port: timed.port,
                frame: timed.frame,
            });
        }
        each_ms(domain, ms);
    }
    out
}

// PT-002: 500 µs initial offset with 50 ppm drift (both signs) converges
// below 5 µs within 30 simulated seconds and stays there; seen both in the
// clock model (truth) and by RadEAU on the wire.
#[test]
fn offset_500us_with_50ppm_drift_converges_below_5us_within_30s_pt_002() {
    for seed in [1, 7, 42] {
        let mut domain = GptpDomain::new(seed, &[]);
        let initial = [
            (500_000.0, 50.0),
            (-500_000.0, -50.0),
            (500_000.0, -50.0),
            (-500_000.0, 50.0),
        ];
        for (node, (offset, drift)) in initial.into_iter().enumerate() {
            domain.set_clock(node, offset, drift);
        }
        let mut last_outside = [0u64; 4];
        let records = run_domain(&mut domain, 40, |domain, ms| {
            for (node, last) in last_outside.iter_mut().enumerate() {
                if domain.offset_ns(node, ms * 1_000_000).abs() >= 5_000.0 {
                    *last = ms;
                }
            }
        });
        for (node, last) in last_outside.iter().enumerate() {
            assert!(
                *last < 30_000,
                "seed {seed} {}: last outside ±5 µs at {last} ms",
                NAMES[node]
            );
            assert!(*last > 1_000, "it starts far out ({last} ms)");
        }
        // RadEAU's offset from the Pdelay exchanges agrees: far out first,
        // inside 5 µs from 30 s on.
        let snapshot = passive(&records, 40.5);
        for node in 0..4 {
            let series = &clock(&snapshot, node).series;
            let worst = series.offset_ns.iter().fold(0.0f64, |m, o| m.max(o.abs()));
            assert!(worst > 50_000.0, "{} starts far out: {worst}", NAMES[node]);
            for (t, offset) in series.t_s.iter().zip(&series.offset_ns) {
                if *t >= 30.0 {
                    assert!(
                        offset.abs() < 5_000.0,
                        "seed {seed} {} at {t}: {offset}",
                        NAMES[node]
                    );
                }
            }
            assert_eq!(clock(&snapshot, node).state, "synced");
        }
    }
}

// PT-002: every seeded default scenario converges within 30 s too.
#[test]
fn seeded_default_clocks_converge_within_30s_pt_002() {
    for seed in 1..=20 {
        let mut domain = GptpDomain::new(seed, &[]);
        let mut last_outside = 0;
        run_domain(&mut domain, 32, |domain, ms| {
            if (0..4).any(|node| domain.offset_ns(node, ms * 1_000_000).abs() >= 5_000.0) {
                last_outside = ms;
            }
        });
        assert!(last_outside < 30_000, "seed {seed}: {last_outside} ms");
    }
}

// PT-005 / PT-006: Sync/Follow_Up every 125 ms, Pdelay in both directions
// on every link once a second, Announce once a second, and the field
// contents of the checked-in vectors.
#[test]
fn pdelay_and_announce_cadence_and_fields_match_the_vectors_pt_006() {
    let records = records(3, 7, &[]);
    let gm = PortIdentity::from_mac(node_mac(NODES[GM]), 1);
    let mut kinds: Vec<(u64, u16, u8, [u8; 6])> = Vec::new();
    for record in &records {
        if let Some((src, msg)) = ptp_of(record) {
            kinds.push((record.time, record.port, msg.body.msg_type(), src));
            assert_eq!(msg.domain, 0);
        }
    }
    let at = |kind: u8| -> Vec<u64> { kinds.iter().filter(|k| k.2 == kind).map(|k| k.0).collect() };
    assert_eq!(
        at(gptp::MSG_SYNC),
        (0..=24).map(|n| n * 125_000_000).collect::<Vec<_>>()
    );
    assert_eq!(
        at(gptp::MSG_ANNOUNCE),
        vec![900_000_000, 1_900_000_000, 2_900_000_000]
    );
    // Per link: the switch port asks at 300 + 20·i ms, the node at 600 + 20·i ms.
    for (i, node) in NODES.iter().enumerate() {
        let reqs: Vec<(u64, [u8; 6])> = kinds
            .iter()
            .filter(|k| k.2 == gptp::MSG_PDELAY_REQ && k.1 == node.port)
            .map(|k| (k.0, k.3))
            .collect();
        let mut expected = Vec::new();
        for s in 0..3u64 {
            expected.push((
                s * 1_000_000_000 + (300 + 20 * i as u64) * 1_000_000,
                SWITCH_MAC,
            ));
            expected.push((
                s * 1_000_000_000 + (600 + 20 * i as u64) * 1_000_000,
                node_mac(*node),
            ));
        }
        assert_eq!(reqs, expected, "{}", NAMES[i]);
        for kind in [gptp::MSG_PDELAY_RESP, gptp::MSG_PDELAY_RESP_FOLLOW_UP] {
            assert_eq!(
                kinds
                    .iter()
                    .filter(|k| k.2 == kind && k.1 == node.port)
                    .count(),
                6
            );
        }
    }

    // Field contents.
    let mut saw = [false; 4];
    for record in &records {
        let Some((src, msg)) = ptp_of(record) else {
            continue;
        };
        match msg.body {
            PtpBody::Announce(a) => {
                assert_eq!(src, node_mac(NODES[GM]));
                assert_eq!(msg.source, gm);
                assert_eq!(a.grandmaster_identity, gm.clock_identity);
                assert_eq!((a.priority1, a.clock_class, a.priority2), (246, 248, 248));
                assert_eq!(
                    (a.steps_removed, a.time_source, a.current_utc_offset),
                    (0, 0xA0, 37)
                );
                assert_eq!(msg.log_message_interval, 0);
                saw[0] = true;
            }
            PtpBody::FollowUp { .. } => {
                assert_eq!(msg.source, gm);
                assert_eq!(msg.log_message_interval, -3);
                // Upstream link delay + residence time (the Sync at 0 has
                // nothing before it to carry).
                if msg.sequence_id > 1 {
                    assert!(
                        (2_300..=8_900).contains(&msg.correction_ns),
                        "{}",
                        msg.correction_ns
                    );
                }
                saw[1] = true;
            }
            PtpBody::PdelayResp { requesting, .. } => {
                assert_eq!(msg.log_message_interval, 0x7f);
                assert_ne!(requesting, msg.source);
                // The responder's ingress PHY latency.
                assert!(
                    (80..=300).contains(&msg.correction_ns),
                    "{}",
                    msg.correction_ns
                );
                saw[2] = true;
            }
            PtpBody::PdelayRespFollowUp { .. } => {
                assert!((80..=300).contains(&msg.correction_ns));
                saw[3] = true;
            }
            _ => {}
        }
    }
    assert_eq!(saw, [true; 4]);

    // Checked-in vectors: the first Announce and the camera port's first
    // switch-side Pdelay_Req, byte for byte (Ethernet header included).
    let frame_at = |time: u64, kind: u8| {
        records
            .iter()
            .find(|r| r.time == time && ptp_of(r).is_some_and(|(_, m)| m.body.msg_type() == kind))
            .unwrap()
            .frame
            .clone()
    };
    let announce: [u8; 78] = [
        0x01, 0x80, 0xC2, 0x00, 0x00, 0x0E, 0x02, 0x52, 0x41, 0x44, 0x00, 0x05, 0x88,
        0xF7, // Ethernet
        0x1B, 0x02, 0x00, 0x40, 0x00, 0x00, 0x00,
        0x08, // Announce, v2, 64 bytes, ptpTimescale
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // correction, reserved
        0x02, 0x52, 0x41, 0xFF, 0xFE, 0x44, 0x00, 0x05, 0x00, 0x01, // source port
        0x00, 0x01, 0x05, 0x00, // sequence 1, control 5, log interval 0
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // originTimestamp
        0x00, 0x25, 0x00, 0xF6, 0xF8, 0xFE, 0x41, 0x00,
        0xF8, // UTC 37, prio1, class, accuracy, variance, prio2
        0x02, 0x52, 0x41, 0xFF, 0xFE, 0x44, 0x00, 0x05, // grandmaster identity
        0x00, 0x00, 0xA0, // steps removed, time source
    ];
    assert_eq!(frame_at(900_000_000, gptp::MSG_ANNOUNCE), announce);
    let req: [u8; 68] = [
        0x01, 0x80, 0xC2, 0x00, 0x00, 0x0E, 0x02, 0x52, 0x41, 0x44, 0xFF, 0x01, 0x88, 0xF7, 0x12,
        0x02, 0x00, 0x36, 0x00, 0x00, 0x00, 0x00, // Pdelay_Req, 54 bytes
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x02, 0x52, 0x41, 0xFF, 0xFE, 0x44, 0xFF, 0x01, 0x00,
        0x01, // switch port 1
        0x00, 0x01, 0x05, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    assert_eq!(frame_at(300_000_000, gptp::MSG_PDELAY_REQ), req);
}

// PT-006: correction fields consumed. Sync: preciseOrigin + correction is
// the forwarded Sync's switch time. Pdelay: the node's own delay estimate
// and RadEAU's agree with the true link delay to the noise, which they would
// miss by (ingress + egress) / 2 ≥ 80 ns without the corrections.
#[test]
fn correction_fields_are_consumed_pt_006() {
    let records = records(6, 11, &[]);
    let mut sync_time = std::collections::HashMap::new();
    for record in &records {
        let Some((_, msg)) = ptp_of(record) else {
            continue;
        };
        match msg.body {
            PtpBody::Sync { .. } => {
                sync_time.insert(msg.sequence_id, record.time);
            }
            PtpBody::FollowUp {
                precise_origin_ns, ..
            } => {
                assert_eq!(
                    precise_origin_ns + msg.correction_ns as u128,
                    u128::from(sync_time[&msg.sequence_id])
                );
            }
            _ => {}
        }
    }
    let mut domain = GptpDomain::new(11, &[]);
    run_domain(&mut domain, 6, |_, _| {});
    let snapshot = passive(&records, 6.5);
    for node in 0..NODES.len() {
        let truth = domain.link_delay_ns(node) as f64;
        if node != GM {
            let own = domain.clock(node).path_delay_ns.unwrap();
            assert!(
                (own - truth).abs() < 20.0,
                "{} own {own} vs {truth}",
                NAMES[node]
            );
        }
        let seen = clock(&snapshot, node).path_delay_ns.unwrap();
        assert!(
            (seen - truth).abs() < 20.0,
            "{} seen {seen} vs {truth}",
            NAMES[node]
        );
    }
}

/// (node, record time, stamp) of every stamped sensor event.
fn stamps(records: &[Record]) -> Vec<(usize, u64, u64)> {
    records
        .iter()
        .filter_map(|record| {
            let frame = EthernetFrame::parse(&record.frame).ok()?;
            if frame.ethertype != ethernet::ETHERTYPE_IPV4 {
                return None;
            }
            let ip = Ipv4Packet::parse(frame.payload).ok()?;
            if ip.protocol != ipv4::PROTOCOL_UDP {
                return None;
            }
            let (header, payload) =
                someip::parse(UdpDatagram::parse(ip.payload).ok()?.payload).ok()?;
            let node = NODES.iter().position(|n| n.ip == ip.src)?;
            (header.method_id == 0x8001
                && header.service_id == NODES[node].service
                && payload.len() == NODES[node].size)
                .then(|| {
                    let stamp = u64::from_be_bytes(
                        payload[payload.len() - STAMP_LEN..].try_into().unwrap(),
                    );
                    (node, record.time, stamp)
                })
        })
        .collect()
}

// PT-003: sensor payloads carry the sample time in the node's PTP-corrected
// clock. After convergence the stamp-derived input latency (switch time −
// stamp) stays within the configured latency ± jitter (+ the 5 µs
// convergence bound); before it, it is off by the clock's offset.
#[test]
fn payload_stamp_latency_is_stable_after_convergence_pt_003() {
    let catalog = catalog();
    for node in NODES {
        let event = catalog.event(node.service, 0x8001).unwrap();
        let end = event
            .signals
            .iter()
            .map(|s| s.byte_offset + s.byte_len)
            .max()
            .unwrap();
        assert!(
            end <= node.size - STAMP_LEN,
            "stamp would overwrite a signal"
        );
    }
    let records = records(40, 7, &[]);
    let stamps = stamps(&records);
    for node in 0..NODES.len() {
        let mine: Vec<(u64, u64)> = stamps
            .iter()
            .filter(|s| s.0 == node)
            .map(|s| (s.1, s.2))
            .collect();
        assert!(mine.len() > 300, "{} events", NAMES[node]);
        let deviation = |(time, stamp): (u64, u64)| {
            (time as f64 - stamp as f64) - SENSOR_LATENCY_NS[node] as f64
        };
        let bound = SENSOR_JITTER_NS as f64 + 5_000.0;
        let settled: Vec<f64> = mine
            .iter()
            .filter(|s| s.0 >= 30_000_000_000)
            .map(|&s| deviation(s))
            .collect();
        assert!(!settled.is_empty());
        for d in &settled {
            assert!(d.abs() <= bound, "{} latency off by {d} ns", NAMES[node]);
        }
        let early = deviation(mine[0]).abs();
        if node == GM {
            assert!(early <= SENSOR_JITTER_NS as f64);
        } else {
            assert!(
                early > 50_000.0,
                "{} starts off by its offset: {early}",
                NAMES[node]
            );
        }
    }
}

// NV-003: a `clock_step` fault is an offset step on RadEAU's PTP page
// followed by reconvergence; the sync tree hangs every clock off the bridge
// that measured it, under the grandmaster.
#[test]
fn clock_step_is_an_offset_step_then_reconvergence_nv_003() {
    assert!(
        parse_fault("clock_step:fusion@3").is_err(),
        "the grandmaster does not step"
    );
    // Just before the lidar port's Pdelay at 32.34 s, so the first
    // measurement sees the whole step.
    let records = records(65, 7, &["clock_step:lidar@32.3"]);
    let before = passive(&records, 32.2);
    assert_eq!(clock(&before, 2).state, "synced");
    let step = passive(&records, 33.0);
    let lidar = clock(&step, 2);
    assert_eq!(lidar.state, "converging");
    let jump = lidar.offset_ns.unwrap();
    assert!(
        (jump - CLOCK_STEP_NS).abs() < 50_000.0,
        "step seen as {jump}"
    );
    // The other clocks are untouched.
    assert_eq!(clock(&step, 0).state, "synced");

    let after = passive(&records, 65.5);
    let lidar = clock(&after, 2);
    assert_eq!(lidar.state, "synced");
    let series = &lidar.series;
    let first_after = series.t_s.iter().position(|t| *t > 32.3).unwrap();
    assert!(series.offset_ns[first_after] > 400_000.0);
    let back = series
        .t_s
        .iter()
        .zip(&series.offset_ns)
        .skip(first_after)
        .find(|(_, o)| o.abs() < 5_000.0)
        .map(|(t, _)| *t)
        .unwrap();
    assert!(back - 32.3 < 30.0, "reconverged at {back}");
    // The rate swings while the servo pulls the step back in.
    let max_rate = series.rate_ppm[first_after..]
        .iter()
        .flatten()
        .fold(0.0f64, |m, r| m.max(r.abs()));
    assert!(max_rate > 1.0, "rate swing {max_rate} ppm");

    // Sync tree: fusion is the grandmaster, the switch the bridge, every
    // end station measured by its own switch port.
    let gm = after.grandmaster.as_ref().unwrap();
    assert_eq!(gm.name.as_deref(), Some("fusion"));
    assert!((gm.sync_interval_ms.unwrap() - 125.0).abs() < 0.01);
    assert_eq!(gm.priority1, Some(246));
    assert_eq!(clock(&after, GM).role, "grandmaster");
    let switch = after.clocks.iter().find(|c| c.role == "bridge").unwrap();
    assert_eq!(switch.name.as_deref(), Some("RadEAU-Switch"));
    assert_eq!(switch.ports, vec![1, 2, 3, 4, 5]);
    for (i, node) in NODES.iter().enumerate() {
        let up = clock(&after, i).upstream.as_ref().unwrap();
        assert_eq!(
            (up.identity.as_str(), up.port),
            (switch.identity.as_str(), node.port)
        );
    }
}

// NV-003: a paused node falls silent on the PTP page.
#[test]
fn paused_node_goes_silent_nv_003() {
    let records = records(36, 7, &["pause_node:radar@31"]);
    let snapshot = passive(&records, 36.5);
    assert_eq!(clock(&snapshot, 1).state, "silent");
    assert_eq!(clock(&snapshot, 0).state, "synced");
}
