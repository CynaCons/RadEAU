//! TR-029: no captured bytes may crash the decoders. Every fixture frame is
//! cut at many lengths and has bytes overwritten, then classified and
//! dissected. The generator is seeded, so a failure repeats.

use crate::{classify::classify_bus, dissect::dissect_bus, endpoints::EndpointTable, frame::Bus};
use radeau_pcap::Record;

struct XorShift(u64);

impl XorShift {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

fn seeds() -> Vec<Record> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let mut out = Vec::new();
    for dir in ["pcap", "pcap/wireshark", "can"] {
        let mut paths: Vec<_> = std::fs::read_dir(root.join(dir))
            .expect("fixture folder")
            .flatten()
            .map(|entry| entry.path())
            .filter(|p| p.extension().is_some_and(|e| e == "pcap" || e == "pcapng"))
            .collect();
        paths.sort();
        for path in paths {
            let mut reader = radeau_pcap::PcapReader::new();
            reader.push(&std::fs::read(path).expect("fixture"));
            reader.finish();
            out.extend(std::iter::from_fn(|| reader.next_record().ok().flatten()).take(2_000));
        }
    }
    out
}

/// A gPTP Announce on Ethernet with `body` bytes of its message.
fn announce(body: usize) -> Vec<u8> {
    let mut wire = vec![0x01, 0x80, 0xC2, 0, 0, 0x0E, 2, 0, 0, 0, 0, 1, 0x88, 0xF7];
    let mut message = vec![0u8; 76];
    message[0] = 0x1B;
    message[1] = 0x02;
    message[3] = 76;
    message.truncate(body);
    wire.extend(message);
    wire
}

fn decode(
    record: &Record,
    wire: &[u8],
    endpoints: &mut EndpointTable,
    catalog: &radeau_catalog::Catalog,
) {
    let orig = record.orig_len.max(wire.len() as u32);
    classify_bus(
        Bus::of_record(record),
        wire,
        orig,
        0,
        0.0,
        record.dir,
        endpoints,
    );
    dissect_bus(
        Bus::of_record(record),
        0,
        0.0,
        wire,
        orig as usize,
        Some(catalog),
    );
}

#[test]
fn a_cut_gptp_message_decodes_tr_029() {
    for body in 0..=76 {
        dissect_bus(Default::default(), 0, 0.0, &announce(body), 90, None);
    }
}

#[test]
fn damaged_frames_never_crash_the_decoders_tr_029() {
    let arxml =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../catalog/sensor-fusion.arxml");
    let (catalog, _) =
        radeau_catalog::from_arxml_bytes(&std::fs::read(arxml).expect("catalog")).expect("import");
    let mut endpoints = EndpointTable::default();
    let mut rng = XorShift(0x5241_4445_4155);
    let seeds = seeds();
    assert!(seeds.len() > 500, "{} seeds", seeds.len());
    for record in &seeds {
        for _ in 0..24 {
            let mut wire = record.wire.clone();
            for _ in 0..rng.below(4) {
                let at = rng.below(wire.len());
                if let Some(byte) = wire.get_mut(at) {
                    *byte = rng.below(256) as u8;
                }
            }
            wire.truncate(rng.below(wire.len() + 1));
            decode(record, &wire, &mut endpoints, &catalog);
        }
        for _ in 0..8 {
            let mut wire = record.wire.clone();
            // Length fields lie in the first bytes of most headers.
            for _ in 0..=rng.below(3) {
                let at = rng.below(wire.len().min(90));
                if let Some(byte) = wire.get_mut(at) {
                    *byte = [0, 1, 4, 0x3F, 0x80, 0xFF][rng.below(6)];
                }
            }
            decode(record, &wire, &mut endpoints, &catalog);
        }
    }
}

/// TR-029: a panic under the frame-ring lock does not close the buffer.
#[test]
fn the_frame_ring_survives_a_panic_under_its_lock_tr_029() {
    let ring = std::sync::Mutex::new(crate::dissect::FrameRing::default());
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _held = ring.lock().expect("fresh");
        panic!("a decoder fault");
    }));
    assert!(panicked.is_err() && ring.is_poisoned());
    assert_eq!(crate::capture::lock_ring(&ring).len(), 0);
}

