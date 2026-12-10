//! SP-036: the classic traffic profile decodes with the classic extract.

use crate::{classic_traffic::GATEWAY_IP, monitor::Record, scenario::Scenario, sim::generate};
use radeau_catalog::{decode_scaled, Catalog};
use std::collections::BTreeMap;

fn records(classic: bool) -> Vec<Record> {
    let catalog = Catalog::default();
    let scenario = Scenario {
        classic,
        ..Scenario::with(1, Vec::new())
    };
    let mut out = Vec::new();
    generate(2, &scenario, &catalog, |r| {
        out.push(r);
        Ok(())
    })
    .unwrap();
    out
}

/// (service, event, payload) of every frame the classic gateway sent.
fn gateway_messages(records: &[Record]) -> Vec<(u16, u16, Vec<u8>)> {
    records
        .iter()
        .filter(|r| r.frame.get(26..30) == Some(&GATEWAY_IP[..]))
        .map(|r| {
            assert_eq!(r.port, 4);
            let m = &r.frame[14 + 20 + 8..];
            (
                u16::from_be_bytes([m[0], m[1]]),
                u16::from_be_bytes([m[2], m[3]]),
                m[16..].to_vec(),
            )
        })
        .collect()
}

/// The physical values the profile documents for message `k` of an event.
fn expected(service: u16, event: u16, k: i64) -> Vec<(&'static str, f64)> {
    match (service, event) {
        (0x2101, 0x8001) => vec![
            ("DoorFrontLeftOpen", (k / 10 % 2) as f64),
            ("DoorFrontRightOpen", (k / 25 % 2) as f64),
            ("WindowPosFrontLeft", (k % 101) as f64),
            ("LockState", (k / 7 % 3) as f64),
            ("InteriorTemp", (600 + k % 50) as f64 * 0.1 - 40.0),
        ],
        (0x2101, 0x8002) => vec![
            ("HeadlampMode", (k / 5 % 5) as f64),
            ("AmbientLight", (k * 37 % 4096) as f64 * 0.5),
            ("FogLampOn", (k / 4 % 2) as f64),
            ("DimmerLevel", (k * 3 % 251) as f64 * 0.4),
        ],
        (0x2102, 0x8001) => vec![
            ("EngineSpeed", (3200 + (k % 400) * 8) as f64 * 0.25),
            ("CoolantTemp", 90.0),
            ("ThrottlePosition", (k * 7 % 1001) as f64 * 0.1),
            ("GearSelected", (k / 50 % 4) as f64),
            ("EngineTorque", (k % 400 - 200) as f64 * 0.5),
            ("EngineAliveCounter", (k % 16) as f64),
        ],
        (0x2102, 0x8005) => vec![
            ("BatteryVoltage", (1380 + k % 40) as f64 * 0.01),
            ("BatteryCurrent", (k % 100 - 50) as f64 * 0.1),
            ("StateOfCharge", (80 + k / 100 % 10) as f64),
            ("ChargeActive", (k % 2) as f64),
            ("CellTempMax", 25.0),
        ],
        other => panic!("unexpected event {other:x?}"),
    }
}

// SP-036: ecu-netsim's classic profile, packed bit by bit independently of
// the importer, decodes with the imported classic extract to the documented
// values; the default profile sends none of it.
#[test]
fn classic_profile_traffic_decodes_with_the_classic_extract_sp_036() {
    let (catalog, _) = radeau_catalog::from_arxml(include_str!(
        "../../../../fixtures/arxml/classic-gateway-system.arxml"
    ))
    .unwrap();
    assert!(gateway_messages(&records(false)).is_empty());
    let messages = gateway_messages(&records(true));
    let mut counts: BTreeMap<(u16, u16), i64> = BTreeMap::new();
    for (service, event, payload) in &messages {
        let k = counts.entry((*service, *event)).or_default();
        let ev = catalog
            .event(*service, *event)
            .expect("event in the extract");
        assert_eq!(payload.len(), ev.payload_length);
        let want = expected(*service, *event, *k);
        assert_eq!(ev.signals.len(), want.len());
        for (s, (name, value)) in ev.signals.iter().zip(want) {
            assert_eq!(s.name, name);
            let got = decode_scaled(s, payload).unwrap();
            assert!(
                (got - value).abs() < 1e-9,
                "{name} of message {k}: {got} != {value}"
            );
        }
        *k += 1;
    }
    // 0..=2000 ms: 100 ms, 200 ms, 20 ms and 100 ms cycles.
    assert_eq!(
        counts.into_iter().collect::<Vec<_>>(),
        vec![
            ((0x2101, 0x8001), 20),
            ((0x2101, 0x8002), 10),
            ((0x2102, 0x8001), 100),
            ((0x2102, 0x8005), 20),
        ]
    );
}
