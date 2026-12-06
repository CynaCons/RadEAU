//! TesterPresent, silent mode and recovery measurement (SRS_diagnostics §6,
//! §8; DG-020..033). Part of the [`Tester`] state machine: same clock, same
//! single writer, so "off" and "silent" are properties of one loop.

use std::collections::{BTreeMap, VecDeque};

use serde::Serialize;
use serde_json::{json, Value};

use super::{addr_text, Action, Outcome, Phase, ReqId, Stamp, Tester, UdsSubmit, WriteKind, MS};
use crate::{codec, names};

const PERIOD_STATS: usize = 100;
const ANCHOR_CAP: usize = 64;
/// Probe request ids live above every id the app hands out.
pub(super) const INTERNAL_ID_BASE: ReqId = 1 << 62;

/// `doip_tester_present` (DG-020).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TesterPresentSpec {
    pub enabled: bool,
    pub period_ms: u64,
    pub functional: bool,
    /// Physical target; `None` = the first configured target.
    pub target: Option<u16>,
    pub suppress_response: bool,
}

impl Default for TesterPresentSpec {
    fn default() -> Self {
        Self {
            enabled: false,
            period_ms: 2000,
            functional: true,
            target: None,
            suppress_response: true,
        }
    }
}

#[derive(Debug)]
pub(super) struct TpState {
    spec: TesterPresentSpec,
    address: u16,
    /// Functional: the fixed cadence's next slot.
    next_at: u64,
    last_sent: Option<u64>,
    periods: VecDeque<f64>,
    sent: u64,
    since: Stamp,
    answer_until: Option<u64>,
    positive: u64,
    negative: u64,
    last_nrc: Option<u8>,
}

/// Cadence and answers in `doip_status.testerPresent` (DG-024).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TpStatus {
    pub enabled: bool,
    pub period_ms: u64,
    pub addressing: &'static str,
    pub address: String,
    pub suppress_response: bool,
    pub since: Stamp,
    pub sent: u64,
    /// The last (up to) 100 gaps between sends, in ms.
    pub periods: Option<PeriodStats>,
    pub positive_answers: u64,
    pub negative_answers: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_nrc: Option<u8>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeriodStats {
    pub n: usize,
    pub min_ms: f64,
    pub mean_ms: f64,
    pub max_ms: f64,
}

/// One point of a recovery (DG-031).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Anchor {
    pub name: &'static str,
    pub t: Stamp,
    /// The tester event at this point, so the app can put the wire stamp
    /// beside it (§9).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub detail: Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeCount {
    pub code: u8,
    pub name: &'static str,
    pub count: u64,
}

/// What `doip_events` (kind `recovery`) and `doip_status.lastRecovery` carry.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryReport {
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_name: Option<String>,
    /// ecuReset, connectionLost or request.
    pub armed_by: &'static str,
    /// recovered, gaveUp or cancelled.
    pub outcome: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub probe: String,
    pub anchors: Vec<Anchor>,
    pub after_ecu_reset: bool,
    pub connect_attempts: u64,
    pub probes: u64,
    pub probe_timeouts: u64,
    pub nrcs: Vec<CodeCount>,
    pub nacks: Vec<CodeCount>,
    pub reset_to_first_positive_ms: Option<f64>,
    pub tcp_down_to_first_positive_ms: Option<f64>,
    pub tcp_up_to_first_positive_ms: Option<f64>,
    pub armed_to_first_positive_ms: Option<f64>,
    /// The larger of retryMs and the probe's P2: finer differences are
    /// probing quantisation, not ECU behaviour.
    pub resolution_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recovering {
    pub target: String,
    pub armed_by: &'static str,
    pub armed_at: Stamp,
    pub probing: bool,
    pub probes: u64,
}

#[derive(Debug)]
pub(super) struct Recovery {
    target: u16,
    probe: Vec<u8>,
    armed_by: &'static str,
    armed_at: Stamp,
    anchors: Vec<Anchor>,
    /// False while an ECU reset waits for its answer.
    probing: bool,
    probe_req: Option<ReqId>,
    probe_tx: Option<u64>,
    next_probe_at: u64,
    probes: u64,
    probe_timeouts: u64,
    attempts_at_arm: u64,
    nrcs: BTreeMap<u8, u64>,
    nacks: BTreeMap<u8, u64>,
    after_ecu_reset: bool,
}

