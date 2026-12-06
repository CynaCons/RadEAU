//! Fake-clock tests of TesterPresent, silent mode, idle close, reconnect and
//! recovery measurement (DG-020..033).

use super::*;

const FUNC: u16 = 0xE400;

fn ta(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[10], bytes[11]])
}

fn uds_of(bytes: &[u8]) -> &[u8] {
    &bytes[12..]
}

impl H {
    /// Advances `ms` in `step` ms slices, acknowledging every diagnostic
    /// write as an entity would.
    fn run(&mut self, ms: u64, step: u64) {
        let end = self.ms + ms;
        while self.ms < end {
            let from = self.sent.len();
            self.advance(step.min(end - self.ms));
            self.ack_since(from);
        }
    }

    fn ack_since(&mut self, from: usize) {
        let targets: Vec<u16> = self.sent[from..]
            .iter()
            .filter(|(k, _)| {
                matches!(
                    k,
                    WriteKind::Diagnostic | WriteKind::TesterPresent | WriteKind::Probe
                )
            })
            .map(|(_, b)| ta(b))
            .collect();
        for t in targets {
            self.ack(t);
        }
    }

    fn tp_times(&self) -> Vec<u64> {
        self.sent
            .iter()
            .zip(&self.sent_at)
            .filter(|((k, _), _)| *k == WriteKind::TesterPresent)
            .map(|(_, t)| *t)
            .collect()
    }

    fn count(&self, kind: WriteKind) -> usize {
        self.sent.iter().filter(|(k, _)| *k == kind).count()
    }

    fn tp(&mut self, functional: bool, period_ms: u64) {
        self.t
            .set_tester_present(
                TesterPresentSpec {
                    enabled: true,
                    period_ms,
                    functional,
                    target: (!functional).then_some(A),
                    suppress_response: true,
                },
                self.now(),
            )
            .unwrap();
        let from = self.sent.len();
        self.flush();
        self.ack_since(from);
    }

    fn tp_off(&mut self) {
        self.t
            .set_tester_present(TesterPresentSpec::default(), self.now())
            .unwrap();
        self.flush();
    }

    fn events_of(&mut self, kind: &str) -> Vec<Event> {
        self.t
            .take_events()
            .into_iter()
            .filter(|e| e.kind == kind)
            .collect()
    }

    fn reconnecting() -> Self {
        let mut cfg = Self::cfg();
        cfg.reconnect = true;
        cfg.timings.give_up_ms = 5000;
        let mut h = Self::new(cfg);
        h.t.open(h.now()).unwrap();
        h.flush();
        h.t.on_connected(h.now());
        h.flush();
        h.routing(0x10);
        h.sent.clear();
        h.sent_at.clear();
        h
    }

    /// Completes a reconnect attempt the runner started.
    fn reconnect_ok(&mut self) {
        self.t.on_connected(self.now());
        self.flush();
        self.routing(0x10);
        assert_eq!(self.t.state(), "active");
    }
}

#[test]
// DG-020, DG-024
fn dg_020_functional_tester_present_keeps_a_fixed_cadence_under_traffic() {
    let mut h = H::active();
    h.tp(true, 2000);
    // Requests flow to B the whole time; the cadence must not move.
    for i in 0..40 {
        h.submit(100 + i, &[0x22, 0xF1, 0x90], Some(B));
        let from = h.sent.len() - 1;
        h.ack_since(from);
        h.run(150, 10);
        h.uds(B, &[0x62, 0xF1, 0x90, 1]);
        h.run(100, 10);
    }
    let times = h.tp_times();
    assert_eq!(times[0], 0, "first TesterPresent at once");
    assert!(times.len() >= 5);
    for w in times.windows(2) {
        assert_eq!(w[1] - w[0], 2000, "fixed 2 s cadence: {times:?}");
    }
    let tp = &h
        .sent
        .iter()
        .find(|(k, _)| *k == WriteKind::TesterPresent)
        .unwrap()
        .1;
    assert_eq!(ta(tp), FUNC);
    assert_eq!(uds_of(tp), &[0x3E, 0x80]);
    // DG-024: cadence statistics.
    let st = h.t.status(h.now()).tester_present.unwrap();
    let p = st.periods.unwrap();
    assert_eq!(st.sent as usize, times.len());
    assert!((p.min_ms - 2000.0).abs() < 1e-6 && (p.max_ms - 2000.0).abs() < 1e-6);
}

