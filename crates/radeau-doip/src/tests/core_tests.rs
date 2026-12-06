//! Fake-clock tests of the tester core (DG-001..019, DG-026..029).

use super::*;
use crate::codec::{self as c};
use crate::config::{TargetConfig, TesterConfig};

const TESTER: u16 = 0x0E80;
const A: u16 = 0x1001;
const B: u16 = 0x1002;
const ENTITY: u16 = 0x1000;

fn at(ms: u64) -> Stamp {
    Stamp {
        mono_ns: ms * MS,
        epoch_ns: 1_700_000_000_000_000_000 + ms * MS,
    }
}

struct H {
    t: Tester,
    ms: u64,
    sent: Vec<(WriteKind, Vec<u8>)>,
    /// The ms of each entry of `sent`.
    sent_at: Vec<u64>,
    closes: Vec<bool>,
    connects: usize,
}

impl H {
    fn new(cfg: TesterConfig) -> Self {
        Self {
            t: Tester::new(cfg),
            ms: 0,
            sent: Vec::new(),
            sent_at: Vec::new(),
            closes: Vec::new(),
            connects: 0,
        }
    }

    fn cfg() -> TesterConfig {
        TesterConfig {
            targets: vec![
                TargetConfig {
                    name: Some("A".into()),
                    address: A,
                    p2_ms: None,
                    p2_star_ms: None,
                },
                TargetConfig {
                    name: Some("B".into()),
                    address: B,
                    p2_ms: Some(50),
                    p2_star_ms: Some(2000),
                },
            ],
            reconnect: false,
            ..TesterConfig::default()
        }
    }

    fn now(&self) -> Stamp {
        at(self.ms)
    }

    /// Runs the actions as the runner would: writes complete at once.
    fn flush(&mut self) {
        loop {
            let actions = self.t.take_actions();
            if actions.is_empty() {
                return;
            }
            for a in actions {
                match a {
                    Action::Write { seq, kind, bytes } => {
                        self.t.on_written(seq, at(self.ms));
                        self.sent.push((kind, bytes));
                        self.sent_at.push(self.ms);
                    }
                    Action::Connect => self.connects += 1,
                    Action::Close { hard } => self.closes.push(hard),
                    Action::Abort | Action::Drop { .. } => {}
                }
            }
        }
    }

    fn advance(&mut self, ms: u64) {
        let end = self.ms + ms;
        let mut same = 0;
        loop {
            let next = self.t.next_deadline().map(|d| d.div_ceil(MS));
            match next {
                Some(d) if d <= end => {
                    // A deadline already passed is due now.
                    self.ms = self.ms.max(d);
                    self.t.on_timer(at(self.ms));
                    self.flush();
                    if self.t.next_deadline().map(|n| n.div_ceil(MS)) == Some(d) {
                        same += 1;
                        if same >= 3 {
                            // Deadline not consumed at this ms; move on.
                            self.ms += 1;
                            same = 0;
                        }
                    } else {
                        same = 0;
                    }
                    if self.ms > end {
                        break;
                    }
                }
                _ => break,
            }
        }
        self.ms = self.ms.max(end);
        self.t.on_timer(at(self.ms));
        self.flush();
    }

    fn rx(&mut self, bytes: &[u8]) {
        self.t.on_rx(at(self.ms), bytes);
        self.flush();
    }

    fn routing(&mut self, code: u8) {
        let mut b = TESTER.to_be_bytes().to_vec();
        b.extend_from_slice(&ENTITY.to_be_bytes());
        b.push(code);
        b.extend_from_slice(&[0; 4]);
        self.rx(&c::message(3, c::PT_ROUTING_ACTIVATION_RESPONSE, &b));
    }

    fn active() -> Self {
        let mut h = Self::new(Self::cfg());
        h.t.open(h.now()).unwrap();
        h.flush();
        h.t.on_connected(h.now());
        h.flush();
        h.routing(0x10);
        assert_eq!(h.t.state(), "active");
        h.sent.clear();
        h.sent_at.clear();
        h
    }

