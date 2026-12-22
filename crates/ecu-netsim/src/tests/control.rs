//! NS-005: every fault verb of the control channel, observed on the monitor
//! stream; the channel itself over TCP; its bind discipline. NS-006: the
//! scenario file, its checked-in default and its field-level errors.
//!
//! The per-verb tests build each fault from a control-channel call
//! (`control::parse_call`, the same parser the TCP channel uses) and land it
//! at a chosen millisecond of a seeded accelerated run, so the effect is
//! exact and repeatable; `control_channel_drives_the_live_simulator_ns_005`
//! sends verbs over TCP to the wall-clock simulator.

use crate::{
    control::{self, Call, ControlConfig},
    gptp_clock::{SENSOR_JITTER_NS, SENSOR_LATENCY_NS, STAMP_LEN},
    monitor::Record,
    scenario::{Scenario, DEFAULT_YAML},
    sd_lifecycle::{Fault, FaultKind},
    sim::{generate, run},
    topology::NODES,
};
use radeau_catalog::Catalog;
use radeau_proto::{
    ethernet::{self, EthernetFrame},
    ipv4::{self, Ipv4Packet},
    sd, someip,
    udp::UdpDatagram,
};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{IpAddr, Ipv4Addr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

const CAMERA: usize = 0;
const RADAR: usize = 1;
const DYNAMICS: usize = 3;

fn catalog() -> Catalog {
    radeau_catalog::from_arxml(include_str!("../../../../catalog/sensor-fusion.arxml"))
        .map(|(catalog, _)| catalog)
        .expect("checked-in extract")
}

/// A fault exactly as the control channel parses `method` + `params`,
/// landed at `at_s`.
fn verb(method: &str, params: Value, at_s: f64) -> Fault {
    match control::parse_call(method, Some(&params)) {
        Ok(Call::Fault { kind, node }) => Fault {
            kind,
            node,
            at_ms: (at_s * 1000.0).round() as u64,
        },
        other => panic!("{method}: {other:?}"),
    }
}

fn stream(seconds: u64, scenario: &Scenario) -> Vec<Record> {
    let mut out = Vec::new();
    generate(seconds, scenario, &catalog(), |record| {
        out.push(record);
        Ok(())
    })
    .unwrap();
    out
}

fn records(seconds: u64, faults: Vec<Fault>) -> Vec<Record> {
    stream(seconds, &Scenario::with(7, faults))
}

/// (source IPv4, SOME/IP header, SOME/IP payload) of a UDP SOME/IP frame.
fn someip_of(record: &Record) -> Option<([u8; 4], someip::SomeIpHeader, Vec<u8>)> {
    let frame = EthernetFrame::parse(&record.frame).ok()?;
    if frame.ethertype != ethernet::ETHERTYPE_IPV4 {
        return None;
    }
    let ip = Ipv4Packet::parse(frame.payload).ok()?;
    if ip.protocol != ipv4::PROTOCOL_UDP {
        return None;
    }
    let (header, payload) = someip::parse(UdpDatagram::parse(ip.payload).ok()?.payload).ok()?;
    Some((ip.src, header, payload.to_vec()))
}

/// (switch time ns, session, payload) of node `node`'s 0x8001 events.
fn events(records: &[Record], node: usize) -> Vec<(u64, u16, Vec<u8>)> {
    records
        .iter()
        .filter_map(|r| {
            let (src, header, payload) = someip_of(r)?;
            (src == NODES[node].ip
                && header.service_id == NODES[node].service
                && header.method_id == 0x8001
                && header.message_type == someip::MSG_NOTIFICATION)
                .then_some((r.time, header.session_id, payload))
        })
        .collect()
}

/// (ms, flags, session, entries) of SD messages sent by node `node`.
fn sd_of(records: &[Record], node: usize) -> Vec<(u64, u8, u16, Vec<sd::SdEntry>)> {
    records
        .iter()
        .filter_map(|r| {
            let (src, header, payload) = someip_of(r)?;
            if src != NODES[node].ip || header.service_id != someip::SD_SERVICE_ID {
                return None;
            }
            let message = sd::parse(&payload).ok()?;
            Some((
                r.time / 1_000_000,
                message.flags,
                header.session_id,
                message.entries,
            ))
        })
        .collect()
}

/// (ms, TTL) of node `node`'s OfferService entries.
fn offers(records: &[Record], node: usize) -> Vec<(u64, u32)> {
    sd_of(records, node)
        .into_iter()
        .flat_map(|(ms, _, _, entries)| {
            entries
                .into_iter()
                .filter(|e| e.entry_type == sd::ENTRY_OFFER_SERVICE)
                .map(move |e| (ms, e.ttl))
        })
        .collect()
}

fn in_window(time: u64, from_s: f64, to_s: f64) -> bool {
    let t = time as f64 / 1e9;
    t >= from_s && t < to_s
}

fn frames_on_port(records: &[Record], port: u16, from_s: f64, to_s: f64) -> usize {
    records
        .iter()
        .filter(|r| r.port == port && in_window(r.time, from_s, to_s))
        .count()
}

/// Stamp-derived input latency minus the configured latency, ns, per event:
/// switch time − payload stamp = latency − clock offset (PT-003).
fn latency_deviation(records: &[Record], node: usize) -> Vec<(f64, f64)> {
    events(records, node)
        .into_iter()
        .filter(|(_, _, payload)| payload.len() == NODES[node].size)
        .map(|(time, _, payload)| {
            let stamp =
                u64::from_be_bytes(payload[payload.len() - STAMP_LEN..].try_into().unwrap());
            (
                time as f64 / 1e9,
                time as f64 - stamp as f64 - SENSOR_LATENCY_NS[node] as f64,
            )
        })
        .collect()
}

// NS-005 stop_offer: a StopOffer (TTL 0) at the call's millisecond, then no
// offer and no event of the service.
#[test]
fn stop_offer_verb_ns_005() {
    let records = records(
        10,
        vec![verb("stop_offer", json!({"service": "0x1102"}), 6.0)],
    );
    let offers = offers(&records, RADAR);
    assert!(offers.contains(&(6000, 0)), "{offers:?}");
    assert!(offers.iter().all(|(ms, ttl)| *ms < 6000 || *ttl == 0));
    let events = events(&records, RADAR);
    assert!(events.iter().any(|e| in_window(e.0, 5.0, 6.0)));
    assert!(
        events.iter().all(|e| e.0 < 6_000_000_000),
        "events after the StopOffer"
    );
}

// NS-005 resume_offer: offers again (TTL 3) after a fresh initial wait, the
// subscriber subscribes and events flow again.
#[test]
fn resume_offer_verb_ns_005() {
    let records = records(
        12,
        vec![
            verb("stop_offer", json!({"service": "RadarTargets"}), 6.0),
            verb("resume_offer", json!({"service": 4354}), 9.0),
        ],
    );
    let offers = offers(&records, RADAR);
    let again: Vec<u64> = offers
        .iter()
        .filter(|(ms, ttl)| *ms >= 9000 && *ttl == 3)
        .map(|(ms, _)| *ms)
        .collect();
    let first = again[0];
    assert!((9010..=9100).contains(&first), "first offer at {first}");
    // The repetition phase again: 30, 60, 120 ms apart.
    assert_eq!(&again[1..4], &[first + 30, first + 90, first + 210]);
    let events = events(&records, RADAR);
    assert!(!events.iter().any(|e| in_window(e.0, 6.0, 9.0)));
    let back = events.iter().find(|e| e.0 >= 9_000_000_000).unwrap().0 / 1_000_000;
    assert!(back > first && back <= first + 60, "events back at {back}");
}

// NS-005 drop_events: exactly the next `count` events of the service are
// missing; their session ids leave the gap.
#[test]
fn drop_events_verb_ns_005() {
    let clean = events(&records(14, vec![]), CAMERA);
    let faulty = events(
        &records(
            14,
            vec![verb(
                "drop_events",
                json!({"service": "camera", "count": 5}),
                10.0,
            )],
        ),
        CAMERA,
    );
    assert_eq!(faulty.len(), clean.len() - 5);
    let missing: Vec<u64> = clean
        .iter()
        .filter(|c| !faulty.iter().any(|f| f.1 == c.1))
        .map(|c| c.0 / 1_000_000)
        .collect();
    let expected: Vec<u64> = clean
        .iter()
        .filter(|c| c.0 >= 10_000_000_000)
        .take(5)
        .map(|c| c.0 / 1_000_000)
        .collect();
    assert_eq!(missing, expected);
}

// NS-005 delay_events: for the duration every event of the service arrives
// `ms` late with its payload stamp unchanged (the input latency grows by
// `ms`); before and after, the stream is the clean one.
#[test]
fn delay_events_verb_ns_005() {
    let clean = events(&records(14, vec![]), CAMERA);
    let late = records(
        14,
        vec![verb(
            "delay_events",
            json!({"service": "CameraObjects", "ms": 20, "duration_ms": 2000}),
            10.0,
        )],
    );
    let faulty = events(&late, CAMERA);
    assert_eq!(faulty.len(), clean.len());
    let mut delayed = 0;
    for (c, f) in clean.iter().zip(&faulty) {
        assert_eq!(c.1, f.1, "same sessions in the same order");
        assert_eq!(c.2, f.2, "same payload");
        if in_window(c.0, 10.0, 12.0) {
            assert_eq!(f.0, c.0 + 20_000_000);
            delayed += 1;
        } else {
            assert_eq!(f.0, c.0);
        }
    }
    assert!(delayed > 50, "{delayed} delayed");
    // The monitor stream stays in time order.
    assert!(late.windows(2).all(|w| w[0].time <= w[1].time));
}

/// (seconds, value) of signal `name` in node `node`'s 0x8001 events.
fn signal(records: &[Record], node: usize, name: &str) -> Vec<(f64, f64)> {
    let catalog = catalog();
    let event = catalog.event(NODES[node].service, 0x8001).unwrap();
    let signal = event.signals.iter().find(|s| s.name == name).unwrap();
    events(records, node)
        .iter()
        .map(|(time, _, payload)| {
            let value = radeau_catalog::decode_scaled(signal, payload).unwrap();
            (*time as f64 / 1e9, value)
        })
        .collect()
}

fn fused(records: &[Record], name: &str) -> Vec<(f64, f64)> {
    signal(records, 4, name)
}

fn at(series: &[(f64, f64)], t: f64) -> f64 {
    series.iter().rev().find(|(s, _)| *s <= t).unwrap().1
}

// NS-008: with every sensor delivering, the lead is the radar's nearest
// object measured from the rear axle.
#[test]
fn fused_lead_follows_the_radar_ns_008() {
    let clean = records(10, vec![]);
    let radar = signal(&clean, RADAR, "NearestRange");
    for (t, range) in fused(&clean, "LeadRange").iter().filter(|(t, _)| *t > 1.0) {
        let expected = at(&radar, *t) + crate::fusion::RADAR_TO_REAR_AXLE_M;
        assert!((range - expected).abs() < 0.02, "{t}: {range}, {expected}");
    }
    assert!(fused(&clean, "QualityMean").iter().all(|(_, q)| *q >= 59.0));
}

// NS-008: any fault that keeps the radar's events from the fusion ECU loses
// the lead after the coast, and the radar's return brings it back. One lost
// event is ridden out; the camera's fault leaves the lead alone.
#[test]
fn sensor_faults_reach_the_fused_signals_ns_008() {
    let clean = records(14, vec![]);
    let ways = [
        vec![
            verb("stop_offer", json!({"service": "radar"}), 5.0),
            verb("resume_offer", json!({"service": "radar"}), 7.0),
        ],
        vec![
            verb("pause_node", json!({"node": "radar"}), 5.0),
            verb("resume_node", json!({"node": "radar"}), 7.0),
        ],
        vec![verb("link_flap", json!({"port": "radar", "ms": 2000}), 5.0)],
        vec![verb(
            "drop_events",
            json!({"service": "radar", "count": 40}),
            5.0,
        )],
    ];
    for faults in ways {
        let name = faults[0].kind.verb();
        let faulty = records(14, faults);
        let range = fused(&faulty, "LeadRange");
        assert!(at(&range, 5.3) > 0.0, "{name}: coasting");
        assert_eq!(at(&range, 6.5), 0.0, "{name}: lost");
        assert_eq!(at(&fused(&faulty, "LeadSpeed"), 6.5), 0.0, "{name}");
        assert!(at(&fused(&faulty, "QualityMean"), 6.5) < 66.0, "{name}");
        let radar = signal(&faulty, RADAR, "NearestRange");
        for t in [9.0, 13.0] {
            let expected = at(&radar, t) + crate::fusion::RADAR_TO_REAR_AXLE_M;
            assert!(
                (at(&range, t) - expected).abs() < 0.02,
                "{name}: back at {t}"
            );
        }
    }

    let one = vec![verb(
        "drop_events",
        json!({"service": "radar", "count": 1}),
        5.0,
    )];
    let one = fused(&records(14, one), "LeadRange");
    assert!(one.iter().all(|(t, r)| *t < 1.0 || *r > 0.0));

    let camera = records(14, vec![verb("pause_node", json!({"node": "camera"}), 5.0)]);
    assert_eq!(fused(&camera, "LeadRange"), fused(&clean, "LeadRange"));
    let change = |name: &str| {
        (
            at(&fused(&clean, name), 6.5),
            at(&fused(&camera, name), 6.5),
        )
    };
    let (before, after) = change("TrackCount");
    assert_eq!(after, (before * 2.0 / 3.0).floor());
    let (before, after) = change("QualityMean");
    assert_eq!(after, before - 25.0);
}

// NS-005 clock_step: the node's payload stamps step by the call's µs (the
// node's clock jumped), then the servo pulls the clock back in.
#[test]
fn clock_step_verb_ns_005() {
    assert!(control::parse_call("clock_step", Some(&json!({"node": "fusion", "us": 5}))).is_err());
    let records = records(
        65,
        vec![verb(
            "clock_step",
            json!({"node": "radar", "us": -300}),
            32.3,
        )],
    );
    let deviation = latency_deviation(&records, RADAR);
    let bound = SENSOR_JITTER_NS as f64 + 5_000.0;
    let before: Vec<f64> = deviation
        .iter()
        .filter(|(t, _)| (30.0..32.3).contains(t))
        .map(|d| d.1)
        .collect();
    assert!(before.iter().all(|d| d.abs() <= bound));
    // A −300 µs clock: the stamp is 300 µs early, the latency 300 µs longer.
    let step = deviation.iter().find(|(t, _)| *t > 32.3).unwrap().1;
    assert!((step - 300_000.0).abs() < 30_000.0, "step seen as {step}");
    let settled: Vec<f64> = deviation
        .iter()
        .filter(|(t, _)| *t >= 60.0)
        .map(|d| d.1)
        .collect();
    assert!(!settled.is_empty() && settled.iter().all(|d| d.abs() <= bound));
}

// NS-005 clock_drift: the node's rate changes; its stamps wander off (an
// offset excursion) until the servo retunes the rate, then settle again.
#[test]
fn clock_drift_verb_ns_005() {
    assert!(control::parse_call("clock_drift", Some(&json!({"node": "radar", "ppm": 0}))).is_err());
    let records = records(
        70,
        vec![verb(
            "clock_drift",
            json!({"node": "radar", "ppm": 100}),
            32.0,
        )],
    );
    let deviation = latency_deviation(&records, RADAR);
    let bound = SENSOR_JITTER_NS as f64 + 5_000.0;
    assert!(deviation
        .iter()
        .filter(|(t, _)| (30.0..32.0).contains(t))
        .all(|d| d.1.abs() <= bound));
    let excursion = deviation
        .iter()
        .filter(|(t, _)| (32.0..40.0).contains(t))
        .map(|d| d.1.abs())
        .fold(0.0f64, f64::max);
    assert!(excursion > 2.0 * bound, "excursion {excursion} ns");
    assert!(deviation
        .iter()
        .filter(|(t, _)| *t >= 62.0)
        .all(|d| d.1.abs() <= bound));
}

// NS-005 reboot_node: the node's SD starts again at session 1 with the
// reboot flag set.
#[test]
fn reboot_node_verb_ns_005() {
    let records = records(
        10,
        vec![verb("reboot_node", json!({"node": "camera"}), 6.0)],
    );
    let sd = sd_of(&records, CAMERA);
    let before = sd.iter().rfind(|m| m.0 < 6000).unwrap();
    assert!(before.2 > 1);
    let first = sd.iter().find(|m| m.0 >= 6000).unwrap();
    assert_eq!(first.2, 1, "session 1 after the reboot");
    assert_ne!(first.1 & sd::FLAG_REBOOT, 0, "reboot flag");
    let events = events(&records, CAMERA);
    assert!(events.iter().any(|e| e.0 > first.0 * 1_000_000));
}

// NS-005 pause_node: the node's switch port falls silent, every frame (SD,
// events, gPTP, ARP, its runt) until resumed.
#[test]
fn pause_node_verb_ns_005() {
    let records = records(
        16,
        vec![verb("pause_node", json!({"node": "dynamics"}), 6.0)],
    );
    let port = NODES[DYNAMICS].port;
    assert!(frames_on_port(&records, port, 5.0, 6.0) > 90);
    assert_eq!(frames_on_port(&records, port, 6.0, 16.1), 0);
}

// NS-005 resume_node: the paused node speaks again: an offer at once, then
// its events once fusion has subscribed again.
#[test]
fn resume_node_verb_ns_005() {
    let records = records(
        12,
        vec![
            verb("pause_node", json!({"node": "dynamics"}), 6.0),
            verb("resume_node", json!({"node": "dynamics"}), 9.0),
        ],
    );
    let port = NODES[DYNAMICS].port;
    assert_eq!(frames_on_port(&records, port, 6.0, 9.0), 0);
    let offers = offers(&records, DYNAMICS);
    assert!(offers.contains(&(9000, 3)), "{offers:?}");
    let events = events(&records, DYNAMICS);
    let back = events.iter().find(|e| e.0 >= 9_000_000_000).unwrap().0 / 1_000_000;
    assert!(back <= 9010, "events back at {back}");
}

// NS-005 link_flap: nothing enters the switch on the port for `ms`; before
// and after, it carries its usual traffic.
#[test]
fn link_flap_verb_ns_005() {
    let records = records(
        12,
        vec![verb("link_flap", json!({"port": 2, "ms": 500}), 10.0)],
    );
    assert!(frames_on_port(&records, 2, 9.5, 10.0) > 8);
    assert_eq!(frames_on_port(&records, 2, 10.0, 10.5), 0);
    assert!(frames_on_port(&records, 2, 10.5, 11.0) > 8);
    // Only that port.
    assert!(frames_on_port(&records, 1, 10.0, 10.5) > 10);
}

// NS-005: a verb's parameters are checked with the field named.
#[test]
fn verb_parameters_are_checked_ns_005() {
    let error =
        |method: &str, params: Value| control::parse_call(method, Some(&params)).unwrap_err();
    let e = error("drop_events", json!({"service": "camera"}));
    assert_eq!(
        (e.code, e.message.as_str()),
        (-32602, "count: required for drop_events")
    );
    let e = error("drop_events", json!({"service": "camera", "count": 0}));
    assert!(
        e.message
            .starts_with("count: must be an integer in 1..=1000000"),
        "{}",
        e.message
    );
    let e = error("stop_offer", json!({"service": "0x9999"}));
    assert!(
        e.message.starts_with("service: unknown service \"0x9999\""),
        "{}",
        e.message
    );
    let e = error("pause_node", json!({"node": "camera", "ms": 3}));
    assert!(
        e.message
            .starts_with("ms: unknown parameter for pause_node"),
        "{}",
        e.message
    );
    let e = error("link_flap", json!({"port": 7, "ms": 3}));
    assert!(
        e.message.starts_with("port: unknown port 7"),
        "{}",
        e.message
    );
    let e = error("frobnicate", json!({}));
    assert_eq!(e.code, -32601);
    // Every §7 verb is a control-channel method.
    for verb in control::VERBS {
        assert_ne!(error(verb, json!({})).code, -32601, "{verb}");
    }
}

/// A monitor-link reader: handshake, then (time, port, frame) records.
struct Monitor(BufReader<TcpStream>);

impl Monitor {
    fn connect(port: u16) -> Self {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.starts_with("{\"link\":\"ecu-netsim-monitor\""));
        Self(reader)
    }

    /// The next Ethernet frame record (CAN frames are passed over).
    fn next(&mut self) -> Record {
        loop {
            let mut len = [0; 4];
            self.0.read_exact(&mut len).unwrap();
            let mut body = vec![0; u32::from_be_bytes(len) as usize];
            self.0.read_exact(&mut body).unwrap();
            if body[11] == 1 {
                continue;
            }
            return Record {
                time: u64::from_be_bytes(body[..8].try_into().unwrap()),
                port: u16::from_be_bytes([body[8], body[9]]),
                frame: body[13..].to_vec(),
            };
        }
    }

    /// Reads until `found` holds for a record, at most `limit`.
    fn until(&mut self, limit: Duration, found: impl Fn(&Record) -> bool) -> Option<Record> {
        let start = Instant::now();
        while start.elapsed() < limit {
            let record = self.next();
            if found(&record) {
                return Some(record);
            }
        }
        None
    }
}