impl Recovery {
    fn anchor(&mut self, name: &'static str, t: Stamp, seq: Option<u64>, detail: Value) {
        if self.anchors.len() < ANCHOR_CAP {
            self.anchors.push(Anchor {
                name,
                t,
                seq,
                detail,
            });
        }
    }

    fn first(&self, name: &str) -> Option<Stamp> {
        self.anchors.iter().find(|a| a.name == name).map(|a| a.t)
    }

    fn last(&self, name: &str) -> Option<Stamp> {
        self.anchors
            .iter()
            .rev()
            .find(|a| a.name == name)
            .map(|a| a.t)
    }
}

const DEFAULT_PROBE: [u8; 2] = [0x3E, 0x00];

fn counts(map: &BTreeMap<u8, u64>, name: fn(u8) -> &'static str) -> Vec<CodeCount> {
    map.iter()
        .map(|(code, count)| CodeCount {
            code: *code,
            name: name(*code),
            count: *count,
        })
        .collect()
}

impl Tester {
    // ---- TesterPresent (DG-020, DG-021, DG-024) -----------------------
    // Functional TesterPresent also holds an authenticated session while an
    // agent's backend signs a 0x29 challenge (DG-025).

    /// Switches cyclic TesterPresent. Off is applied here, in the loop: when
    /// this returns no TesterPresent is left to send, and any not yet
    /// started on the socket is dropped (DG-021).
    pub fn set_tester_present(
        &mut self,
        spec: TesterPresentSpec,
        now: Stamp,
    ) -> Result<(), String> {
        if !spec.enabled {
            let was = self.tp.take().is_some();
            self.actions.push(Action::Drop {
                kind: WriteKind::TesterPresent,
            });
            self.event(
                now,
                "testerPresent",
                json!({ "enabled": false, "was": was }),
            );
            return Ok(());
        }
        if self.cfg.silent {
            return Err(
                "silent mode is on: TesterPresent stays off (doip_silent {silent:false} first)"
                    .into(),
            );
        }
        if !(100..=4000).contains(&spec.period_ms) {
            return Err("periodMs must be 100..=4000".into());
        }
        let address = if spec.functional {
            self.cfg.functional_address
        } else {
            spec.target.unwrap_or(self.cfg.targets[0].address)
        };
        self.event(
            now,
            "testerPresent",
            json!({
                "enabled": true,
                "periodMs": spec.period_ms,
                "addressing": if spec.functional { "functional" } else { "physical" },
                "address": addr_text(address),
                "suppressResponse": spec.suppress_response,
            }),
        );
        self.tp = Some(TpState {
            spec,
            address,
            next_at: now.mono_ns,
            last_sent: None,
            periods: VecDeque::new(),
            sent: 0,
            since: now,
            answer_until: None,
            positive: 0,
            negative: 0,
            last_nrc: None,
        });
        self.tp_tick(now);
        Ok(())
    }

    /// When the next TesterPresent is due.
    pub(super) fn tp_due(&self) -> Option<u64> {
        let tp = self.tp.as_ref()?;
        if self.phase != Phase::Active {
            return None;
        }
        if tp.spec.functional {
            return Some(tp.next_at);
        }
        // Physical: only after periodMs without a request on that target.
        let q = self.targets.get(&tp.address);
        if q.is_some_and(|q| q.active.is_some() || !q.queue.is_empty()) {
            return None;
        }
        let period = tp.spec.period_ms * MS;
        let quiet = self.activity.get(&tp.address).map_or(0, |a| a + period);
        let cadence = tp.last_sent.map_or(0, |s| s + period);
        Some(quiet.max(cadence))
    }

