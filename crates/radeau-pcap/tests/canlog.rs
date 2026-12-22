//! CN-007: the fixtures' ASC, BLF and candump logs give the frames of
//! `drive.pcapng`, and damaged copies stop where they are damaged.

use std::{collections::BTreeMap, io::BufReader, path::PathBuf};

use radeau_pcap::canlog::{self, LogFormat, LogReport};
use radeau_pcap::{PcapReader, Record};

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/can")
        .join(name);
    std::fs::read(path).unwrap()
}

/// Channel name and record of every frame, times from the first frame in µs
/// (ASC and candump have microseconds).
fn frames(pcapng: &[u8]) -> Vec<(String, u64, Vec<u8>)> {
    let mut reader = PcapReader::new();
    reader.push(pcapng);
    reader.finish();
    let mut records: Vec<Record> = Vec::new();
    while let Ok(Some(record)) = reader.next_record() {
        records.push(record);
    }
    let names: BTreeMap<u8, String> = reader.can_channels().clone();
    let first = records.first().map_or(0, |r| r.ts_ns);
    records
        .into_iter()
        .map(|r| {
            (
                names[&r.channel].clone(),
                (r.ts_ns - first + 500) / 1000,
                r.wire,
            )
        })
        .collect()
}

fn convert(bytes: &[u8]) -> (LogReport, Vec<(String, u64, Vec<u8>)>) {
    let format = canlog::detect(&bytes[..bytes.len().min(512)]).expect("a log");
    let mut out = Vec::new();
    let report = canlog::convert(BufReader::new(bytes), format, &mut out, |_| 0).unwrap();
    (report, frames(&out))
}

fn assert_same(got: &[(String, u64, Vec<u8>)], want: &[(String, u64, Vec<u8>)], what: &str) {
    for (n, (g, w)) in got.iter().zip(want).enumerate() {
        assert_eq!((&g.0, &g.2), (&w.0, &w.2), "{what}, frame {n}");
        assert!(
            g.1.abs_diff(w.1) <= 10,
            "{what}, frame {n}: {} {}",
            g.1,
            w.1
        );
    }
}

#[test]
fn cn_007_each_format_gives_the_frames_of_the_capture() {
    let want = frames(&fixture("drive.pcapng"));
    assert_eq!(want.len(), 1000);
    for (name, format) in [
        ("drive.asc", LogFormat::Asc),
        ("drive.blf", LogFormat::Blf),
        ("drive.log", LogFormat::Candump),
    ] {
        let (report, got) = convert(&fixture(name));
        assert_eq!(report.format, format, "{name}");
        assert_eq!(report.stopped, None, "{name}");
        assert_eq!(report.skipped, BTreeMap::new(), "{name}");
        assert_eq!((report.frames, got.len()), (1000, 1000), "{name}");
        assert_same(&got, &want, name);
    }
}

#[test]
fn cn_007_a_damaged_log_keeps_the_frames_before_the_damage_and_says_where() {
    let want = frames(&fixture("drive.pcapng"));
    for kind in ["truncated", "garbage"] {
        for suffix in ["asc", "blf", "log"] {
            let name = format!("{kind}.{suffix}");
            let (report, got) = convert(&fixture(&name));
            let stopped = report
                .stopped
                .unwrap_or_else(|| panic!("{name} read to its end"));
            let unit = if suffix == "blf" { "byte " } else { "line " };
            assert!(stopped.starts_with(unit), "{name}: {stopped}");
            assert!(got.len() < want.len(), "{name}: {}", got.len());
            if name == "garbage.blf" {
                // Its one compressed block fails its check, and a block that
                // does may hold invented frames: none of it is shown.
                assert!(stopped.ends_with("its frames are left out"), "{stopped}");
                assert!(got.is_empty(), "{name}: {}", got.len());
                continue;
            }
            assert!(!got.is_empty(), "{name}");
            // The last frame of a cut text line may be a shorter valid one.
            let whole = got.len() - 1;
            assert_same(&got[..whole], &want[..whole], &name);
        }
    }
}

#[test]
fn cn_007_what_is_not_a_frame_is_counted_and_reading_goes_on() {
    let asc = "date Tue Nov 14 10:13:20.000 pm 2023\nbase hex  timestamps relative\n\
        // note\n\
        0.500000 1  Statistic: D 0 R 0\n\
        0.250000 LINFrame 1 2\n\
        0.250000 1  123x Rx d 2 0A 0B  Length = 0 BitCount = 0\n\
        0.100000 2  ErrorFrame\n\
        0.100000 CANFD 1 Tx 1FF EngineData 1 0 9 12 00 01 02 03 04 05 06 07 08 09 0A 0B 0 0 3000 0 0 0 0 0\n";
    let (report, got) = convert(asc.as_bytes());
    assert_eq!(report.stopped, None);
    assert_eq!(
        report.skipped,
        BTreeMap::from([("LINFrame".into(), 1), ("Statistic".into(), 1)])
    );
    assert_eq!(got[0].2, [0x80, 0, 1, 0x23, 2, 0, 0, 0, 0x0A, 0x0B]);
    assert_eq!(
        (got[1].0.as_str(), got[1].2[0], got[1].1),
        ("can1", 0x20, 100_000)
    );
    assert_eq!((got[2].2.len(), got[2].2[5]), (20, 0x05));

    let log = "(10.000000) vcan0 123#R4\n(10.000001) vcan0 123##1\n(10.000002) vcan0 123###\n";
    let (report, got) = convert(log.as_bytes());
    assert_eq!(report.frames, 2);
    assert_eq!(report.skipped["CAN XL frame"], 1);
    assert_eq!(got[0].2, [0x40, 0, 1, 0x23, 4, 0, 0, 0]);
    assert_eq!(got[0].0, "vcan0");
}

#[test]
fn cn_007_no_bytes_of_a_log_can_panic_the_reader() {
    // Every cut and a byte changed at every step through each format.
    for name in ["drive.asc", "drive.blf", "drive.log"] {
        let bytes = fixture(name);
        let head = &bytes[..bytes.len().min(6000)];
        let format = canlog::detect(&head[..512]).unwrap();
        for at in (0..head.len()).step_by(7) {
            let mut spoiled = head.to_vec();
            spoiled[at] ^= 0xFF;
            for input in [&spoiled[..], &head[..at]] {
                canlog::convert(input, format, std::io::sink(), |_| 0).unwrap();
            }
        }
    }
}
