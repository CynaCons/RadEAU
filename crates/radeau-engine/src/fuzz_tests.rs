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