    fn ack(&mut self, from: u16) {
        let mut b = from.to_be_bytes().to_vec();
        b.extend_from_slice(&TESTER.to_be_bytes());
        b.push(0);
        self.rx(&c::message(3, c::PT_DIAGNOSTIC_ACK, &b));
    }

    fn nack(&mut self, from: u16, code: u8) {
        let mut b = from.to_be_bytes().to_vec();
        b.extend_from_slice(&TESTER.to_be_bytes());
        b.push(code);
        self.rx(&c::message(3, c::PT_DIAGNOSTIC_NACK, &b));
    }

    fn uds(&mut self, from: u16, uds: &[u8]) {
        self.rx(&c::diagnostic(3, from, TESTER, uds));
    }

    fn submit(&mut self, id: ReqId, payload: &[u8], target: Option<u16>) {
        self.t
            .submit(
                id,
                UdsSubmit {
                    payload: payload.to_vec(),
                    target,
                    ..UdsSubmit::default()
                },
                at(self.ms),
            )
            .unwrap();
        self.flush();
    }

    fn rec(&mut self, id: ReqId) -> RequestRecord {
        for r in self.t.take_changed() {
            RECS.with(|m| m.borrow_mut().insert(r.id, r));
        }
        RECS.with(|m| m.borrow().get(&id).cloned()).expect("record")
    }
}

thread_local! {
    static RECS: std::cell::RefCell<HashMap<ReqId, RequestRecord>> = std::cell::RefCell::new(HashMap::new());
}

#[test]
// DG-002
fn dg_002_open_sends_routing_activation_and_waits_for_0x10() {
    let mut h = H::new(H::cfg());
    h.t.open(h.now()).unwrap();
    h.flush();
    assert_eq!(h.connects, 1);
    h.ms = 3;
    h.t.on_connected(h.now());
    h.flush();
    assert_eq!(h.sent[0].0, WriteKind::RoutingActivation);
    assert_eq!(
        h.sent[0].1,
        c::routing_activation_request(3, TESTER, 0, None)
    );
    assert_eq!(h.t.state(), "activating");
    h.routing(0x10);
    assert_eq!(h.t.state(), "active");
    let s = h.t.status(h.now());
    assert_eq!(s.entity_address.as_deref(), Some("0x1000"));
    assert_eq!(s.routing_code_name, Some("routingSuccessfullyActivated"));
}

#[test]
// DG-002
fn dg_002_confirmation_required_waits_for_the_final_answer() {
    let mut h = H::new(H::cfg());
    h.t.open(h.now()).unwrap();
    h.flush();
    h.t.on_connected(h.now());
    h.flush();
    h.advance(100);
    h.routing(0x11);
    assert_eq!(h.t.state(), "activating");
    // Longer than routingResponseMs from the open, but within one more after 0x11.
    h.advance(2950);
    assert_eq!(h.t.state(), "activating");
    h.routing(0x10);
    assert_eq!(h.t.state(), "active");
}

#[test]
// DG-003
fn dg_003_refusals_fail_by_name_and_0x01_0x03_retry() {
    for code in [0x00u8, 0x02, 0x04, 0x05, 0x06, 0x07] {
        let mut h = H::new(H::cfg());
        h.t.open(h.now()).unwrap();
        h.flush();
        h.t.on_connected(h.now());
        h.flush();
        h.routing(code);
        assert_eq!(h.t.state(), "failed", "code {code:#x}");
        let err = h.t.status(h.now()).last_error.unwrap();
        assert!(err.contains(names::routing_code_name(code)), "{err}");
        assert_eq!(h.connects, 1);
    }
    // 0x03: retried every retryMs until routingRetryMs.
    let mut h = H::new(H::cfg());
    h.t.open(h.now()).unwrap();
    h.flush();
    for _ in 0..3 {
        h.t.on_connected(h.now());
        h.flush();
        h.routing(0x03);
        assert_eq!(h.t.state(), "retrying");
        h.advance(200);
        assert_eq!(h.t.state(), "connecting");
    }
    h.t.on_connected(h.now());
    h.flush();
    h.routing(0x10);
    assert_eq!(h.t.state(), "active");
    assert_eq!(h.connects, 4);
    // Gives up at routingRetryMs.
    let mut h = H::new(H::cfg());
    h.t.open(h.now()).unwrap();
    h.flush();
    while h.t.state() != "failed" {
        h.t.on_connected(h.now());
        h.flush();
        h.routing(0x01);
        h.advance(200);
        assert!(h.ms <= 10_200);
    }
    assert!(h.t.status(h.now()).last_error.unwrap().contains("gave up"));
}

