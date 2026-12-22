// CN-040: the simulator's CAN buses: schedule, payloads, faults and the
// monitor link records RadEAU reads.
use super::{
    can_bus::{message_names, CanBus},
    monitor::{fanout_can, Client, HANDSHAKE},
    sd_lifecycle::{Fault, FaultKind},
};
use radeau_catalog::{decode_scaled, from_dbc_bytes, FrameDb};
use radeau_engine::{
    frame::{Bus, BusKind},
    simlink::{validate_handshake_line, MonitorRecord, RecordDeframer},
};
use radeau_proto::can;
use std::sync::mpsc;

fn databases() -> [FrameDb; 2] {
    [
        &include_bytes!("../../../../fixtures/can/vehicle-chassis.dbc")[..],
        &include_bytes!("../../../../fixtures/can/vehicle-powertrain-fd.dbc")[..],
    ]
    .map(|bytes| from_dbc_bytes("vehicle", bytes).expect("dbc").0)
}

/// (ms, channel, record) of `ms` milliseconds of the buses.
fn run(bus: &mut CanBus, ms: u64) -> Vec<(u64, u8, Vec<u8>)> {
    (0..ms)
        .flat_map(|t| {
            bus.frames_at(t)
                .into_iter()
                .map(move |(channel, frame)| (t, channel, frame))
        })
        .collect()
}

/// (ms, data) of the message `id` on `channel`.
fn of(frames: &[(u64, u8, Vec<u8>)], channel: u8, id: u32) -> Vec<(u64, Vec<u8>)> {
    frames
        .iter()
        .filter(|(_, c, _)| *c == channel)
        .filter_map(|(t, _, record)| {
            let frame = can::parse(record).expect("frame");
            (frame.id == id && !frame.error).then(|| (*t, frame.data.to_vec()))
        })
        .collect()
}

fn fault(kind: FaultKind, message: &str, at_ms: u64) -> Fault {
    let node = message_names()
        .iter()
        .position(|n| n == message)
        .expect(message);
    Fault { kind, node, at_ms }
}

#[test]
fn cn_040_every_cyclic_message_keeps_its_cycle_and_decodes() {
    let frames = run(&mut CanBus::new(&[]), 2_000);
    for (channel, db) in databases().iter().enumerate() {
        for message in &db.messages {
            let Some(cycle) = message.cycle_ms.filter(|c| *c > 0) else {
                continue;
            };
            let sent = of(&frames, channel as u8, message.frame & 0x1FFF_FFFF);
            let expected = 2_000 / u64::from(cycle);
            assert!(
                (sent.len() as u64).abs_diff(expected) <= 1,
                "{}: {} of {expected}",
                message.name,
                sent.len()
            );
            assert!(sent
                .iter()
                .all(|(_, d)| d.len() == usize::from(message.length)));
        }
    }
    // The values are the vehicle's at the time of the frame.
    let motion = &databases()[0];
    let motion = motion
        .messages
        .iter()
        .find(|m| m.name == "VehicleMotion")
        .unwrap();
    let speed = motion
        .signals
        .iter()
        .find(|s| s.name == "VehicleSpeed")
        .unwrap();
    for (t, data) in of(&frames, 0, 0x100) {
        let want = 20.0 + 8.0 * (t as f64 / 2000.0).sin();
        let got = decode_scaled(speed, &data).unwrap();
        assert!((got - want).abs() <= 0.005 + 1e-9, "{t}: {got} {want}");
    }
}

#[test]
fn cn_040_faults_remove_freeze_and_retime_a_message_and_burst_errors() {
    let faults = [
        fault(
            FaultKind::CanMissing { duration_ms: 500 },
            "VehicleMotion",
            500,
        ),
        fault(FaultKind::CanStuck { duration_ms: 500 }, "WheelSpeeds", 500),
        fault(
            FaultKind::CanCycle {
                cycle_ms: 100,
                duration_ms: 1_000,
            },
            "SteeringAngle",
            1_000,
        ),
        Fault {
            kind: FaultKind::CanErrorBurst { count: 25 },
            node: 1,
            at_ms: 1_500,
        },
    ];
    let frames = run(&mut CanBus::new(&faults), 2_000);
    assert!(of(&frames, 0, 0x100)
        .iter()
        .all(|(t, _)| !(500..1_000).contains(t)));
    let wheels: Vec<Vec<u8>> = of(&frames, 0, 0x120)
        .into_iter()
        .filter(|(t, _)| (520..1_000).contains(t))
        .map(|(_, d)| d)
        .collect();
    assert!(wheels.len() > 20 && wheels.windows(2).all(|w| w[0] == w[1]));
    let slow = of(&frames, 0, 0x0C0)
        .iter()
        .filter(|(t, _)| *t >= 1_000)
        .count();
    assert!((9..=11).contains(&slow), "{slow}");
    let errors: Vec<u8> = frames
        .iter()
        .filter(|(_, _, r)| can::parse(r).unwrap().error)
        .map(|(_, c, _)| *c)
        .collect();
    assert_eq!(errors, vec![1; 25]);
}

#[test]
fn cn_040_the_monitor_link_carries_can_frames_with_their_channel() {
    let handshake = validate_handshake_line(HANDSHAKE).expect("handshake");
    assert_eq!(handshake.version, 2);
    let (tx, rx) = mpsc::sync_channel(8);
    let mut clients = vec![Client {
        tx,
        dropped: 0,
        first: 0,
    }];
    let frame = CanBus::new(&[]).frames_at(0).remove(0).1;
    fanout_can(&mut clients, 42, 1, &frame);
    let mut deframer = RecordDeframer::for_version(handshake.version);
    deframer.push(&rx.recv().unwrap());
    let Some(MonitorRecord::Frame {
        bus, frame: got, ..
    }) = deframer.next_record().unwrap()
    else {
        panic!("a frame record")
    };
    assert_eq!(
        bus,
        Bus {
            kind: BusKind::Can,
            channel: 1
        }
    );
    assert_eq!(got, frame);
}