#[test]
// DG-020
fn dg_020_physical_tester_present_only_after_quiet() {
    let mut h = H::active();
    h.tp(false, 500);
    assert_eq!(h.tp_times(), vec![0], "nothing sent to A yet: at once");
    h.run(300, 10);
    h.submit(1, &[0x22, 0xF1, 0x90], Some(A));
    h.ack_since(h.sent.len() - 1);
    h.run(10, 10);
    h.uds(A, &[0x62, 0xF1, 0x90, 1]);
    let answered = h.ms;
    h.run(2000, 1);
    let times = h.tp_times();
    // Next one 500 ms after the request ended, not on the 500 ms grid.
    assert_eq!(times[1], answered + 500, "{times:?}");
    assert_eq!(times[2], answered + 1000);
    // Never while a request is outstanding on that target.
    h.submit(2, &[0x22, 0xF1, 0x90], Some(A));
    h.ack_since(h.sent.len() - 1);
    let before = h.count(WriteKind::TesterPresent);
    h.run(800, 10); // A stays silent: P2 passes, the request waits for P2*.
    assert_eq!(h.count(WriteKind::TesterPresent), before);
    let tp = &h
        .sent
        .iter()
        .find(|(k, _)| *k == WriteKind::TesterPresent)
        .unwrap()
        .1;
    assert_eq!(ta(tp), A);
}

#[test]
// DG-021
fn dg_021_off_means_off_over_10000_toggles() {
    let mut h = H::active();
    // A fixed-seed LCG for random phases.
    let mut x: u64 = 0x2545_F491_4F6C_DD1D;
    let mut rnd = |n: u64| {
        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (x >> 33) % n
    };
    for _ in 0..10_000 {
        let period = 100 + rnd(400);
        h.tp(true, period);
        h.run(rnd(3 * period), 7);
        h.tp_off();
        let off = h.count(WriteKind::TesterPresent);
        h.run(rnd(2 * period) + 1, 7);
        assert_eq!(
            h.count(WriteKind::TesterPresent),
            off,
            "a TesterPresent left after the off reply"
        );
    }
    assert!(h.t.status(h.now()).tester_present.is_none());
    assert_eq!(h.t.state(), "active");
}

#[test]
// DG-022
fn dg_022_silent_writes_only_alive_answers_and_requests() {
    let mut cfg = H::cfg();
    cfg.silent = true;
    cfg.reconnect = true;
    let mut h = H::new(cfg);
    h.t.open(h.now()).unwrap();
    h.flush();
    h.t.on_connected(h.now());
    h.flush();
    h.routing(0x10);
    h.sent.clear();
    let tp = h.t.set_tester_present(
        TesterPresentSpec {
            enabled: true,
            ..TesterPresentSpec::default()
        },
        h.now(),
    );
    assert!(tp.unwrap_err().contains("silent"));
    assert!(h.t.recovery_arm(Some(A), None, h.now()).is_err());
    for _ in 0..30 {
        h.run(10_000, 1000);
        h.rx(&c::message(3, c::PT_ALIVE_CHECK_REQUEST, &[]));
    }
    // An explicit request still goes out.
    h.submit(1, &[0x22, 0xF1, 0x90], Some(A));
    h.ack(A);
    h.uds(A, &[0x62, 0xF1, 0x90, 0]);
    let w = h.t.status(h.now()).writes;
    assert_eq!(w.alive_check_response, 30);
    assert_eq!(w.diagnostic, 1);
    assert_eq!(w.tester_present + w.probe, 0);
    // A loss in silent mode is never followed by a reconnect.
    let connects = h.connects;
    h.t.on_closed(h.now(), "reset by the entity (RST)");
    h.flush();
    h.run(5000, 100);
    assert_eq!(h.t.state(), "failed");
    assert_eq!(h.connects, connects);
}