struct Rpc(BufReader<TcpStream>, u64);

impl Rpc {
    fn connect(port: u16) -> Self {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        Self(BufReader::new(stream), 0)
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        self.1 += 1;
        let line = json!({"jsonrpc": "2.0", "id": self.1, "method": method, "params": params});
        let stream = self.0.get_mut();
        stream.write_all(format!("{line}\n").as_bytes()).unwrap();
        let mut answer = String::new();
        self.0.read_line(&mut answer).unwrap();
        let answer: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(answer["id"], json!(self.1));
        answer
    }
}

fn offer_ttl(record: &Record, node: usize) -> Option<u32> {
    let (src, header, payload) = someip_of(record)?;
    if src != NODES[node].ip || header.service_id != someip::SD_SERVICE_ID {
        return None;
    }
    sd::parse(&payload)
        .ok()?
        .entries
        .iter()
        .find(|e| e.entry_type == sd::ENTRY_OFFER_SERVICE)
        .map(|e| e.ttl)
}

// NS-005: the TCP channel on the live (wall-clock) simulator: listings,
// a verb whose effect shows on the monitor link at once, errors.
#[test]
fn control_channel_drives_the_live_simulator_ns_005() {
    let monitor = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let monitor_port = monitor.local_addr().unwrap().port();
    let control_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let control_port = control_listener.local_addr().unwrap().port();
    let link = control::start(control_listener, ControlConfig::default());
    let running = Arc::new(AtomicBool::new(true));
    let stop = Arc::clone(&running);
    let worker = thread::spawn(move || {
        run(
            monitor,
            &Scenario::builtin(),
            stop,
            &catalog(),
            None,
            Some(link),
        );
    });
    // NS-007: the monitor link's handshake names the control port.
    let handshake: Value = {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, monitor_port)).unwrap();
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    assert_eq!(handshake["controlPort"], control_port);
    assert_eq!(handshake["ports"].as_array().unwrap().len(), 6);
    let mut monitor = Monitor::connect(monitor_port);
    let mut rpc = Rpc::connect(control_port);

    // Radar offers within its initial wait and repetitions.
    assert!(monitor
        .until(Duration::from_secs(3), |r| offer_ttl(r, RADAR) == Some(3))
        .is_some());
    thread::sleep(Duration::from_millis(400));
    let status = rpc.call("scenario_status", json!({}));
    assert_eq!(status["result"]["scenario"], "sensor-fusion");
    assert_eq!(status["result"]["version"], 1);
    let nodes = rpc.call("nodes_list", json!({}));
    assert_eq!(nodes["result"]["nodes"][4]["gptp"], "grandmaster");
    assert_eq!(nodes["result"]["nodes"][1]["ip"], "10.42.0.12");
    let services = rpc.call("services_list", json!({}));
    let radar = &services["result"]["services"][1];
    assert_eq!(
        (radar["service"].as_str(), radar["offering"].as_bool()),
        (Some("0x1102"), Some(true))
    );
    assert_eq!(radar["subscribers"][0]["client"], "fusion");

    let answer = rpc.call("stop_offer", json!({"service": "RadarTargets"}));
    assert_eq!(answer["result"]["verb"], "stop_offer");
    let stop_offer = monitor
        .until(Duration::from_secs(2), |r| offer_ttl(r, RADAR) == Some(0))
        .expect("StopOffer on the monitor link");
    // No radar event after the StopOffer.
    let later = monitor.until(Duration::from_millis(500), |r| {
        events(std::slice::from_ref(r), RADAR).len() == 1
    });
    assert!(
        later.is_none(),
        "radar event after the StopOffer at {}",
        stop_offer.time
    );
    let services = rpc.call("services_list", json!({}));
    assert_eq!(services["result"]["services"][1]["offering"], false);
    let status = rpc.call("scenario_status", json!({}));
    assert_eq!(status["result"]["faultsApplied"][0]["verb"], "stop_offer");

    rpc.call("resume_offer", json!({"service": "RadarTargets"}));
    assert!(monitor
        .until(Duration::from_secs(2), |r| offer_ttl(r, RADAR) == Some(3))
        .is_some());

    let bad = rpc.call("drop_events", json!({"service": "radar"}));
    assert_eq!(bad["error"]["code"], -32602);
    assert_eq!(bad["error"]["message"], "count: required for drop_events");
    let unknown = rpc.call("explode", json!({}));
    assert_eq!(unknown["error"]["code"], -32601);

    running.store(false, Ordering::Relaxed);
    worker.join().unwrap();
}