/// SP-040: every message of a datagram is matched and counted.
#[test]
fn bundled_someip_messages_are_each_matched_and_counted_sp_040() {
    let message = |service: u16, session: u16| {
        let mut m = Vec::new();
        m.extend(service.to_be_bytes());
        m.extend(0x8001u16.to_be_bytes());
        m.extend(12u32.to_be_bytes());
        m.extend([0, 0]);
        m.extend(session.to_be_bytes());
        m.extend([1, 1, 2, 0, 1, 2, 3, 4]);
        m
    };
    let udp_payload = [message(0x1001, 1), message(0x1002, 2), message(0x1003, 3)].concat();
    let mut wire = vec![2, 0, 0, 0, 0, 2, 2, 0, 0, 0, 0, 1, 8, 0];
    let total = (20 + 8 + udp_payload.len()) as u16;
    wire.extend([0x45, 0]);
    wire.extend(total.to_be_bytes());
    wire.extend([0, 0, 0, 0, 64, 17, 0, 0, 10, 0, 0, 1, 10, 0, 0, 2]);
    wire.extend(30490u16.to_be_bytes());
    wire.extend(30501u16.to_be_bytes());
    wire.extend((total - 20).to_be_bytes());
    wire.extend([0, 0]);
    wire.extend(&udp_payload);

    let mut endpoints = EndpointTable::default();
    let frame = crate::classify::classify_frame(&wire, 0, 0.0, 1, &mut endpoints);
    let row = crate::rows::frame_row(&frame, None);
    assert_eq!(row.name, "Service 0x1001.0x8001");
    let also: Vec<&str> = row.also.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(also, ["Service 0x1002.0x8001", "Service 0x1003.0x8001"]);

    let filter = crate::filter_expr::parse("someip.service == 0x1003").expect("filter");
    let text = crate::filter_expr::RowText { name: "", info: "" };
    assert!(!filter.matches(&frame, &text));
    assert!(frame.siblings().any(|m| filter.matches(&m, &text)));

    let mut stats = crate::msgstats::MessageStats::default();
    stats.observe(&frame, 1_000);
    let result = stats
        .query(&crate::msgstats::MessageStatsQuery::default(), Some(0))
        .expect("query");
    assert_eq!(result.total, 3);
}

/// PT-011: the domain of a PTP message over UDP, not its UDP port.
#[test]
fn ptp_over_udp_rows_name_the_domain_pt_011() {
    let mut ptp = vec![0u8; 44];
    ptp[0] = 0x00; // Sync
    ptp[1] = 0x02;
    ptp[3] = 44;
    ptp[4] = 5; // domain
    let mut wire = vec![2, 0, 0, 0, 0, 2, 2, 0, 0, 0, 0, 1, 8, 0, 0x45, 0, 0, 72];
    wire.extend([0, 0, 0, 0, 64, 17, 0, 0, 10, 0, 0, 1, 10, 0, 0, 2]);
    wire.extend([0x01, 0x3F, 0x01, 0x3F, 0, 52, 0, 0]);
    wire.extend(&ptp);
    let mut endpoints = EndpointTable::default();
    let frame = crate::classify::classify_frame(&wire, 0, 0.0, 1, &mut endpoints);
    let row = crate::rows::frame_row(&frame, None);
    assert_eq!(
        (row.name.as_str(), row.r#type.as_str()),
        ("PTP Sync · domain 5", "domain 5")
    );
}

/// CP-047: a capture cut off inside a frame is reported as cut.
#[test]
fn a_capture_cut_inside_a_frame_says_so_cp_047() {
    let whole = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/pcap/sensor-fusion-5s.pcap"),
    )
    .expect("fixture");
    let path = std::env::temp_dir().join(format!("radeau-cut-{}.pcap", std::process::id()));
    // The file header, one record header and a few of its bytes.
    std::fs::write(&path, &whole[..24 + 16 + 10]).expect("write");
    let (info, _) = crate::replay::prepare(path.to_str().expect("utf-8"), None).expect("opens");
    std::fs::remove_file(&path).ok();
    assert_eq!((info.frames, info.cut), (0, true));
}