    pub(super) fn tp_tick(&mut self, now: Stamp) {
        let Some(due) = self.tp_due() else {
            return;
        };
        if now.mono_ns < due {
            return;
        }
        let tp = self.tp.as_mut().expect("tp_due saw it");
        if tp.spec.functional {
            // Fixed cadence; after an outage start again from now.
            let period = tp.spec.period_ms * MS;
            tp.next_at += period;
            if tp.next_at <= now.mono_ns {
                tp.next_at = now.mono_ns + period;
            }
        }
        let sub = if tp.spec.suppress_response {
            0x80
        } else {
            0x00
        };
        let address = tp.address;
        let bytes = codec::diagnostic(
            self.cfg.protocol_version,
            self.cfg.tester_address,
            address,
            &[0x3E, sub],
        );
        self.write(now, WriteKind::TesterPresent, bytes, None, Some(address));
    }

    pub(super) fn tp_written(&mut self, now: Stamp) {
        let p2 = self.cfg.timings.p2_star_ms * MS;
        let Some(tp) = self.tp.as_mut() else {
            return;
        };
        if let Some(last) = tp.last_sent {
            tp.periods
                .push_back(now.mono_ns.saturating_sub(last) as f64 / 1e6);
            while tp.periods.len() > PERIOD_STATS {
                tp.periods.pop_front();
            }
        }
        tp.last_sent = Some(now.mono_ns);
        tp.sent += 1;
        if !tp.spec.suppress_response {
            tp.answer_until = Some(now.mono_ns + p2);
        }
    }

    /// An answer to an unsuppressed TesterPresent (checked like a request).
    pub(super) fn tp_answer(&mut self, now: Stamp, nrc: Option<u8>) -> bool {
        let Some(tp) = self.tp.as_mut() else {
            return false;
        };
        if tp.answer_until.is_none_or(|u| now.mono_ns > u) {
            return false;
        }
        match nrc {
            None => tp.positive += 1,
            Some(0x78) => {}
            Some(n) => {
                tp.negative += 1;
                tp.last_nrc = Some(n);
            }
        }
        true
    }

    pub(super) fn tp_status(&self) -> Option<TpStatus> {
        let tp = self.tp.as_ref()?;
        let periods = (!tp.periods.is_empty()).then(|| {
            let n = tp.periods.len();
            PeriodStats {
                n,
                min_ms: tp.periods.iter().copied().fold(f64::INFINITY, f64::min),
                mean_ms: tp.periods.iter().sum::<f64>() / n as f64,
                max_ms: tp.periods.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            }
        });
        Some(TpStatus {
            enabled: true,
            period_ms: tp.spec.period_ms,
            addressing: if tp.spec.functional {
                "functional"
            } else {
                "physical"
            },
            address: addr_text(tp.address),
            suppress_response: tp.spec.suppress_response,
            since: tp.since,
            sent: tp.sent,
            periods,
            positive_answers: tp.positive,
            negative_answers: tp.negative,
            last_nrc: tp.last_nrc,
        })
    }

    // ---- silent mode (DG-022) -------------------------------------------

    /// Silent: TesterPresent off, no reconnect, no recovery probe. Only
    /// alive-check answers and explicit requests are written.
    pub fn set_silent(&mut self, silent: bool, now: Stamp) {
        if silent {
            if self.tp.take().is_some() {
                self.event(
                    now,
                    "testerPresent",
                    json!({ "enabled": false, "was": true, "reason": "silent" }),
                );
            }
            self.actions.push(Action::Drop {
                kind: WriteKind::TesterPresent,
            });
            self.actions.push(Action::Drop {
                kind: WriteKind::Probe,
            });
            self.end_recoveries(now, "cancelled", "silent mode");
            if matches!(self.phase, Phase::WaitRetry { .. })
                && self
                    .attempt
                    .is_some_and(|a| a.purpose == super::Purpose::Reconnect)
            {
                self.attempt = None;
                self.set_phase(
                    now,
                    Phase::Failed,
                    json!({ "reason": "silent mode: no reconnect" }),
                );
            }
        }
        self.cfg.silent = silent;
        self.event(now, "silent", json!({ "silent": silent }));
    }