#[test]
// DG-001
fn dg_001_connect_timeout_and_refusal() {
    let mut h = H::new(H::cfg());
    h.t.open(h.now()).unwrap();
    h.flush();
    h.advance(1999);
    assert_eq!(h.t.state(), "connecting");
    h.advance(1);
    assert_eq!(h.t.state(), "failed");
    assert!(h
        .t
        .status(h.now())
        .last_error
        .unwrap()
        .contains("timed out after 2000 ms"));

    let mut h = H::new(H::cfg());
    h.t.open(h.now()).unwrap();
    h.flush();
    h.t.on_connect_error(h.now(), "Connection refused (os error 111)");
    assert_eq!(h.t.state(), "failed");
    assert!(h
        .t
        .status(h.now())
        .last_error
        .unwrap()
        .contains("Connection refused"));
}

#[test]
// DG-001
fn dg_001_no_routing_answer_fails_after_routing_response_ms() {
    let mut h = H::new(H::cfg());
    h.t.open(h.now()).unwrap();
    h.flush();
    h.t.on_connected(h.now());
    h.flush();
    h.advance(3000);
    assert_eq!(h.t.state(), "failed");
    assert_eq!(h.closes, vec![true]);
}

#[test]
// DG-005
fn dg_005_alive_check_answered_at_once_even_while_a_request_waits() {
    let mut h = H::active();
    h.submit(1, &[0x31, 0x01, 0xFF, 0x00], None);
    h.ack(A);
    h.uds(A, &[0x7F, 0x31, 0x78]);
    h.sent.clear();
    h.rx(&c::message(3, c::PT_ALIVE_CHECK_REQUEST, &[]));
    assert_eq!(h.sent.len(), 1);
    assert_eq!(h.sent[0].0, WriteKind::AliveCheckResponse);
    assert_eq!(h.sent[0].1, c::alive_check_response(3, TESTER));
    assert_eq!(h.t.status(h.now()).writes.alive_check_response, 1);
}

#[test]
// DG-013
fn dg_013_pending_chain_then_positive() {
    let mut h = H::active();
    h.submit(1, &[0x31, 0x01, 0xFF, 0x00], None);
    assert_eq!(
        h.sent[0].1,
        c::diagnostic(3, TESTER, A, &[0x31, 0x01, 0xFF, 0x00])
    );
    h.advance(2);
    h.ack(A);
    for _ in 0..3 {
        h.advance(900);
        h.uds(A, &[0x7F, 0x31, 0x78]);
    }
    // P2* 5200 from the last 0x78: still waiting at 5100.
    h.advance(5100);
    assert_eq!(h.rec(1).state, "pending");
    h.uds(A, &[0x71, 0x01, 0xFF, 0x00, 0x00]);
    let r = h.rec(1);
    assert_eq!(r.outcome, Some(Outcome::Positive));
    assert_eq!(r.pending.len(), 3);
    assert!(!r.p2_exceeded);
    assert_eq!(r.ack.as_ref().unwrap().latency_ms, 2.0);
    assert_eq!(r.latency_ms, Some(2.0 + 2700.0 + 5100.0));
}

#[test]
// DG-013
fn dg_013_negative_response_names_the_nrc() {
    let mut h = H::active();
    h.submit(1, &[0x22, 0x12, 0x34], None);
    h.ack(A);
    h.uds(A, &[0x7F, 0x22, 0x31]);
    let r = h.rec(1);
    assert_eq!(r.outcome, Some(Outcome::Negative));
    assert_eq!(r.responses[0].nrc_name, Some("requestOutOfRange"));
}

