//! The tester against doip-ecu-sim over real sockets (SRS_diagnostics §2).

use std::time::{Duration, Instant};

use doip_ecu_sim::{Act, EcuConfig, Rule, Sim, SimConfig};
use radeau_doip::core::Outcome;
use radeau_doip::runner::{next_request_id, ConnectSpec, Connection};
use radeau_doip::{TargetConfig, TesterConfig, Timings, UdsSubmit};

fn act() -> Act {
    serde_json::from_str("{}").unwrap()
}

fn rule(prefix: &str, actions: Vec<Act>) -> Rule {
    Rule {
        prefix: prefix.into(),
        times: None,
        actions,
    }
}

fn sim_with(ecus: Vec<EcuConfig>, f: impl FnOnce(&mut SimConfig)) -> Sim {
    let mut cfg = SimConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        ecus,
        ..SimConfig::default()
    };
    f(&mut cfg);
    Sim::start(cfg, false).unwrap()
}

fn ecu(address: u16, rules: Vec<Rule>) -> EcuConfig {
    EcuConfig {
        address,
        name: format!("ECU_{address:04X}"),
        rules,
        ..EcuConfig::default()
    }
}

fn tester(sim: &Sim, targets: &[u16]) -> Connection {
    let config = TesterConfig {
        targets: targets
            .iter()
            .map(|a| TargetConfig {
                name: None,
                address: *a,
                p2_ms: None,
                p2_star_ms: None,
            })
            .collect(),
        reconnect: false,
        ..TesterConfig::default()
    };
    Connection::spawn(
        "test",
        ConnectSpec {
            entity: sim.addr(),
            local_ip: None,
            config,
        },
    )
    .unwrap()
}

fn open(conn: &Connection) -> String {
    conn.exec(radeau_doip::Tester::open).unwrap().unwrap();
    let snap = conn.wait_settled(Duration::from_secs(15)).unwrap();
    snap.status.state.to_string()
}

fn request(conn: &Connection, uds: &[u8], target: Option<u16>) -> radeau_doip::RequestRecord {
    request_with(
        conn,
        UdsSubmit {
            payload: uds.to_vec(),
            target,
            ..UdsSubmit::default()
        },
    )
}

fn request_with(conn: &Connection, s: UdsSubmit) -> radeau_doip::RequestRecord {
    let id = next_request_id();
    conn.exec(move |t, now| t.submit(id, s, now))
        .unwrap()
        .unwrap();
    conn.wait_request(id, Duration::from_secs(30)).unwrap()
}

#[test]
// DG-001, DG-002
fn dg_001_dg_002_connect_activate_and_read_vin() {
    let sim = sim_with(vec![ecu(0x1001, vec![])], |_| {});
    let conn = tester(&sim, &[0x1001]);
    assert_eq!(open(&conn), "active");
    let r = request(&conn, &[0x22, 0xF1, 0x90], None);
    assert_eq!(r.outcome, Some(Outcome::Positive));
    assert_eq!(
        r.responses[0].hex,
        format!("62F190{}", radeau_doip::codec::hex(b"RADEAUSIM00000001"))
    );
    assert!(r.ack.is_some());
    assert!(r.latency_ms.unwrap() < 50.0, "{:?}", r.latency_ms);
    let snap = conn.snapshot().unwrap();
    assert_eq!(snap.status.entity_address.as_deref(), Some("0x1000"));
    assert!(snap.peer_addr.is_some());
}

#[test]
// DG-001
fn dg_001_closed_port_is_refused_by_name() {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let conn = Connection::spawn(
        "refused",
        ConnectSpec {
            entity: format!("127.0.0.1:{port}").parse().unwrap(),
            local_ip: None,
            config: TesterConfig {
                targets: vec![TargetConfig {
                    name: None,
                    address: 0x1001,
                    p2_ms: None,
                    p2_star_ms: None,
                }],
                reconnect: false,
                // Windows retries a refused connect for about 2 s before it says so.
                timings: Timings {
                    connect_ms: 10_000,
                    ..Timings::default()
                },
                ..TesterConfig::default()
            },
        },
    )
    .unwrap();
    assert_eq!(open(&conn), "failed");
    let err = conn.snapshot().unwrap().status.last_error.unwrap();
    assert!(err.to_lowercase().contains("refused"), "{err}");
}