    // ---- recovery measurement (DG-030..033) ---------------------------

    /// `doip_recovery_arm`: probe `target` until its first positive answer.
    pub fn recovery_arm(
        &mut self,
        target: Option<u16>,
        probe: Option<Vec<u8>>,
        now: Stamp,
    ) -> Result<String, String> {
        if self.cfg.silent {
            return Err("silent mode is on: no recovery probe".into());
        }
        if matches!(self.phase, Phase::Idle | Phase::Failed) {
            return Err(format!(
                "connection is {}: connect first",
                self.phase.name()
            ));
        }
        let target = target.unwrap_or(self.cfg.targets[0].address);
        if let Some(p) = &probe {
            if p.is_empty() || p.len() > 4096 {
                return Err("probe must be 1..=4096 bytes".into());
            }
        }
        self.arm(now, target, "request", probe, true);
        if let Some(r) = self.recoveries.get_mut(&target) {
            r.anchor("armed", now, None, Value::Null);
        }
        self.probe_tick(now);
        Ok(addr_text(target))
    }

    fn arm(
        &mut self,
        now: Stamp,
        target: u16,
        by: &'static str,
        probe: Option<Vec<u8>>,
        probing: bool,
    ) {
        let attempts = self.connect_attempts;
        let rec = Recovery {
            target,
            probe: probe.unwrap_or_else(|| DEFAULT_PROBE.to_vec()),
            armed_by: by,
            armed_at: now,
            anchors: Vec::new(),
            probing,
            probe_req: None,
            probe_tx: None,
            next_probe_at: now.mono_ns,
            probes: 0,
            probe_timeouts: 0,
            attempts_at_arm: attempts,
            nrcs: BTreeMap::new(),
            nacks: BTreeMap::new(),
            after_ecu_reset: false,
        };
        if let Some(old) = self.recoveries.insert(target, rec) {
            if let Some(id) = old.probe_req {
                self.finish(now, id, Outcome::Cancelled, Some("re-armed".into()));
            }
        }
        self.event(
            now,
            "recoveryArmed",
            json!({ "target": addr_text(target), "armedBy": by }),
        );
    }

    /// An ECU reset request left (DG-030): arm, probe after its answer.
    pub(super) fn reset_written(&mut self, now: Stamp, target: u16, seq: u64) {
        if self.cfg.silent {
            return;
        }
        self.arm(now, target, "ecuReset", None, false);
        if let Some(r) = self.recoveries.get_mut(&target) {
            r.anchor("resetTx", now, Some(seq), Value::Null);
        }
    }

    /// The ECU reset request ended.
    pub(super) fn reset_finished(
        &mut self,
        now: Stamp,
        target: u16,
        outcome: Outcome,
        response_seq: Option<u64>,
    ) {
        let retry = self.cfg.timings.retry_ms * MS;
        let Some(r) = self.recoveries.get_mut(&target) else {
            return;
        };
        if r.armed_by != "ecuReset" || r.probing {
            return;
        }
        match outcome {
            Outcome::Positive | Outcome::NoResponse => {
                if outcome == Outcome::Positive {
                    r.anchor("resetRx", now, response_seq, Value::Null);
                }
                r.probing = true;
                r.next_probe_at = now.mono_ns + retry;
                // DG-033: the ECU forgot its session, security and authentication.
                self.event(
                    now,
                    "sessionLost",
                    json!({ "target": addr_text(target), "reason": "ecuReset" }),
                );
            }
            Outcome::Timeout | Outcome::ConnectionLost => {
                r.probing = true;
                r.next_probe_at = now.mono_ns;
            }
            Outcome::Negative | Outcome::Nack | Outcome::Cancelled => {
                self.recoveries.remove(&target);
                self.event(
                    now,
                    "recoveryDisarmed",
                    json!({ "target": addr_text(target), "reason": "the ECU reset was not accepted" }),
                );
            }
        }
    }