#[test]
// DG-014
fn dg_014_late_answer_measured_not_dropped() {
    let mut h = H::active();
    h.submit(1, &[0x22, 0xF1, 0x90], None);
    h.ack(A);
    h.advance(990);
    h.uds(A, &[0x62, 0xF1, 0x90, 0x41]);
    let r = h.rec(1);
    assert!(!r.p2_exceeded);
    assert_eq!(r.latency_ms, Some(990.0));

    h.submit(2, &[0x22, 0xF1, 0x90], None);
    h.ack(A);
    h.advance(1010);
    assert!(h.rec(2).p2_exceeded);
    assert_eq!(h.rec(2).state, "pending");
    h.advance(500);
    h.uds(A, &[0x62, 0xF1, 0x90, 0x41]);
    let r = h.rec(2);
    assert_eq!(r.outcome, Some(Outcome::Positive));
    assert!(r.p2_exceeded);
    assert_eq!(r.p2_exceeded_by_ms, Some(510.0));
}

#[test]
// DG-014
fn dg_014_answer_after_cancel_is_unsolicited_and_not_credited_to_the_next() {
    let mut h = H::active();
    h.submit(1, &[0x22, 0xF1, 0x90], None);
    h.ack(A);
    h.advance(100);
    h.t.cancel(1, h.now()).unwrap();
    h.flush();
    assert_eq!(h.rec(1).outcome, Some(Outcome::Cancelled));
    h.sent.clear();
    h.submit(2, &[0x22, 0xF1, 0x90], None);
    // Held back: the cancelled request's answer may still come.
    assert_eq!(h.sent.len(), 0);
    h.advance(300);
    h.uds(A, &[0x62, 0xF1, 0x90, 0x41]);
    let events = h.t.take_events();
    assert!(events
        .iter()
        .any(|e| e.kind == "unsolicited" && e.detail["lateAnswerOfEndedRequest"] == true));
    // Now the next one goes out and gets its own answer.
    assert_eq!(h.sent.len(), 1);
    h.ack(A);
    h.advance(20);
    h.uds(A, &[0x62, 0xF1, 0x90, 0x42]);
    let r = h.rec(2);
    assert_eq!(r.responses[0].hex, "62F19042");
    assert_eq!(r.latency_ms, Some(20.0));
}

#[test]
// DG-014
fn dg_014_stale_hold_ends_after_p2_star() {
    let mut h = H::active();
    h.submit(1, &[0x22, 0xF1, 0x90], None);
    h.ack(A);
    h.t.cancel(1, h.now()).unwrap();
    h.flush();
    h.sent.clear();
    h.submit(2, &[0x22, 0xF1, 0x90], None);
    h.advance(5199);
    assert_eq!(h.sent.len(), 0);
    h.advance(1);
    assert_eq!(h.sent.len(), 1);
}

#[test]
// DG-015
fn dg_015_suppress_bit_only_for_sub_function_services() {
    let mut h = H::active();
    h.submit(1, &[0x3E, 0x80], None);
    h.ack(A);
    h.advance(1000);
    let r = h.rec(1);
    assert_eq!(r.outcome, Some(Outcome::NoResponse));
    assert!(r.suppress_positive_response);

    // 0x22 F1 90: bit 7 of byte 2 is data, the answer is awaited.
    h.submit(2, &[0x22, 0xF1, 0x90], None);
    h.ack(A);
    h.advance(1000);
    assert_eq!(h.rec(2).state, "pending");
    h.uds(A, &[0x62, 0xF1, 0x90, 0x41]);
    assert_eq!(h.rec(2).outcome, Some(Outcome::Positive));

    // 0x31 81 + 0x78: the final answer is awaited.
    h.submit(3, &[0x31, 0x81, 0xFF, 0x00], None);
    h.ack(A);
    h.advance(100);
    h.uds(A, &[0x7F, 0x31, 0x78]);
    h.advance(3000);
    assert_eq!(h.rec(3).state, "pending");
    h.uds(A, &[0x71, 0x01, 0xFF, 0x00]);
    assert_eq!(h.rec(3).outcome, Some(Outcome::Positive));
}