#[test]
// DG-022
fn dg_022_switching_silent_on_stops_tester_present_and_probes() {
    let mut h = H::active();
    h.tp(true, 500);
    h.t.recovery_arm(Some(A), None, h.now()).unwrap();
    h.flush();
    h.t.set_silent(true, h.now());
    h.flush();
    let before = h.sent.len();
    h.uds(A, &[0x7E, 0x00]);
    h.run(5000, 50);
    assert_eq!(h.sent.len(), before);
    let st = h.t.status(h.now());
    assert!(st.silent && st.tester_present.is_none() && st.recovering.is_empty());
    assert_eq!(st.last_recovery["0x1001"].outcome, "cancelled");
}

#[test]
// DG-023
fn dg_023_entity_idle_close_is_reported_and_never_reconnected() {
    let mut cfg = H::cfg();
    cfg.reconnect = true;
    cfg.timings.entity_idle_ms = 10_000;
    let mut h = H::new(cfg);
    h.t.open(h.now()).unwrap();
    h.flush();
    h.t.on_connected(h.now());
    h.flush();
    h.routing(0x10);
    h.run(10_000, 1000);
    let connects = h.connects;
    h.t.on_fin(h.now());
    h.flush();
    assert_eq!(h.t.state(), "idle");
    assert_eq!(h.events_of("idleClosedByEntity").len(), 1);
    h.run(10_000, 100);
    assert_eq!(h.connects, connects, "no reconnect after an idle close");
    assert_eq!(
        h.t.status(h.now()).last_error.as_deref(),
        Some("idleClosedByEntity")
    );
}

#[test]
// DG-026
fn dg_026_early_fin_is_a_loss_and_reconnects() {
    let mut h = H::reconnecting();
    h.run(1000, 100);
    let connects = h.connects;
    h.t.on_fin(h.now());
    h.flush();
    let lost = h.events_of("connectionLost");
    assert_eq!(lost.len(), 1);
    assert_eq!(lost[0].detail["afterEcuReset"], false);
    h.advance(1);
    assert_eq!(h.connects, connects + 1);
}

#[test]
// DG-026
fn dg_026_half_open_is_seen_through_the_missing_tester_present_ack() {
    let mut h = H::reconnecting();
    h.tp(true, 2000);
    h.run(4000, 10);
    let lost_at = h.ms;
    // The entity is gone without a RST: nothing is acknowledged any more.
    h.advance(6000);
    let ev = h.events_of("connectionLost");
    assert_eq!(ev.len(), 1);
    let t = ev[0].t.mono_ns / MS;
    assert!(
        t <= lost_at + 2000 + 2000,
        "seen within periodMs + ackMs: {t}"
    );
    assert!(ev[0].detail["reason"]
        .as_str()
        .unwrap()
        .contains("acknowledgement"));
    assert!(h.closes.contains(&true), "old socket hard-closed");
}

#[test]
// DG-027
fn dg_027_reconnect_tries_every_retry_ms_and_gives_up() {
    let mut h = H::reconnecting();
    let c0 = h.connects;
    h.t.on_closed(h.now(), "reset by the entity (RST)");
    h.flush();
    h.advance(0);
    assert_eq!(h.connects, c0 + 1, "first attempt at once");
    // "Not yet" errors: refused, unreachable.
    for i in 0..10 {
        h.advance(if i % 2 == 0 { 3 } else { 197 });
        if i % 2 == 0 {
            let e = if i % 4 == 0 {
                "Connection refused (os error 111)"
            } else {
                "No route to host (os error 113)"
            };
            h.t.on_connect_error(h.now(), e);
            h.flush();
        }
    }
    let starts: Vec<u64> = h
        .events_of("connection")
        .iter()
        .filter(|e| e.detail["state"] == "connecting")
        .map(|e| e.t.mono_ns / MS)
        .skip(1) // the first open
        .collect();
    assert!(starts.len() >= 6, "{starts:?}");
    for w in starts.windows(2) {
        assert_eq!(w[1] - w[0], 200, "an attempt every retryMs: {starts:?}");
    }
    // A SYN without an answer is abandoned after retryMs and a new one sent.
    let c = h.connects;
    h.advance(200);
    assert_eq!(h.connects, c + 1);
    h.advance(5000);
    assert_eq!(h.t.state(), "failed");
    let err = h.t.status(h.now()).last_error.unwrap();
    assert!(err.contains("gave up"), "{err}");
}