#[test]
// DG-003
fn dg_003_refusal_codes_and_retry() {
    let sim = sim_with(vec![ecu(0x1001, vec![])], |c| {
        c.routing.codes = vec![0x03, 0x03];
    });
    let conn = tester(&sim, &[0x1001]);
    let started = Instant::now();
    assert_eq!(open(&conn), "active");
    assert_eq!(conn.snapshot().unwrap().status.connect_attempts, 3);
    assert!(started.elapsed() >= Duration::from_millis(400));
    drop(conn);
    for code in [0x00u8, 0x04, 0x06, 0x07] {
        sim.set_routing_codes(&[code]);
        let conn = tester(&sim, &[0x1001]);
        assert_eq!(open(&conn), "failed", "code {code:#x}");
        let err = conn.snapshot().unwrap().status.last_error.unwrap();
        assert!(
            err.contains(radeau_doip::names::routing_code_name(code)),
            "{err}"
        );
    }
}

#[test]
// DG-002
fn dg_002_confirmation_required() {
    let sim = sim_with(vec![ecu(0x1001, vec![])], |c| c.routing.confirm = true);
    let conn = tester(&sim, &[0x1001]);
    assert_eq!(open(&conn), "active");
    assert_eq!(conn.snapshot().unwrap().status.routing_code, Some(0x10));
}

#[test]
// DG-013
fn dg_013_three_pending_then_positive_and_each_nrc() {
    let mut pend = act();
    pend.pending = Some(3);
    pend.every_ms = Some(100);
    let mut pos = act();
    pos.respond = Some("7101FF0000".into());
    let mut neg = act();
    neg.nrc = Some(0x33);
    let sim = sim_with(
        vec![ecu(
            0x1001,
            vec![rule("3101FF00", vec![pend, pos]), rule("2701", vec![neg])],
        )],
        |_| {},
    );
    let conn = tester(&sim, &[0x1001]);
    assert_eq!(open(&conn), "active");
    let r = request(&conn, &[0x31, 0x01, 0xFF, 0x00], None);
    assert_eq!(r.outcome, Some(Outcome::Positive));
    assert_eq!(r.pending.len(), 3);
    assert!(r.latency_ms.unwrap() >= 300.0);
    let r = request(&conn, &[0x27, 0x01], None);
    assert_eq!(r.outcome, Some(Outcome::Negative));
    assert_eq!(r.responses[0].nrc_name, Some("securityAccessDenied"));
}

#[test]
// DG-014
fn dg_014_answers_just_inside_and_just_outside_p2() {
    let mut early = act();
    early.delay_ms = Some(90);
    early.auto = Some(true);
    let mut late = act();
    late.delay_ms = Some(110);
    late.auto = Some(true);
    let sim = sim_with(
        vec![ecu(
            0x1001,
            vec![rule("22F190", vec![early]), rule("22F18C", vec![late])],
        )],
        |c| {
            let _ = c.ecus[0].dids.insert("F18C".into(), "0102".into());
        },
    );
    let conn = tester(&sim, &[0x1001]);
    assert_eq!(open(&conn), "active");
    let s = |uds: &[u8]| UdsSubmit {
        payload: uds.to_vec(),
        p2_ms: Some(100),
        ..UdsSubmit::default()
    };
    let r = request_with(&conn, s(&[0x22, 0xF1, 0x90]));
    assert!(!r.p2_exceeded, "{r:?}");
    let r = request_with(&conn, s(&[0x22, 0xF1, 0x8C]));
    assert!(r.p2_exceeded);
    assert_eq!(r.outcome, Some(Outcome::Positive));
    let by = r.p2_exceeded_by_ms.unwrap();
    assert!((5.0..40.0).contains(&by), "{by}");
}