#[test]
// DG-010
fn dg_010_one_request_per_target_targets_in_parallel() {
    let mut h = H::active();
    h.submit(1, &[0x22, 0xF1, 0x90], Some(A));
    h.submit(2, &[0x22, 0xF1, 0x8C], Some(A));
    h.submit(3, &[0x22, 0xF1, 0x90], Some(B));
    // A's second waits; B's goes at once.
    let targets: Vec<u16> = h
        .sent
        .iter()
        .map(|(_, b)| u16::from_be_bytes([b[10], b[11]]))
        .collect();
    assert_eq!(targets, vec![A, B]);
    h.ack(A);
    h.ack(B);
    h.uds(B, &[0x62, 0xF1, 0x90, 0x42]);
    assert_eq!(h.rec(3).outcome, Some(Outcome::Positive));
    assert_eq!(h.rec(2).state, "queued");
    h.uds(A, &[0x62, 0xF1, 0x90, 0x41]);
    assert_eq!(h.rec(1).outcome, Some(Outcome::Positive));
    assert_eq!(h.rec(2).state, "pending");
    assert_eq!(h.sent.len(), 3);
    // Per-target P2 from the config: B has 50 ms.
    h.submit(4, &[0x22, 0xF1, 0x90], Some(B));
    h.ack(B);
    h.advance(51);
    assert!(h.rec(4).p2_exceeded);
}

#[test]
// DG-010
fn dg_010_queue_cap() {
    let mut h = H::active();
    for id in 0..=64 {
        h.submit(id, &[0x22, 0xF1, 0x90], None);
    }
    let err =
        h.t.submit(
            99,
            UdsSubmit {
                payload: vec![0x22, 0xF1, 0x90],
                ..UdsSubmit::default()
            },
            h.now(),
        )
        .unwrap_err();
    assert!(err.contains("full"));
}

#[test]
// DG-012
fn dg_012_nack_names_and_missing_ack_loses_the_connection() {
    let mut h = H::active();
    h.submit(1, &[0x22, 0xF1, 0x90], None);
    h.nack(A, 0x06);
    let r = h.rec(1);
    assert_eq!(r.outcome, Some(Outcome::Nack));
    assert_eq!(r.nack.as_ref().unwrap().name, "targetUnreachable");
    assert_eq!(h.t.state(), "active");

    h.submit(2, &[0x22, 0xF1, 0x90], None);
    h.submit(3, &[0x22, 0xF1, 0x8C], None);
    h.advance(1999);
    assert_eq!(h.t.state(), "active");
    h.advance(1);
    assert_eq!(h.t.state(), "failed");
    assert!(h
        .t
        .status(h.now())
        .last_error
        .unwrap()
        .contains("no diagnostic acknowledgement"));
    // DG-028: both end connectionLost; nothing is re-sent.
    assert_eq!(h.rec(2).outcome, Some(Outcome::ConnectionLost));
    assert_eq!(h.rec(3).outcome, Some(Outcome::ConnectionLost));
    assert_eq!(h.closes, vec![true]);
}

#[test]
// DG-004
fn dg_004_closing_nacks() {
    let mut h = H::active();
    h.rx(&c::message(3, c::PT_HEADER_NACK, &[0x01]));
    assert_eq!(h.t.state(), "active");
    h.rx(&c::message(3, c::PT_HEADER_NACK, &[0x04]));
    assert_eq!(h.t.state(), "failed");

    let mut h = H::active();
    h.submit(1, &[0x22, 0xF1, 0x90], None);
    h.nack(A, 0x02);
    assert_eq!(h.t.state(), "failed");

    let mut h = H::active();
    h.rx(&[0x03, 0x03, 0x80, 0x01, 0, 0, 0, 0]);
    assert_eq!(h.t.state(), "failed");
    assert!(h
        .t
        .status(h.now())
        .last_error
        .unwrap()
        .contains("incorrectPatternFormat"));
}