// NS-005: loopback by default; any other bind needs a token and an
// allowlist or the simulator refuses to start; with a token, calls before
// `authenticate` are refused.
#[test]
fn control_bind_and_token_discipline_ns_005() {
    let config = ControlConfig::default();
    assert!(config.bind.is_loopback() && config.port == 5561);
    assert!(config.validate().is_ok());
    let external = ControlConfig {
        bind: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        ..ControlConfig::default()
    };
    assert!(external
        .validate()
        .unwrap_err()
        .contains("needs --control-token and --control-allow"));
    let token = "0123456789abcdef".to_string();
    let with_token = ControlConfig {
        token: Some(token.clone()),
        ..external.clone()
    };
    assert!(with_token.validate().is_err(), "no allowlist");
    let ok = ControlConfig {
        allow: vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 5))],
        ..with_token
    };
    assert!(ok.validate().is_ok());
    let short = ControlConfig {
        token: Some("short".into()),
        ..ControlConfig::default()
    };
    assert!(short.validate().is_err());

    // Token on loopback: refused until authenticated.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let link = control::start(
        listener,
        ControlConfig {
            token: Some(token.clone()),
            ..ControlConfig::default()
        },
    );
    // NS-007: a channel that wants a token is not named in the handshake.
    assert_eq!(link.announce, None);
    let answers = thread::spawn(move || {
        if let Ok(request) = link.calls.recv_timeout(Duration::from_secs(5)) {
            let _ = request.reply.send(Ok(json!({"scenario": "stub"})));
        }
    });
    let mut rpc = Rpc::connect(port);
    assert_eq!(
        rpc.call("scenario_status", json!({}))["error"]["code"],
        -32002
    );
    assert_eq!(
        rpc.call("authenticate", json!({"token": "nope"}))["error"]["code"],
        -32002
    );
    assert_eq!(
        rpc.call("authenticate", json!({"token": token}))["result"]["authenticated"],
        true
    );
    assert_eq!(
        rpc.call("scenario_status", json!({}))["result"]["scenario"],
        "stub"
    );
    answers.join().unwrap();
}