#[test]
// DG-012
fn dg_012_each_nack_code_by_name() {
    for code in [0x03u8, 0x04, 0x05, 0x06, 0x07, 0x08] {
        let mut n = act();
        n.nack = Some(code);
        let sim = sim_with(vec![ecu(0x1001, vec![rule("22", vec![n])])], |_| {});
        let conn = tester(&sim, &[0x1001]);
        assert_eq!(open(&conn), "active");
        let r = request(&conn, &[0x22, 0xF1, 0x90], None);
        assert_eq!(r.outcome, Some(Outcome::Nack));
        assert_eq!(
            r.nack.unwrap().name,
            radeau_doip::names::diag_nack_name(code)
        );
    }
}

#[test]
// DG-012
fn dg_012_withheld_ack_loses_the_connection() {
    let mut n = act();
    n.no_ack = Some(true);
    let sim = sim_with(vec![ecu(0x1001, vec![rule("22", vec![n])])], |_| {});
    let conn = tester(&sim, &[0x1001]);
    conn.exec(|t, now| {
        let _ = now;
        let _ = t;
    })
    .unwrap();
    assert_eq!(open(&conn), "active");
    let r = request_with(
        &conn,
        UdsSubmit {
            payload: vec![0x22, 0xF1, 0x90],
            ..UdsSubmit::default()
        },
    );
    assert_eq!(r.outcome, Some(Outcome::ConnectionLost));
    assert!(r.reason.unwrap().contains("no diagnostic acknowledgement"));
}

#[test]
// DG-005
fn dg_005_alive_check_answered_within_5_ms() {
    let sim = sim_with(vec![ecu(0x1001, vec![])], |_| {});
    let conn = tester(&sim, &[0x1001]);
    assert_eq!(open(&conn), "active");
    for _ in 0..20 {
        sim.alive_check_all();
        std::thread::sleep(Duration::from_millis(20));
    }
    let log = sim.log();
    let mut gaps = Vec::new();
    let mut sent = None;
    for e in &log {
        if e.kind == "aliveCheckRequest" {
            sent = Some(e.mono_ns);
        }
        if e.kind == "aliveCheckResponse" {
            gaps.push((e.mono_ns - sent.unwrap()) as f64 / 1e6);
        }
    }
    assert_eq!(gaps.len(), 20);
    let worst = gaps.iter().copied().fold(0.0, f64::max);
    assert!(worst < 5.0, "worst alive-check answer {worst} ms");
    assert_eq!(
        conn.snapshot().unwrap().status.writes.alive_check_response,
        20
    );
}

#[test]
// DG-010
fn dg_010_two_ecus_answer_interleaved_requests() {
    let mut slow = act();
    slow.delay_ms = Some(300);
    slow.auto = Some(true);
    let sim = sim_with(
        vec![
            ecu(0x1001, vec![rule("22F190", vec![slow])]),
            ecu(0x1002, vec![]),
        ],
        |_| {},
    );
    let conn = tester(&sim, &[0x1001, 0x1002]);
    assert_eq!(open(&conn), "active");
    let a = next_request_id();
    let b = next_request_id();
    conn.exec(move |t, now| {
        t.submit(
            a,
            UdsSubmit {
                payload: vec![0x22, 0xF1, 0x90],
                target: Some(0x1001),
                ..UdsSubmit::default()
            },
            now,
        )
        .unwrap();
        t.submit(
            b,
            UdsSubmit {
                payload: vec![0x22, 0xF1, 0x90],
                target: Some(0x1002),
                ..UdsSubmit::default()
            },
            now,
        )
        .unwrap();
    })
    .unwrap();
    let rb = conn.wait_request(b, Duration::from_secs(5)).unwrap();
    let ra = conn.wait_request(a, Duration::from_secs(5)).unwrap();
    assert_eq!(rb.outcome, Some(Outcome::Positive));
    assert_eq!(ra.outcome, Some(Outcome::Positive));
    assert!(rb.latency_ms.unwrap() < 100.0);
    assert!(ra.latency_ms.unwrap() >= 300.0);
}

