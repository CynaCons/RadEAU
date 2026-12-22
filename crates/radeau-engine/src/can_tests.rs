//! CAN frames in the Trace: rows, detail, filters and the ring (v0.1.92),
//! on the generated captures of `fixtures/can`.

use crate::capture::CaptureState;
use crate::classify::classify_bus;
use crate::dissect::{dissect_bus, FRAME_RING_CAP};
use crate::endpoints::EndpointTable;
use crate::frame::{Bus, BusKind, GenFrame};
use crate::rows::{trace_query, TraceQuery};
use radeau_proto::can::CanFrame;

const CAN1: Bus = Bus {
    kind: BusKind::Can,
    channel: 1,
};

fn record(id: u32, extended: bool, fd: bool, brs: bool, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    CanFrame {
        id,
        extended,
        remote: false,
        error: false,
        fd,
        brs,
        esi: false,
        len: data.len() as u8,
        data,
    }
    .build(&mut out);
    out
}

fn classify(bus: Bus, idx: u64, wire: &[u8]) -> GenFrame {
    classify_bus(
        bus,
        wire,
        wire.len() as u32,
        idx,
        idx as f64 / 1000.0,
        0,
        &mut EndpointTable::default(),
    )
}

/// A ring with every record of a capture of `fixtures/can`, as a replay reads it.
fn ring_of(name: &str) -> CaptureState {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/can")
        .join(name);
    let mut reader = radeau_pcap::PcapReader::new();
    reader.push(&std::fs::read(path).expect("fixture"));
    reader.finish();
    let state = CaptureState::default();
    let mut endpoints = EndpointTable::default();
    let mut idx = 0;
    while let Ok(Some(record)) = reader.next_record() {
        let frame = classify_bus(
            Bus::of_record(&record),
            &record.wire,
            record.orig_len,
            idx,
            record.ts_ns as f64 / 1e9,
            record.dir,
            &mut endpoints,
        );
        state.retain_frame_for_test(frame, record.wire);
        idx += 1;
    }
    state
}

fn query(state: &CaptureState, filter: &str) -> crate::rows::TraceQueryResult {
    trace_query(
        state,
        &TraceQuery {
            filter: Some(filter.into()),
            limit: Some(500),
            ..TraceQuery::default()
        },
    )
    .expect("query")
}

#[test]
fn cn_010_a_can_row_shows_identifier_type_length_and_channel() {
    let state = CaptureState::default();
    for (idx, wire) in [
        record(0x123, false, false, false, &[1, 2, 3]),
        record(0x123, true, true, true, &[0; 24]),
        vec![0, 0, 1], // cut short
    ]
    .iter()
    .enumerate()
    {
        state.retain_frame_for_test(classify(CAN1, idx as u64, wire), wire.clone());
    }
    let rows = serde_json::to_value(trace_query(&state, &TraceQuery::default()).unwrap().rows)
        .expect("rows");
    let row = |n: usize, key: &str| rows[n][key].clone();
    assert_eq!(row(0, "protocol"), "CAN");
    assert_eq!(row(0, "canId"), "0x123");
    assert_eq!(row(0, "channel"), 1);
    assert_eq!(row(0, "type"), "Data");
    assert_eq!(row(0, "len"), 3);
    assert_eq!(row(0, "src"), "");
    assert_eq!(row(1, "protocol"), "CAN FD");
    assert_eq!(row(1, "canId"), "0x00000123");
    assert_eq!(row(1, "type"), "Data · BRS");
    assert_eq!(row(1, "len"), 24);
    assert_eq!(row(2, "protocol"), "Malformed");
    // CN-011: 11-bit and 29-bit 0x123 are two messages.
    assert_ne!(row(0, "key"), row(1, "key"));
}

#[test]
fn cn_012_can_fields_filter_the_trace() {
    let state = ring_of("can-fd.pcapng");
    let all = query(&state, "can").total;
    assert!(all > 0);
    let fd = query(&state, "canfd").total;
    assert!(fd > 0 && fd < all + 1);
    assert_eq!(query(&state, "can.fd").total, fd);
    assert_eq!(query(&state, "proto == \"CAN FD\"").total, fd);
    assert_eq!(query(&state, "can.channel == 1").total, all);
    assert_eq!(query(&state, "can.channel == 0").total, 0);
    let motor = query(&state, "can.id == 0x80");
    assert!(motor.total > 0);
    assert!(motor
        .rows
        .iter()
        .all(|r| r.can_id.as_deref() == Some("0x080")));
    assert_eq!(
        query(&state, "can.id == 0x80 and can.dlc == 16").total,
        motor.total
    );
    assert_eq!(query(&state, "can.error").total, 0);
    assert_eq!(query(&state, "ip").total, 0);
}

#[test]
fn cn_005_capture_interfaces_become_channels() {
    let state = ring_of("mixed-eth-can.pcapng");
    let both = query(&state, "can").total;
    let zero = query(&state, "can.channel == 0").total;
    let one = query(&state, "can.channel == 1").total;
    assert!(zero > 0 && one > 0);
    assert_eq!(zero + one, both);
    assert_eq!(query(&state, "can or not can").total, both + 200);
}

#[test]
fn cn_013_the_detail_lists_the_header_fields() {
    let wire = record(0x1ABC_DE01, true, true, true, &[0xAB; 12]);
    let detail = dissect_bus(CAN1, 7, 0.5, &wire, wire.len(), None);
    assert_eq!(detail.payload_offset, 8);
    let layer = &detail.layers[0];
    assert_eq!(layer.protocol, "CAN FD");
    let value = |name: &str| {
        layer
            .fields
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.value.clone())
    };
    assert_eq!(value("Channel").as_deref(), Some("1"));
    assert_eq!(value("Identifier").as_deref(), Some("0x1ABCDE01 (29-bit)"));
    assert_eq!(value("Length").as_deref(), Some("12"));
    assert_eq!(value("Bit rate switch").as_deref(), Some("yes"));
    assert!(value("Data").is_some_and(|d| d.starts_with("AB AB")));
}

#[test]
fn cn_004_a_minute_of_two_buses_stays_in_the_ring() {
    const FRAMES: u64 = 240_000;
    assert!(FRAME_RING_CAP as u64 >= FRAMES);
    let state = CaptureState::default();
    for idx in 0..FRAMES {
        let data = (idx as u32).to_be_bytes();
        let wire = record(0x100 + (idx % 40) as u32, false, false, false, &data);
        state.retain_frame_for_test(classify(CAN1, idx, &wire), wire);
    }
    let result = trace_query(&state, &TraceQuery::default()).expect("query");
    assert_eq!(result.ring.frames, FRAMES);
    assert_eq!(result.ring.first_idx, Some(0));
}

#[test]
fn cn_003_random_bytes_are_a_row_and_a_detail() {
    let mut seed = 0x2545_F491_4F6C_DD1D_u64;
    for round in 0..4_000u64 {
        let wire: Vec<u8> = (0..round % 81)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect();
        let frame = classify(CAN1, round, &wire);
        assert!(matches!(
            frame.proto,
            crate::codes::PROTO_CAN | crate::codes::PROTO_MALFORMED
        ));
        assert_eq!(
            dissect_bus(CAN1, round, 0.0, &wire, wire.len(), None)
                .layers
                .len(),
            1
        );
    }
}