// NS-006: the checked-in scenario is the simulator's default: the built-in
// topology and cycles, seed 1, no faults; its commented fault timeline is
// valid too, one entry per verb.
#[test]
fn checked_in_scenario_is_the_default_ns_006() {
    let on_disk = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/scenarios/sensor-fusion.yaml"
    ))
    .unwrap();
    assert_eq!(on_disk, DEFAULT_YAML);
    assert_eq!(Scenario::builtin(), Scenario::with(1, Vec::new()));
    let example: String = DEFAULT_YAML
        .lines()
        .map(|l| {
            l.strip_prefix("# ")
                .filter(|l| l.starts_with("faults:") || l.starts_with("  - { at:"))
                .unwrap_or(if l == "faults: []" { "" } else { l })
        })
        .collect::<Vec<_>>()
        .join("\n");
    let scenario = Scenario::parse(&example).unwrap();
    let verbs: Vec<&str> = scenario.faults.iter().map(|f| f.kind.verb()).collect();
    assert_eq!(verbs, control::VERBS);
    assert_eq!(
        scenario.faults[3],
        Fault {
            kind: FaultKind::DelayEvents {
                delay_ms: 40,
                duration_ms: 3000
            },
            node: 2,
            at_ms: 35_000
        }
    );
}

// NS-006: a scenario file's seed, cycles and fault timeline drive the stream.
#[test]
fn scenario_file_drives_the_simulation_ns_006() {
    let text = DEFAULT_YAML
        .replace("seed: 1", "seed: 7")
        .replace(
            "cycle_ms: 50\n  - name: lidar",
            "cycle_ms: 20\n  - name: lidar",
        )
        .replace(
            "faults: []",
            "faults:\n  - at: 3\n    verb: stop_offer\n    service: 0x1102",
        );
    let scenario = Scenario::parse(&text).unwrap();
    assert_eq!(scenario.seed, 7);
    let records = stream(5, &scenario);
    let radar: Vec<u64> = events(&records, RADAR)
        .iter()
        .map(|e| e.0 / 1_000_000)
        .collect();
    assert!(radar.windows(2).all(|w| w[1] - w[0] == 20), "20 ms cycle");
    assert!(*radar.last().unwrap() < 3000);
    // The same seed and faults from the command line give the same stream.
    let same = records_eq(
        &records,
        &stream(
            5,
            &Scenario {
                cycles: scenario.cycles,
                ..Scenario::with(
                    7,
                    vec![verb("stop_offer", json!({"service": "radar"}), 3.0)],
                )
            },
        ),
    );
    assert!(same);
}