#[test]
// DG-019
fn dg_019_functional_two_responders_one_pending() {
    let mut pend = act();
    pend.pending = Some(1);
    pend.every_ms = Some(1500);
    let mut fin = act();
    fin.respond = Some("62F19042".into());
    let sim = sim_with(
        vec![
            ecu(0x1001, vec![]),
            ecu(0x1002, vec![rule("22F190", vec![pend, fin])]),
        ],
        |_| {},
    );
    let conn = tester(&sim, &[0x1001, 0x1002]);
    assert_eq!(open(&conn), "active");
    let r = request_with(
        &conn,
        UdsSubmit {
            payload: vec![0x22, 0xF1, 0x90],
            functional: true,
            ..UdsSubmit::default()
        },
    );
    assert_eq!(r.outcome, Some(Outcome::Positive));
    assert_eq!(r.responses.len(), 2);
    assert_eq!(r.pending.len(), 1);
    assert!(r.latency_ms.unwrap() >= 1500.0);
}

#[test]
// DG-004
fn dg_004_entity_header_nack_and_bad_header_close() {
    let mut raw = act();
    raw.send_raw = Some("02FD00000000000104".into());
    let sim = sim_with(vec![ecu(0x1001, vec![rule("3E00", vec![raw])])], |_| {});
    let conn = tester(&sim, &[0x1001]);
    assert_eq!(open(&conn), "active");
    let r = request(&conn, &[0x3E, 0x00], None);
    assert_eq!(r.outcome, Some(Outcome::ConnectionLost));
    assert!(r.reason.unwrap().contains("invalidPayloadLength"));
}

#[test]
// DG-017, DG-025 (raw-frame authentication; the TesterPresent hold lands with v0.1.33)
fn dg_017_four_kib_certificate_and_dummy_authentication() {
    let sim = sim_with(vec![ecu(0x1001, vec![])], |_| {});
    let conn = tester(&sim, &[0x1001]);
    assert_eq!(open(&conn), "active");
    let mut cert = vec![0x29, 0x01, 0x00, 0x10, 0x00];
    cert.extend(std::iter::repeat_n(0xC3, 4096));
    cert.extend_from_slice(&[0x00, 0x00]);
    let r = request(&conn, &cert, None);
    assert_eq!(r.outcome, Some(Outcome::Positive), "{r:?}");
    assert_eq!(r.request.len, 4096 + 7);
    let resp = radeau_doip::codec::parse_hex(&r.responses[0].hex).unwrap();
    let challenge = &resp[5..21];
    let mut proof = vec![0x29, 0x03, 0x00, 0x10];
    proof.extend(challenge.iter().map(|b| b ^ 0xA5));
    proof.extend_from_slice(&[0x00, 0x00]);
    let r = request(&conn, &proof, None);
    assert_eq!(r.responses[0].hex, "69031200 00".replace(' ', ""));
}

#[test]
// DG-006
fn dg_006_discover_lists_the_announcement() {
    let sim = sim_with(vec![ecu(0x1001, vec![])], |_| {});
    let found =
        radeau_doip::discover::discover(sim.addr(), None, Duration::from_millis(500)).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].vin, "RADEAUSIM00000001");
    assert_eq!(found[0].logical_address, "0x1000");
    assert_eq!(found[0].eid, "02AABBCCDD01");
}

// ---------------------------------------------------------------- v0.1.33

use doip_ecu_sim::{ResetSpec, TcpOnReset};
use radeau_doip::runner::now;
use radeau_doip::TesterPresentSpec;

fn tester_cfg(sim: &Sim, targets: &[u16], f: impl FnOnce(&mut TesterConfig)) -> Connection {
    let mut config = TesterConfig {
        targets: targets
            .iter()
            .map(|a| TargetConfig {
                name: None,
                address: *a,
                p2_ms: None,
                p2_star_ms: None,
            })
            .collect(),
        ..TesterConfig::default()
    };
    f(&mut config);
    Connection::spawn(
        "supervise",
        ConnectSpec {
            entity: sim.addr(),
            local_ip: None,
            config,
        },
    )
    .unwrap()
}