#[test]
// DG-018
fn dg_018_cancel_frees_the_queue_without_sending() {
    let mut h = H::active();
    h.submit(1, &[0x22, 0xF1, 0x90], None);
    h.submit(2, &[0x22, 0xF1, 0x8C], None);
    h.sent.clear();
    h.t.cancel(2, h.now()).unwrap();
    h.flush();
    assert_eq!(h.sent.len(), 0);
    assert_eq!(h.rec(2).outcome, Some(Outcome::Cancelled));
    assert!(h.t.cancel(2, h.now()).is_err());
}

#[test]
// DG-019
fn dg_019_functional_collects_every_responder() {
    let mut h = H::active();
    h.t.submit(
        1,
        UdsSubmit {
            payload: vec![0x22, 0xF1, 0x90],
            functional: true,
            ..UdsSubmit::default()
        },
        h.now(),
    )
    .unwrap();
    h.flush();
    assert_eq!(
        h.sent[0].1,
        c::diagnostic(3, TESTER, 0xE400, &[0x22, 0xF1, 0x90])
    );
    h.ack(0xE400);
    h.advance(10);
    h.uds(A, &[0x62, 0xF1, 0x90, 0x41]);
    h.uds(B, &[0x7F, 0x22, 0x78]);
    h.advance(990);
    // P2 passed, B still pending under its own P2*.
    assert_eq!(h.rec(1).state, "pending");
    h.advance(2000);
    h.uds(B, &[0x62, 0xF1, 0x90, 0x42]);
    h.advance(1);
    let r = h.rec(1);
    assert_eq!(r.outcome, Some(Outcome::Positive));
    assert_eq!(r.responses.len(), 2);
    assert_eq!(r.responses[1].source, "0x1002");
}

#[test]
// DG-019
fn dg_019_functional_without_answers_ends_no_response_at_p2() {
    let mut h = H::active();
    h.t.submit(
        1,
        UdsSubmit {
            payload: vec![0x3E, 0x80],
            functional: true,
            ..UdsSubmit::default()
        },
        h.now(),
    )
    .unwrap();
    h.flush();
    h.ack(0xE400);
    h.advance(1000);
    assert_eq!(h.rec(1).outcome, Some(Outcome::NoResponse));
}

#[test]
fn give_up_ms_ends_with_timeout() {
    let mut h = H::active();
    h.t.submit(
        1,
        UdsSubmit {
            payload: vec![0x22, 0xF1, 0x90],
            give_up_ms: Some(3000),
            ..UdsSubmit::default()
        },
        h.now(),
    )
    .unwrap();
    h.flush();
    h.ack(A);
    h.advance(3000);
    let r = h.rec(1);
    assert_eq!(r.outcome, Some(Outcome::Timeout));
    assert!(r.p2_exceeded);
}

#[test]
// DG-029
fn dg_029_disconnect_never_reconnects() {
    let mut h = H::new(TesterConfig {
        reconnect: true,
        ..H::cfg()
    });
    h.t.open(h.now()).unwrap();
    h.flush();
    h.t.on_connected(h.now());
    h.flush();
    h.routing(0x10);
    h.t.disconnect(h.now());
    h.flush();
    h.advance(5000);
    assert_eq!(h.t.state(), "idle");
    assert_eq!(h.connects, 1);
}

#[test]
fn requests_refused_unless_active() {
    let mut h = H::new(H::cfg());
    let err =
        h.t.submit(
            1,
            UdsSubmit {
                payload: vec![0x3E, 0x00],
                ..UdsSubmit::default()
            },
            h.now(),
        )
        .unwrap_err();
    assert!(err.contains("idle"));
    let mut h = H::active();
    let err =
        h.t.submit(
            1,
            UdsSubmit {
                payload: vec![0; 70_000],
                ..UdsSubmit::default()
            },
            h.now(),
        )
        .unwrap_err();
    assert!(err.contains("maxMessageBytes"));
}

#[path = "supervise_tests.rs"]
mod supervise;