fn records_eq(a: &[Record], b: &[Record]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.time == y.time && x.port == y.port && x.frame == y.frame)
}

// NS-006: invalid files are refused with the field named.
#[test]
fn invalid_scenarios_name_the_field_ns_006() {
    let cases: [(&str, &str, &str); 12] = [
        ("version: 1", "version: 2", "version: unsupported 2 (this ecu-netsim reads version 1)"),
        ("version: 1\n", "", "version: required (1)"),
        ("name: sensor-fusion", "name: ''", "name: required, a non-empty string"),
        ("seed: 1", "seed: -4", "seed: invalid type: integer `-4`, expected u64"),
        ("  - name: lidar", "  - name: lidr", "nodes[2].name: unknown node \"lidr\" (expected one of camera, radar, lidar, dynamics, fusion)"),
        ("ip: 10.42.0.12", "ip: 10.42.0.99", "nodes[1].ip: 10.42.0.99 differs from the radar node's 10.42.0.12 (the topology is fixed in version 1)"),
        ("ip: 10.42.0.12", "ip: radar.local", "nodes[1].ip: \"radar.local\" is not an IPv4 address"),
        ("cycle_ms: 10\n", "cycle_ms: 0\n", "nodes[3].cycle_ms: must be 1..=60000, got 0"),
        ("cycle_ms: 10\n", "cycle_ms: 10\n    colour: red\n", "nodes[3]: unknown field `colour`"),
        ("faults: []", "faults:\n  - { at: 4, verb: drop_events, service: camera }", "faults[0].count: required for drop_events"),
        ("faults: []", "faults:\n  - { at: 4, verb: explode, node: camera }", "faults[0].verb: unknown verb `explode`"),
        ("faults: []", "faults:\n  - { verb: pause_node, node: camera }", "faults[0].at: required, seconds from the start"),
    ];
    for (from, to, expected) in cases {
        assert!(DEFAULT_YAML.contains(from), "{from}");
        let text = DEFAULT_YAML.replacen(from, to, 1);
        let error = Scenario::parse(&text).unwrap_err();
        assert!(error.starts_with(expected), "{to:?}: got {error:?}");
    }
    // A node left out, a node twice, and broken YAML (with its position).
    let start = DEFAULT_YAML.find("  - name: fusion").unwrap();
    let end = DEFAULT_YAML.find("\n# Scheduled faults").unwrap();
    let without = format!("{}{}", &DEFAULT_YAML[..start], &DEFAULT_YAML[end..]);
    assert_eq!(
        Scenario::parse(&without).unwrap_err(),
        "nodes: fusion is missing (the topology has camera, radar, lidar, dynamics, fusion)"
    );
    let twice = DEFAULT_YAML.replacen("  - name: radar", "  - name: camera", 1);
    assert!(Scenario::parse(&twice)
        .unwrap_err()
        .starts_with("nodes[1].name: camera is listed twice"));
    let broken = Scenario::parse("version: 1\nnodes: [\n").unwrap_err();
    assert!(broken.contains("line"), "{broken}");
}