    /// Connection loss (DG-026, DG-030): label it, anchor it, arm every target.
    /// Returns true when the drop follows an ECU reset.
    pub(super) fn recovery_on_loss(&mut self, now: Stamp, reason: &str, seq: u64) -> bool {
        let after_reset = self
            .recoveries
            .values()
            .any(|r| r.armed_by == "ecuReset" && r.first("tcpDown").is_none());
        let will_reconnect = self.cfg.reconnect && !self.cfg.silent;
        if will_reconnect {
            let targets: Vec<u16> = self.cfg.targets.iter().map(|t| t.address).collect();
            for t in targets {
                if !self.recoveries.contains_key(&t) {
                    self.arm(now, t, "connectionLost", None, true);
                }
            }
        }
        for r in self.recoveries.values_mut() {
            if after_reset && r.armed_by == "ecuReset" {
                r.after_ecu_reset = true;
            }
            r.probe_req = None;
            r.anchor(
                "tcpDown",
                now,
                Some(seq),
                json!({ "reason": reason, "afterEcuReset": after_reset }),
            );
        }
        if !will_reconnect {
            self.end_recoveries(now, "gaveUp", "connection lost and reconnect is off");
        }
        after_reset
    }

    pub(super) fn recovery_anchor_detail(
        &mut self,
        name: &'static str,
        now: Stamp,
        detail: &Value,
    ) {
        for r in self.recoveries.values_mut() {
            r.anchor(name, now, None, detail.clone());
        }
    }

    pub(super) fn recovery_anchor_all(&mut self, name: &'static str, now: Stamp, seq: Option<u64>) {
        for r in self.recoveries.values_mut() {
            r.anchor(name, now, seq, Value::Null);
        }
    }

    pub(super) fn probe_due(&self) -> Option<u64> {
        if self.phase != Phase::Active {
            return None;
        }
        self.recoveries
            .values()
            .filter(|r| r.probing && r.probe_req.is_none())
            .map(|r| r.next_probe_at)
            .min()
    }

    /// One probe at a time per target, every retryMs (DG-030).
    pub(super) fn probe_tick(&mut self, now: Stamp) {
        if self.phase != Phase::Active || self.cfg.silent {
            return;
        }
        let due: Vec<(u16, Vec<u8>)> = self
            .recoveries
            .values()
            .filter(|r| r.probing && r.probe_req.is_none() && now.mono_ns >= r.next_probe_at)
            .map(|r| (r.target, r.probe.clone()))
            .collect();
        for (target, probe) in due {
            self.next_internal += 1;
            let id = INTERNAL_ID_BASE + self.next_internal;
            let p2 = self
                .cfg
                .targets
                .iter()
                .find(|t| t.address == target)
                .and_then(|t| t.p2_ms)
                .unwrap_or(self.cfg.timings.p2_ms);
            let submit = UdsSubmit {
                payload: probe,
                target: Some(target),
                functional: false,
                p2_ms: Some(p2),
                p2_star_ms: None,
                give_up_ms: Some(p2),
            };
            if let Some(r) = self.recoveries.get_mut(&target) {
                r.probe_req = Some(id);
                r.probes += 1;
            }
            if let Err(e) = self.submit_inner(id, submit, now, true) {
                if let Some(r) = self.recoveries.get_mut(&target) {
                    r.probe_req = None;
                    r.next_probe_at = now.mono_ns + self.cfg.timings.retry_ms * MS;
                }
                self.event(
                    now,
                    "probeRefused",
                    json!({ "target": addr_text(target), "error": e }),
                );
            }
        }
    }

    pub(super) fn probe_written(&mut self, target: u16, now: Stamp) {
        if let Some(r) = self.recoveries.get_mut(&target) {
            r.probe_tx = Some(now.mono_ns);
        }
    }

    /// A probe ended: the next one after retryMs from this one's write.
    pub(super) fn probe_finished(&mut self, now: Stamp, id: ReqId, target: u16, outcome: Outcome) {
        let retry = self.cfg.timings.retry_ms * MS;
        let Some(r) = self.recoveries.get_mut(&target) else {
            return;
        };
        if r.probe_req != Some(id) {
            return;
        }
        r.probe_req = None;
        if outcome == Outcome::Timeout {
            r.probe_timeouts += 1;
        }
        let from = r.probe_tx.unwrap_or(now.mono_ns);
        r.next_probe_at = (from + retry).max(now.mono_ns);
    }