fn tp_on(conn: &Connection, functional: bool, period_ms: u64) {
    conn.exec(move |t, now| {
        t.set_tester_present(
            TesterPresentSpec {
                enabled: true,
                period_ms,
                functional,
                target: None,
                suppress_response: true,
            },
            now,
        )
    })
    .unwrap()
    .unwrap();
}

/// Mono ns at which the off call returned.
fn tp_off(conn: &Connection) -> u64 {
    conn.exec(|t, now| t.set_tester_present(TesterPresentSpec::default(), now))
        .unwrap()
        .unwrap();
    now().mono_ns
}

fn tp_frames(sim: &Sim) -> Vec<u64> {
    sim.log()
        .iter()
        .filter(|e| e.dir == "rx" && e.kind == "diagnostic" && e.hex.ends_with("3E80"))
        .map(|e| e.mono_ns)
        .collect()
}

fn wait_for(
    conn: &Connection,
    secs: u64,
    f: impl Fn(&radeau_doip::runner::Snapshot) -> bool,
) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if conn.snapshot().is_some_and(|s| f(&s)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

fn events_of(conn: &Connection, kind: &str) -> Vec<radeau_doip::Event> {
    conn.with_events(|ev| ev.iter().filter(|e| e.kind == kind).cloned().collect())
        .unwrap()
}

#[test]
// DG-020, DG-024
fn dg_020_functional_cadence_holds_while_requests_flow_to_another_ecu() {
    let sim = sim_with(vec![ecu(0x1001, vec![]), ecu(0x1002, vec![])], |_| {});
    let conn = tester_cfg(&sim, &[0x1001, 0x1002], |c| c.reconnect = false);
    assert_eq!(open(&conn), "active");
    tp_on(&conn, true, 500);
    let end = Instant::now() + Duration::from_millis(5200);
    while Instant::now() < end {
        let r = request(&conn, &[0x22, 0xF1, 0x90], Some(0x1002));
        assert_eq!(r.outcome, Some(Outcome::Positive));
    }
    tp_off(&conn);
    let frames = tp_frames(&sim);
    assert!(frames.len() >= 10, "{}", frames.len());
    for w in frames.windows(2) {
        let gap_ms = (w[1] - w[0]) as f64 / 1e6;
        assert!((gap_ms - 500.0).abs() <= 5.0, "gap {gap_ms} ms");
    }
    let st = conn.snapshot().unwrap().status.tester_present;
    assert!(st.is_none(), "off");
}

#[test]
// DG-021
fn dg_021_no_tester_present_after_an_off_reply_over_10000_toggles() {
    let sim = sim_with(vec![ecu(0x1001, vec![])], |_| {});
    let conn = tester_cfg(&sim, &[0x1001], |c| c.reconnect = false);
    assert_eq!(open(&conn), "active");
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut offs = Vec::with_capacity(10_000);
    let mut ons = Vec::with_capacity(10_000);
    let mut written: Vec<u64> = Vec::new();
    let mut cursor = 0;
    let mut collect = |written: &mut Vec<u64>| loop {
        let (batch, _) = conn.events_after(cursor, 2000);
        if batch.is_empty() {
            return;
        }
        for e in &batch {
            cursor = e.seq;
            if e.kind == "tx" && e.hex.as_deref().is_some_and(|h| h.ends_with("3E80")) {
                written.push(e.t.mono_ns);
            }
        }
    };
    for i in 0..10_000 {
        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        ons.push(now().mono_ns);
        tp_on(&conn, true, 100);
        // Random phase: 0..300 µs, so offs land before, during and after sends.
        std::thread::sleep(Duration::from_micros((x >> 33) % 300));
        offs.push(tp_off(&conn));
        if i % 500 == 499 {
            collect(&mut written); // the log keeps the last 20000 events
        }
    }
    std::thread::sleep(Duration::from_millis(200));
    collect(&mut written);
    // Every TesterPresent the tester stamped as written lies inside an on
    // window: after an on call, before that window's off reply.
    let mut late = 0;
    for t in &written {
        let i = ons.partition_point(|on| on <= t);
        assert!(i > 0);
        if *t > offs[i - 1] {
            late += 1;
        }
    }
    assert_eq!(late, 0, "TesterPresent stamped after an off reply");
    let st = conn.snapshot().unwrap().status;
    assert_eq!(st.state, "active");
    // What the sim received is what the tester wrote, minus none dropped.
    let dropped = events_of(&conn, "writeDropped").len();
    assert_eq!(tp_frames(&sim).len() as u64, st.writes.tester_present);
    // A dropped one has a tx entry but never reached the socket.
    assert_eq!((written.len() - dropped) as u64, st.writes.tester_present);
    eprintln!(
        "10000 toggles: {} TesterPresent written, {dropped} dropped before the socket",
        st.writes.tester_present
    );
}

#[test]
// DG-022, DG-023
fn dg_022_dg_023_silent_connection_writes_only_alive_answers_then_idle_close() {
    let sim = sim_with(vec![ecu(0x1001, vec![])], |c| {
        c.alive_check_every_ms = Some(500);
        c.idle_close_ms = 3000;
    });
    let conn = tester_cfg(&sim, &[0x1001], |c| {
        c.silent = true;
        c.reconnect = true;
        c.timings.entity_idle_ms = 3000;
    });
    assert_eq!(open(&conn), "active");
    std::thread::sleep(Duration::from_millis(2500));
    let w = conn.snapshot().unwrap().status.writes;
    assert!(w.alive_check_response >= 4);
    assert_eq!(w.diagnostic + w.tester_present + w.probe, 0);
    assert_eq!(w.routing_activation, 1);
    // The sim's alive checks stop: the entity's idle timer closes us.
    sim.update(|c| c.alive_check_every_ms = None);
    assert!(wait_for(&conn, 8, |s| s.status.state == "idle"));
    assert_eq!(events_of(&conn, "idleClosedByEntity").len(), 1);
    std::thread::sleep(Duration::from_millis(1000));
    let st = conn.snapshot().unwrap().status;
    assert_eq!(st.state, "idle");
    assert_eq!(st.writes.routing_activation, 1, "never reconnected");
    let rx: Vec<_> = sim
        .log()
        .into_iter()
        .filter(|e| e.dir == "rx")
        .map(|e| e.kind)
        .collect();
    assert!(rx
        .iter()
        .all(|k| k == "routingActivationRequest" || k == "aliveCheckResponse"));
}

#[test]
// DG-026, DG-027
fn dg_027_rst_and_half_open_reconnect() {
    let sim = sim_with(vec![ecu(0x1001, vec![])], |_| {});
    let conn = tester_cfg(&sim, &[0x1001], |c| c.timings.ack_ms = 300);
    assert_eq!(open(&conn), "active");
    sim.close_all(true);
    assert!(wait_for(&conn, 5, |s| s.status.connect_attempts >= 2
        && s.status.state == "active"));
    let lost = events_of(&conn, "connectionLost");
    assert!(
        lost[0].detail["reason"].as_str().unwrap().contains("RST"),
        "{lost:?}"
    );
    // Half-open: the entity goes quiet without a RST. Functional
    // TesterPresent finds out within periodMs + ackMs.
    tp_on(&conn, true, 500);
    std::thread::sleep(Duration::from_millis(600));
    let t0 = Instant::now();
    sim.half_open_all();
    assert!(wait_for(&conn, 5, |s| s
        .status
        .last_error
        .as_deref()
        .is_some_and(|e| e.contains("acknowledgement"))));
    assert!(
        t0.elapsed() < Duration::from_millis(500 + 300 + 100),
        "{:?}",
        t0.elapsed()
    );
    // The old registration is freed by the sim's alive check (2 s), then we are back.
    assert!(wait_for(&conn, 8, |s| s.status.state == "active"
        && s.status.connect_attempts >= 3));
    let r = request(&conn, &[0x22, 0xF1, 0x90], None);
    assert_eq!(r.outcome, Some(Outcome::Positive));
}

#[test]
// DG-027, DG-030, DG-031, DG-033
fn dg_031_entity_reboot_3_s_reconnects_and_reports_recovery() {
    let mut e = ecu(0x1001, vec![]);
    e.reset = ResetSpec {
        down_ms: 3000,
        tcp: TcpOnReset::Drop,
    };
    let sim = sim_with(vec![e], |_| {});
    let conn = tester_cfg(&sim, &[0x1001], |_| {});
    assert_eq!(open(&conn), "active");
    let r = request(&conn, &[0x11, 0x01], None);
    assert_eq!(r.outcome, Some(Outcome::Positive));
    assert!(wait_for(&conn, 10, |s| !s.status.last_recovery.is_empty()));
    let st = conn.snapshot().unwrap().status;
    let rep = &st.last_recovery["0x1001"];
    assert_eq!(rep.outcome, "recovered");
    assert!(rep.after_ecu_reset);
    let total = rep.reset_to_first_positive_ms.unwrap();
    assert!(
        (3000.0..3000.0 + 2.0 * rep.resolution_ms as f64 + 200.0).contains(&total),
        "{total}"
    );
    let names: Vec<&str> = rep.anchors.iter().map(|a| a.name).collect();
    for n in [
        "resetTx",
        "resetRx",
        "tcpDown",
        "tcpUp",
        "routingActive",
        "firstPositive",
    ] {
        assert!(names.contains(&n), "{names:?}");
    }
    assert!(rep.connect_attempts >= 5, "{}", rep.connect_attempts);
    let reasons: Vec<String> = events_of(&conn, "sessionLost")
        .iter()
        .map(|e| e.detail["reason"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(reasons, vec!["ecuReset", "newConnection"]);
    let lost = events_of(&conn, "connectionLost");
    assert_eq!(lost[0].detail["afterEcuReset"], true);
}

#[test]
// DG-030, DG-031
fn dg_030_ecu_behind_gateway_resets_with_tcp_up_then_busy_for_1_s() {
    let mut e = ecu(0x1001, vec![]);
    e.reset = ResetSpec {
        down_ms: 800,
        tcp: TcpOnReset::Keep,
    };
    e.boot_busy_ms = 1000;
    e.boot_nrc = 0x22;
    let sim = sim_with(vec![e], |_| {});
    let conn = tester_cfg(&sim, &[0x1001], |_| {});
    assert_eq!(open(&conn), "active");
    let r = request(&conn, &[0x11, 0x01], None);
    assert_eq!(r.outcome, Some(Outcome::Positive));
    assert!(wait_for(&conn, 10, |s| !s.status.last_recovery.is_empty()));
    let st = conn.snapshot().unwrap().status;
    let rep = &st.last_recovery["0x1001"];
    assert_eq!(rep.outcome, "recovered");
    assert!(!rep.after_ecu_reset);
    assert_eq!(st.connect_attempts, 1, "TCP stayed up");
    assert!(rep.nacks.iter().any(|n| n.code == 0x06), "{:?}", rep.nacks);
    assert!(rep.nrcs.iter().any(|n| n.code == 0x22), "{:?}", rep.nrcs);
    let total = rep.reset_to_first_positive_ms.unwrap();
    assert!(
        (1800.0..1800.0 + 2.0 * rep.resolution_ms as f64 + 100.0).contains(&total),
        "{total}"
    );
}

#[test]
// DG-025
fn dg_025_tester_present_holds_the_authenticated_session_across_a_pause() {
    let sim = sim_with(vec![ecu(0x1001, vec![])], |c| c.s3_ms = 1500);
    let conn = tester_cfg(&sim, &[0x1001], |c| c.reconnect = false);
    assert_eq!(open(&conn), "active");
    let auth = |pause_ms: u64| {
        assert_eq!(
            request(&conn, &[0x10, 0x03], None).outcome,
            Some(Outcome::Positive)
        );
        let mut cert = vec![0x29, 0x01, 0x00, 0x10, 0x00];
        cert.extend(std::iter::repeat_n(0xC3, 64));
        cert.extend_from_slice(&[0x00, 0x00]);
        let r = request(&conn, &cert, None);
        let resp = radeau_doip::codec::parse_hex(&r.responses[0].hex).unwrap();
        let challenge = resp[5..21].to_vec();
        std::thread::sleep(Duration::from_millis(pause_ms));
        let mut proof = vec![0x29, 0x03, 0x00, 0x10];
        proof.extend(challenge.iter().map(|b| b ^ 0xA5));
        proof.extend_from_slice(&[0x00, 0x00]);
        request(&conn, &proof, None)
    };
    tp_on(&conn, true, 500);
    let held = auth(4000);
    assert_eq!(held.outcome, Some(Outcome::Positive), "{held:?}");
    tp_off(&conn);
    let lost = auth(4000);
    assert_eq!(lost.outcome, Some(Outcome::Negative), "{lost:?}");
}

/// The simulator script for SRS_diagnostics DG-055..057
/// (fixtures/doip-sim/uds-decoding.json), on a free port.
fn uds_decoding_sim() -> Sim {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/doip-sim/uds-decoding.json");
    let mut cfg: SimConfig = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    cfg.listen = "127.0.0.1:0".parse().unwrap();
    Sim::start(cfg, false).unwrap()
}

#[test]
// DG-056
fn dg_056_simulator_runs_a_64_block_download() {
    let sim = uds_decoding_sim();
    let conn = tester(&sim, &[0x1A01]);
    assert_eq!(open(&conn), "active");
    // 64 blocks of 256 bytes to 0x00080000.
    let r = request(
        &conn,
        &[0x34, 0x00, 0x44, 0, 8, 0, 0, 0, 0, 0x40, 0x00],
        None,
    );
    assert_eq!(r.responses[0].hex, "74200102");
    for i in 1..=64u8 {
        let mut b = vec![0x36, i];
        b.extend(std::iter::repeat_n(i, 256));
        let r = request(&conn, &b, None);
        assert_eq!(r.responses[0].hex, format!("76{i:02X}"));
    }
    let r = request(&conn, &[0x37], None);
    assert_eq!(r.outcome, Some(Outcome::Positive));
    assert_eq!(r.responses[0].hex, "77");
    // A wrong counter is refused, an exit without a transfer too.
    request(&conn, &[0x34, 0x00, 0x11, 0x10, 0x02], None);
    let r = request(&conn, &[0x36, 0x02, 0xAA], None);
    assert_eq!(r.responses[0].hex, "7F3673");
    let r = request(&conn, &[0x36, 0x01, 0xAA, 0xBB], None);
    assert_eq!(r.responses[0].hex, "7601");
    assert_eq!(request(&conn, &[0x37], None).responses[0].hex, "77");
    assert_eq!(request(&conn, &[0x37], None).responses[0].hex, "7F3724");
}

#[test]
// DG-055, DG-057
fn dg_055_dg_057_simulator_answers_multi_did_and_three_dtcs() {
    let sim = uds_decoding_sim();
    let conn = tester(&sim, &[0x1A01]);
    assert_eq!(open(&conn), "active");
    let r = request(&conn, &[0x22, 0xF1, 0x90, 0xF1, 0x8C], None);
    assert_eq!(
        r.responses[0].hex,
        format!(
            "62F190{}F18C534E2D3030343200",
            radeau_doip::codec::hex(b"RADEAUSIM00000001")
        )
    );
    let r = request(&conn, &[0x19, 0x02, 0xFF], None);
    assert_eq!(r.responses[0].hex, "5902FF012345095210002FC1008704");
}
