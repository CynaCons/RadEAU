//! The tester against doip-ecu-sim over real sockets (SRS_diagnostics §2).

use std::time::{Duration, Instant};

use doip_ecu_sim::{Act, EcuConfig, Rule, Sim, SimConfig};
use radeau_doip::core::Outcome;
use radeau_doip::runner::{next_request_id, ConnectSpec, Connection};
use radeau_doip::{TargetConfig, TesterConfig, UdsSubmit};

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