#[test]
// DG-028, DG-033
fn dg_028_requests_end_connection_lost_and_are_never_resent() {
    let mut h = H::reconnecting();
    h.submit(1, &[0x31, 0x01, 0xFF, 0x00], Some(A));
    h.submit(2, &[0x31, 0x01, 0xFF, 0x01], Some(A));
    h.ack(A);
    h.t.on_closed(h.now(), "reset by the entity (RST)");
    h.flush();
    assert_eq!(h.rec(1).outcome, Some(Outcome::ConnectionLost));
    assert_eq!(h.rec(2).outcome, Some(Outcome::ConnectionLost));
    h.advance(1);
    h.reconnect_ok();
    let sessions = h.events_of("sessionLost");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].detail["reason"], "newConnection");
    h.run(3000, 50);
    let routines = h
        .sent
        .iter()
        .filter(|(k, b)| *k == WriteKind::Diagnostic && uds_of(b)[0] == 0x31)
        .count();
    assert_eq!(routines, 1, "only the first was ever sent, once");
}

#[test]
// DG-029
fn dg_029_idle_close_and_disconnect_cancel_recovery() {
    let mut h = H::active();
    h.t.recovery_arm(Some(A), None, h.now()).unwrap();
    h.flush();
    h.t.disconnect(h.now());
    h.flush();
    let st = h.t.status(h.now());
    assert_eq!(st.last_recovery["0x1001"].outcome, "cancelled");
    assert_eq!(st.state, "idle");
}

#[test]
// DG-030, DG-032, DG-033
fn dg_030_ecu_reset_behind_a_gateway_measured_until_first_positive() {
    let mut h = H::active();
    h.submit(1, &[0x11, 0x01], Some(A));
    h.ack(A);
    h.run(20, 10);
    h.uds(A, &[0x51, 0x01]);
    assert_eq!(h.rec(1).outcome, Some(Outcome::Positive));
    let ev = h.events_of("sessionLost");
    assert_eq!(ev[0].detail["reason"], "ecuReset");
    // Probes every retryMs, one at a time; the gateway says unreachable,
    // then the booting ECU says busy, then it answers.
    let probes = |h: &H| h.count(WriteKind::Probe);
    h.advance(200);
    assert_eq!(probes(&h), 1);
    let p = &h.sent.last().unwrap().1;
    assert_eq!((ta(p), uds_of(p)), (A, &[0x3E, 0x00][..]));
    h.nack(A, 0x06);
    h.advance(200);
    assert_eq!(probes(&h), 2);
    h.ack(A);
    h.uds(A, &[0x7F, 0x3E, 0x22]);
    h.advance(100);
    assert_eq!(
        probes(&h),
        2,
        "next probe only retryMs after the last one left"
    );
    h.advance(100);
    assert_eq!(probes(&h), 3);
    h.ack(A);
    h.advance(30);
    h.uds(A, &[0x7E, 0x00]);
    let st = h.t.status(h.now());
    assert!(st.recovering.is_empty());
    let r = &st.last_recovery["0x1001"];
    assert_eq!(r.outcome, "recovered");
    assert_eq!(r.armed_by, "ecuReset");
    assert_eq!(r.probes, 3);
    assert_eq!(r.nacks[0].code, 0x06);
    assert_eq!(r.nrcs[0].code, 0x22);
    let names: Vec<&str> = r.anchors.iter().map(|a| a.name).collect();
    assert_eq!(names, vec!["resetTx", "resetRx", "firstPositive"]);
    assert_eq!(r.reset_to_first_positive_ms, Some(650.0));
    assert_eq!(r.resolution_ms, 1000);
    // Probes are internal: never handed to the app as requests.
    assert!(h.t.take_changed().iter().all(|r| r.id < INTERNAL_ID_BASE));
    // No probe after recovery.
    let n = probes(&h);
    h.run(2000, 50);
    assert_eq!(probes(&h), n);
}

