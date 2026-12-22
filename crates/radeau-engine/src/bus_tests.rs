//! CN-001: a ring holding the three bus kinds. The CAN and LIN frames here
//! carry the bytes of real Ethernet frames on purpose: a consumer that reads
//! Ethernet headers without looking at the bus would count them.

use crate::analysis::{analyze, AnalysisFrom, Sections};
use crate::capture::{write_ring_pcap, CaptureState};
use crate::classify::classify_bus;
use crate::endpoints::EndpointTable;
use crate::frame::{Bus, BusKind, GenFrame};
use crate::someip_stream::SomeIpStreams;
use crate::topology::Topology;

/// Reports list equal entries in hash order: sort every list, and drop the
/// time the report was made.
fn settled(mut value: serde_json::Value) -> serde_json::Value {
    match &mut value {
        serde_json::Value::Array(list) => {
            *list = std::mem::take(list).into_iter().map(settled).collect();
            list.sort_by_key(|item| item.to_string());
        }
        serde_json::Value::Object(map) => {
            map.remove("generatedAtMs");
            for item in map.values_mut() {
                *item = settled(item.take());
            }
        }
        _ => {}
    }
    value
}

const CAN: Bus = Bus {
    kind: BusKind::Can,
    channel: 0,
};
const LIN: Bus = Bus {
    kind: BusKind::Lin,
    channel: 3,
};

fn fixture(name: &str) -> Vec<radeau_pcap::Record> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/pcap")
        .join(name);
    let mut reader = radeau_pcap::PcapReader::new();
    reader.push(&std::fs::read(path).expect("fixture"));
    reader.finish();
    std::iter::from_fn(|| reader.next_record().ok().flatten()).collect()
}

/// The frames of the fixture as Ethernet; with `others`, each one again as a
/// CAN and as a LIN frame.
fn frames(others: bool) -> Vec<(GenFrame, Vec<u8>)> {
    let mut endpoints = EndpointTable::default();
    let mut out: Vec<(GenFrame, Vec<u8>)> = Vec::new();
    let buses: &[Bus] = if others {
        &[Bus::ETHERNET, CAN, LIN]
    } else {
        &[Bus::ETHERNET]
    };
    for (n, record) in fixture("sensor-fusion-5s.pcap").into_iter().enumerate() {
        for (place, &bus) in buses.iter().enumerate() {
            let t_s = record.ts_ns as f64 / 1e9 % 1000.0;
            let frame = classify_bus(
                bus,
                &record.wire,
                record.orig_len,
                // The Ethernet frames keep their numbers in both rings.
                (n * 3 + place) as u64,
                t_s,
                record.dir,
                &mut endpoints,
            );
            out.push((frame, record.wire.clone()));
        }
    }
    out
}

fn capture_of(frames: &[(GenFrame, Vec<u8>)]) -> CaptureState {
    let capture = CaptureState::default();
    for (frame, wire) in frames {
        capture.retain_frame_for_test(frame.clone(), wire.clone());
    }
    capture
}

#[test]
fn cn_001_only_ethernet_frames_reach_ethernet_parsers() {
    let mixed = frames(true);
    for (frame, _) in mixed.iter().filter(|(f, _)| !f.bus.is_ethernet()) {
        // CN-010: a CAN record is a CAN or Malformed row, never Ethernet's.
        assert!(matches!(
            frame.proto,
            crate::codes::PROTO_OTHER | crate::codes::PROTO_CAN | crate::codes::PROTO_MALFORMED
        ));
        assert_eq!((frame.src_ip, frame.dst_ip, frame.src_mac), (0, 0, 0));
        assert!(!SomeIpStreams::wants(frame));
    }
}

#[test]
fn cn_001_analysis_counts_no_frame_of_another_bus() {
    let report = |others| {
        let report = analyze(
            &capture_of(&frames(others)),
            &AnalysisFrom::Ring,
            &Sections::default(),
            None,
        )
        .expect("analysis");
        settled(serde_json::to_value(report).expect("report"))
    };
    let eth = report(false);
    assert!(eth["overview"]["frames"].as_u64().unwrap() > 100);
    assert_eq!(report(true), eth);
}

#[test]
fn cn_001_topology_sd_and_ptp_see_no_frame_of_another_bus() {
    let snapshot = |others| {
        let mut topology = Topology::default();
        let mut last = 0.0;
        for (frame, wire) in frames(others) {
            last = frame.t_s;
            topology.observe(&frame, &wire);
        }
        (
            serde_json::to_value(topology.snapshot(None)).expect("topology"),
            serde_json::to_value(topology.sd_snapshot(last, None)).expect("sd"),
            serde_json::to_value(topology.ptp_snapshot(last)).expect("ptp"),
        )
    };
    let settle = |(a, b, c)| (settled(a), settled(b), settled(c));
    assert_eq!(settle(snapshot(true)), settle(snapshot(false)));
}

#[test]
fn cn_001_pcap_export_holds_only_ethernet_frames() {
    let export = |others| {
        let capture = capture_of(&frames(others));
        capture.set_session_epoch_for_test(1_700_000_000_000_000_000);
        let path =
            std::env::temp_dir().join(format!("radeau-cn001-{}-{others}.pcap", std::process::id()));
        let summary = write_ring_pcap(
            capture.frame_ring_for_test(),
            path.to_str().unwrap(),
            |_| {},
        )
        .expect("export");
        let bytes = std::fs::read(&path).expect("file");
        let _ = std::fs::remove_file(path);
        (serde_json::to_value(summary).expect("summary"), bytes)
    };
    assert_eq!(export(true), export(false));
}