    /// Any answer from `source` while it recovers (DG-030): NRCs are counted
    /// and probing goes on; the first positive ends the measurement.
    pub(super) fn recovery_on_uds(
        &mut self,
        now: Stamp,
        source: u16,
        sid: u8,
        nrc: Option<u8>,
        seq: u64,
    ) {
        let Some(r) = self.recoveries.get_mut(&source) else {
            return;
        };
        if !r.probing {
            return;
        }
        match nrc {
            Some(n) => *r.nrcs.entry(n).or_insert(0) += 1,
            // The reset's own answer is not the ECU coming back.
            None if sid == 0x11 => {}
            None => {
                r.anchor(
                    "firstPositive",
                    now,
                    Some(seq),
                    json!({ "sid": format!("0x{sid:02X}") }),
                );
                self.complete_recovery(now, source, "recovered", None);
            }
        }
    }

    pub(super) fn recovery_on_nack(&mut self, source: u16, code: u8) {
        if let Some(r) = self.recoveries.get_mut(&source) {
            if r.probing {
                *r.nacks.entry(code).or_insert(0) += 1;
            }
        }
    }

    pub(super) fn end_recoveries(&mut self, now: Stamp, outcome: &'static str, reason: &str) {
        let targets: Vec<u16> = self.recoveries.keys().copied().collect();
        for t in targets {
            self.complete_recovery(now, t, outcome, Some(reason.to_string()));
        }
    }

    fn complete_recovery(
        &mut self,
        now: Stamp,
        target: u16,
        outcome: &'static str,
        reason: Option<String>,
    ) {
        let Some(r) = self.recoveries.remove(&target) else {
            return;
        };
        // A recovered ECU answers the outstanding probe itself.
        if let (Some(id), false) = (r.probe_req, outcome == "recovered") {
            self.finish(now, id, Outcome::Cancelled, Some("recovery ended".into()));
        }
        let cfg_target = self.cfg.targets.iter().find(|t| t.address == target);
        let p2 = cfg_target
            .and_then(|t| t.p2_ms)
            .unwrap_or(self.cfg.timings.p2_ms);
        let first = r.first("firstPositive");
        let to_first = |from: Option<Stamp>| match (from, first) {
            (Some(a), Some(b)) => Some(b.ms_since(a)),
            _ => None,
        };
        let report = RecoveryReport {
            target: addr_text(target),
            target_name: cfg_target.and_then(|t| t.name.clone()),
            armed_by: r.armed_by,
            outcome,
            reason,
            probe: codec::hex(&r.probe),
            after_ecu_reset: r.after_ecu_reset,
            connect_attempts: self.connect_attempts - r.attempts_at_arm,
            probes: r.probes,
            probe_timeouts: r.probe_timeouts,
            nrcs: counts(&r.nrcs, names::nrc_name),
            nacks: counts(&r.nacks, names::diag_nack_name),
            reset_to_first_positive_ms: to_first(r.first("resetTx")),
            tcp_down_to_first_positive_ms: to_first(r.first("tcpDown")),
            tcp_up_to_first_positive_ms: to_first(r.last("tcpUp")),
            armed_to_first_positive_ms: to_first(Some(r.armed_at)),
            resolution_ms: self.cfg.timings.retry_ms.max(p2),
            anchors: r.anchors,
        };
        let detail = serde_json::to_value(&report).unwrap_or(Value::Null);
        self.event(now, "recovery", detail);
        self.last_recovery.insert(target, report);
    }

    /// What `doip_status` shows next to `lastRecovery` (DG-032).
    pub(super) fn recovering(&self) -> Vec<Recovering> {
        self.recoveries
            .values()
            .map(|r| Recovering {
                target: addr_text(r.target),
                armed_by: r.armed_by,
                armed_at: r.armed_at,
                probing: r.probing,
                probes: r.probes,
            })
            .collect()
    }
}