#[test]
// DG-031, DG-026, DG-030
fn dg_031_reset_with_tcp_drop_reports_every_anchor() {
    let mut h = H::reconnecting();
    h.submit(1, &[0x11, 0x01], Some(A));
    h.ack(A);
    h.advance(5);
    h.uds(A, &[0x51, 0x01]);
    h.advance(10);
    h.t.on_closed(h.now(), "closed by the entity (FIN)");
    h.flush();
    let lost = h.events_of("connectionLost");
    assert_eq!(lost[0].detail["afterEcuReset"], true);
    // The entity is down for a while: refused attempts.
    for _ in 0..5 {
        h.advance(1);
        h.t.on_connect_error(h.now(), "Connection refused (os error 111)");
        h.flush();
        h.advance(199);
    }
    h.advance(1);
    h.reconnect_ok();
    h.ack_since(0);
    // First probe at once on routing activation.
    let p = h
        .sent
        .iter()
        .rposition(|(k, _)| *k == WriteKind::Probe)
        .unwrap();
    assert_eq!(h.sent_at[p], h.ms);
    h.ack(A);
    h.advance(40);
    h.uds(A, &[0x7E, 0x00]);
    let st = h.t.status(h.now());
    let r = &st.last_recovery["0x1001"];
    let names: Vec<&str> = r.anchors.iter().map(|a| a.name).collect();
    assert_eq!(
        names,
        vec![
            "resetTx",
            "resetRx",
            "tcpDown",
            "tcpUp",
            "routingActive",
            "firstPositive"
        ]
    );
    assert!(r.after_ecu_reset);
    assert_eq!(r.connect_attempts, 6);
    assert_eq!(r.tcp_up_to_first_positive_ms, Some(40.0));
    assert_eq!(r.tcp_down_to_first_positive_ms, Some(1041.0));
    // B was armed by the loss and recovers on its own probe.
    assert_eq!(st.recovering.len(), 1);
    assert_eq!(st.recovering[0].armed_by, "connectionLost");
}

#[test]
// DG-030
fn dg_030_explicit_arm_probe_timeout_and_custom_probe() {
    let mut h = H::active();
    h.t.recovery_arm(Some(B), Some(vec![0x22, 0xF1, 0x90]), h.now())
        .unwrap();
    h.flush();
    let p = &h.sent.last().unwrap().1;
    assert_eq!(uds_of(p), &[0x22, 0xF1, 0x90]);
    h.ack(B);
    // B's P2 is 50 ms: the probe times out there, the next one goes at retryMs.
    h.advance(60);
    h.advance(140);
    assert_eq!(h.count(WriteKind::Probe), 2);
    h.ack(B);
    h.advance(10);
    h.uds(B, &[0x62, 0xF1, 0x90, 0x41]);
    let r = &h.t.status(h.now()).last_recovery["0x1002"];
    assert_eq!(r.probe_timeouts, 1);
    assert_eq!(r.resolution_ms, 200);
    assert_eq!(r.armed_to_first_positive_ms, Some(210.0));
}

#[test]
// DG-030
fn dg_030_negative_reset_disarms() {
    let mut h = H::active();
    h.submit(1, &[0x11, 0x01], Some(A));
    h.ack(A);
    h.uds(A, &[0x7F, 0x11, 0x22]);
    h.run(1000, 50);
    assert_eq!(h.count(WriteKind::Probe), 0);
    assert!(h.t.status(h.now()).recovering.is_empty());
}

#[test]
// DG-031
fn dg_031_connection_that_dies_during_activation_gets_its_tcp_down() {
    let mut h = H::reconnecting();
    h.submit(1, &[0x11, 0x01], Some(A));
    h.ack(A);
    h.uds(A, &[0x51, 0x01]);
    h.t.on_closed(h.now(), "closed by the entity (FIN)");
    h.flush();
    h.advance(1);
    // Accepted just before the entity's listener closed, then dropped.
    h.t.on_connected(h.now());
    h.flush();
    h.t.on_closed(h.now(), "closed by the entity (FIN)");
    h.flush();
    h.advance(300);
    h.reconnect_ok();
    h.ack_since(0);
    h.advance(10);
    h.uds(A, &[0x7E, 0x00]);
    let r = &h.t.status(h.now()).last_recovery["0x1001"];
    let names: Vec<&str> = r.anchors.iter().map(|a| a.name).collect();
    assert_eq!(
        names,
        vec![
            "resetTx",
            "resetRx",
            "tcpDown",
            "tcpUp",
            "tcpDown",
            "tcpUp",
            "routingActive",
            "firstPositive"
        ]
    );
    assert_eq!(r.anchors[4].detail["duringActivation"], true);
    assert_eq!(r.tcp_up_to_first_positive_ms, Some(10.0));
}