/// NS-004: real-time pacing at the default scenario rates. The wall-clock
/// simulator runs; a monitor client collects every node's cyclic event
/// (camera 33 ms, radar 50, lidar 100, dynamics 10, fusion 50 ms) with the
/// switch timestamp it carries; each interval's deviation from its cycle has
/// a p99 within ±2 ms and the grid does not drift. 10 s by default;
/// `NETSIM_PACING_S=60` is the SRS run. A timing measurement: run it alone,
/// not among the workspace's parallel tests (they load every core and the
/// 1 ms pacing loop with them: p99 3.4 ms seen there).
#[test]
#[ignore = "timing: NETSIM_PACING_S=60 cargo test -p ecu-netsim ns_004 -- --ignored"]
fn real_time_pacing_jitter_within_2_ms_p99_ns_004() {
    let seconds: u64 = std::env::var("NETSIM_PACING_S")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10);
    let monitor = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = monitor.local_addr().unwrap().port();
    let running = Arc::new(AtomicBool::new(true));
    let stop = Arc::clone(&running);
    let scenario = Scenario::builtin();
    let cycles = scenario.cycles;
    let worker = thread::spawn(move || {
        run(monitor, &Scenario::builtin(), stop, &catalog(), None, None);
    });
    let mut client = Monitor::connect(port);
    let start = Instant::now();
    let mut records = Vec::new();
    while start.elapsed() < Duration::from_secs(seconds + 1) {
        records.push(client.next());
    }
    running.store(false, Ordering::Relaxed);
    worker.join().unwrap();
    assert!(
        records.iter().all(|r| r.port != 0xffff),
        "the monitor client fell behind (gap record)"
    );
    let mut report = Vec::new();
    for (node, &cycle_ms) in cycles.iter().enumerate() {
        let times: Vec<u64> = events(&records, node).iter().map(|e| e.0).collect();
        // From the first event (after the subscription), `seconds` worth.
        let expected = seconds * 1000 / cycle_ms;
        assert!(
            times.len() as u64 >= expected,
            "node {node}: {} events, expected {expected}",
            times.len()
        );
        let cycle_ns = cycle_ms as f64 * 1e6;
        let mut dev: Vec<f64> = times
            .windows(2)
            .map(|w| ((w[1] - w[0]) as f64 - cycle_ns).abs() / 1e6)
            .collect();
        dev.sort_by(f64::total_cmp);
        let p99 = dev[(dev.len() * 99 / 100).min(dev.len() - 1)];
        let max = *dev.last().unwrap();
        let span = (times[times.len() - 1] - times[0]) as f64 / 1e6;
        let drift = span - (times.len() - 1) as f64 * cycle_ms as f64;
        report.push(format!(
            "node {} ({cycle_ms} ms): {} events, p99 {p99:.3} ms, max {max:.3} ms, drift {drift:.3} ms",
            NODES[node].port,
            times.len()
        ));
        assert!(p99 <= 2.0, "node {node}: p99 {p99} ms; {report:?}");
        assert!(drift.abs() <= 2.0, "node {node}: drift {drift} ms");
    }
    eprintln!("NS-004 over {seconds} s: {}", report.join("; "));
}
