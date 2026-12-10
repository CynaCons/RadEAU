//! The tester as a sans-I/O state machine (SRS_diagnostics §2–§5).
//!
//! It takes "now", received bytes and socket outcomes in and gives
//! [`Action`]s (connect, write, close) and [`Event`]s out. Every timing rule
//! runs on the `now` the caller passes, so tests drive it with a fake clock.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use serde::Serialize;
use serde_json::{json, Value};

use crate::codec::{self, Frame, Framer};
use crate::config::TesterConfig;
use crate::names;

#[path = "supervise.rs"]
mod supervise;
pub use supervise::{
    Anchor, CodeCount, PeriodStats, Recovering, RecoveryReport, TesterPresentSpec, TpStatus,
};
use supervise::{Recovery, TpState, INTERNAL_ID_BASE};

pub type ReqId = u64;

const MS: u64 = 1_000_000;
const QUEUE_CAP: usize = 64;
const RAW_PREFIX: usize = 96;
const EVENT_HEX_CAP: usize = 4096;

/// A point in time: the monotonic clock for durations and the wall clock
/// (ns since the Unix epoch) to place it on the capture's axis (§9).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stamp {
    pub mono_ns: u64,
    pub epoch_ns: u64,
}

impl Stamp {
    pub fn ms_since(self, earlier: Stamp) -> f64 {
        self.mono_ns.saturating_sub(earlier.mono_ns) as f64 / 1e6
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WriteKind {
    RoutingActivation,
    AliveCheckResponse,
    Diagnostic,
    TesterPresent,
    Probe,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Open a TCP connection to the entity (non-blocking).
    Connect,
    /// Drop a connect still in progress.
    Abort,
    /// Close the socket; `hard` sets SO_LINGER 0 so the entity sees a RST.
    Close { hard: bool },
    /// Write one DoIP message, then call [`Tester::on_written`] with `seq`.
    Write {
        seq: u64,
        kind: WriteKind,
        bytes: Vec<u8>,
    },
    /// Remove writes of this kind not yet started on the socket and report
    /// each with [`Tester::on_write_dropped`] (DG-021).
    Drop { kind: WriteKind },
}

/// One entry of the tester log (`doip_events`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub seq: u64,
    pub t: Stamp,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub len: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hex: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<ReqId>,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub detail: Value,
    /// The first bytes of the DoIP message, for matching it to a captured
    /// frame (§9). Not serialised.
    #[serde(skip)]
    pub raw_prefix: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Positive,
    Negative,
    NoResponse,
    Nack,
    ConnectionLost,
    Cancelled,
    Timeout,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sent {
    pub hex: String,
    pub len: usize,
    pub t: Option<Stamp>,
    pub seq: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Ack {
    pub t: Stamp,
    pub code: u8,
    pub latency_ms: f64,
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Nack {
    pub code: u8,
    pub name: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingStamp {
    pub source: String,
    pub t: Stamp,
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    pub source: String,
    pub hex: String,
    pub len: usize,
    pub positive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nrc: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nrc_name: Option<&'static str>,
    pub t: Stamp,
    pub seq: u64,
    /// ms from the request's write.
    pub latency_ms: Option<f64>,
}

/// What `uds_result` returns (DG-015).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestRecord {
    pub id: ReqId,
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_name: Option<String>,
    pub addressing: &'static str,
    /// queued, pending (sent, not ended) or done.
    pub state: &'static str,
    pub outcome: Option<Outcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub request: Sent,
    pub suppress_positive_response: bool,
    pub ack: Option<Ack>,
    pub nack: Option<Nack>,
    pub pending: Vec<PendingStamp>,
    pub responses: Vec<Response>,
    pub latency_ms: Option<f64>,
    pub latency_source: &'static str,
    pub p2_ms: u64,
    pub p2_star_ms: u64,
    pub p2_exceeded: bool,
    pub p2_exceeded_by_ms: Option<f64>,
    pub queued_at: Stamp,
    pub done_at: Option<Stamp>,
}

/// A request as `uds_request` hands it to the tester.
#[derive(Debug, Clone, Default)]
pub struct UdsSubmit {
    pub payload: Vec<u8>,
    /// Physical target address; `None` = the first configured target.
    pub target: Option<u16>,
    pub functional: bool,
    pub p2_ms: Option<u64>,
    pub p2_star_ms: Option<u64>,
    pub give_up_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Open,
    Reconnect,
}

#[derive(Debug, Clone, Copy)]
struct Attempt {
    purpose: Purpose,
    until: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    Idle,
    Connecting { deadline: u64 },
    Activating { deadline: u64, confirming: bool },
    Active,
    WaitRetry { at: u64 },
    Failed,
}

impl Phase {
    fn name(&self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Connecting { .. } => "connecting",
            Phase::Activating { .. } => "activating",
            Phase::Active => "active",
            Phase::WaitRetry { .. } => "retrying",
            Phase::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReqPhase {
    Queued,
    Sending,
    Waiting,
}

#[derive(Debug)]
struct Responder {
    deadline: Option<u64>,
    done: bool,
}

#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)]
struct Req {
    rec: RequestRecord,
    payload: Vec<u8>,
    sid: u8,
    address: u16,
    functional: bool,
    suppress: bool,
    p2_ns: u64,
    p2_star_ns: u64,
    give_up_ns: Option<u64>,
    phase: ReqPhase,
    tx: Option<Stamp>,
    deadline: Option<u64>,
    give_up_at: Option<u64>,
    exceeded_at: Option<u64>,
    got_pending: bool,
    responders: BTreeMap<u16, Responder>,
    /// A recovery probe (DG-030): not handed to the app.
    probe: bool,
    /// `11 xx` to one ECU: arms recovery measurement (DG-030).
    is_reset: bool,
}

/// DG-010: one outstanding request per (connection, target); targets behind
/// one gateway run in parallel.
#[derive(Debug, Default)]
struct TargetQueue {
    queue: VecDeque<ReqId>,
    active: Option<ReqId>,
    /// A request ended without its answer: a late answer with this SID must
    /// not be credited to the next request, so the next waits until the
    /// answer comes (as unsolicited) or P2* passes (DG-014).
    stale: Option<(u8, u64)>,
}

#[derive(Debug)]
struct AckWait {
    target: u16,
    request: Option<ReqId>,
    deadline: u64,
    tx: Stamp,
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteCounts {
    pub routing_activation: u64,
    pub alive_check_response: u64,
    pub diagnostic: u64,
    pub tester_present: u64,
    pub probe: u64,
}

impl WriteCounts {
    fn bump(&mut self, kind: WriteKind) {
        match kind {
            WriteKind::RoutingActivation => self.routing_activation += 1,
            WriteKind::AliveCheckResponse => self.alive_check_response += 1,
            WriteKind::Diagnostic => self.diagnostic += 1,
            WriteKind::TesterPresent => self.tester_present += 1,
            WriteKind::Probe => self.probe += 1,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreStatus {
    pub state: &'static str,
    pub since: Option<Stamp>,
    pub entity_address: Option<String>,
    pub routing_code: Option<u8>,
    pub routing_code_name: Option<&'static str>,
    pub last_error: Option<String>,
    pub last_rx_age_ms: Option<f64>,
    pub writes: WriteCounts,
    pub queued: usize,
    pub outstanding: usize,
    pub connect_attempts: u64,
    pub silent: bool,
    pub reconnect: bool,
    pub tester_present: Option<TpStatus>,
    pub recovering: Vec<Recovering>,
    pub last_recovery: BTreeMap<String, RecoveryReport>,
}

pub struct Tester {
    cfg: TesterConfig,
    phase: Phase,
    since: Option<Stamp>,
    attempt: Option<Attempt>,
    connect_attempts: u64,
    framer: Framer,
    actions: Vec<Action>,
    events: Vec<Event>,
    next_seq: u64,
    /// Process-wide event numbering (DG-058): the runner hands every tester
    /// the same counter, so a connection replaced by `doip_connect` goes on
    /// numbering above the old one and a client's `afterSeq` stays valid.
    seq_source: Option<fn() -> u64>,
    last_seq: u64,
    write_info: HashMap<u64, (WriteKind, Option<ReqId>, Option<u16>)>,
    requests: HashMap<ReqId, Req>,
    changed: BTreeSet<ReqId>,
    targets: BTreeMap<u16, TargetQueue>,
    acks: VecDeque<AckWait>,
    entity_address: Option<u16>,
    routing_code: Option<u8>,
    last_rx: Option<Stamp>,
    last_error: Option<String>,
    writes: WriteCounts,
    attempt_started: u64,
    /// Last write of a request per target (mono ns): physical TesterPresent
    /// waits for periodMs of quiet (DG-020).
    activity: BTreeMap<u16, u64>,
    last_tx: Option<u64>,
    tp: Option<TpState>,
    recoveries: BTreeMap<u16, Recovery>,
    last_recovery: BTreeMap<u16, RecoveryReport>,
    next_internal: u64,
}

fn addr_text(a: u16) -> String {
    format!("0x{a:04X}")
}

impl Tester {
    pub fn new(cfg: TesterConfig) -> Self {
        let framer = Framer::new(cfg.max_message_bytes + 4);
        Self {
            cfg,
            phase: Phase::Idle,
            since: None,
            attempt: None,
            connect_attempts: 0,
            framer,
            actions: Vec::new(),
            events: Vec::new(),
            next_seq: 1,
            seq_source: None,
            last_seq: 0,
            write_info: HashMap::new(),
            requests: HashMap::new(),
            changed: BTreeSet::new(),
            targets: BTreeMap::new(),
            acks: VecDeque::new(),
            entity_address: None,
            routing_code: None,
            last_rx: None,
            last_error: None,
            writes: WriteCounts::default(),
            attempt_started: 0,
            activity: BTreeMap::new(),
            last_tx: None,
            tp: None,
            recoveries: BTreeMap::new(),
            last_recovery: BTreeMap::new(),
            next_internal: 0,
        }
    }

    pub fn config(&self) -> &TesterConfig {
        &self.cfg
    }

    pub fn state(&self) -> &'static str {
        self.phase.name()
    }

    /// True once the open finished one way or the other.
    pub fn settled(&self) -> bool {
        matches!(self.phase, Phase::Active | Phase::Failed | Phase::Idle)
    }

    pub fn is_active(&self) -> bool {
        self.phase == Phase::Active
    }

    pub fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }

    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// Records of requests that changed since the last call. Ended requests
    /// are handed over once and then forgotten by the core.
    pub fn take_changed(&mut self) -> Vec<RequestRecord> {
        let ids = std::mem::take(&mut self.changed);
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let done = match self.requests.get(&id) {
                Some(req) => {
                    if !req.probe {
                        out.push(req.rec.clone());
                    }
                    req.rec.state == "done"
                }
                None => false,
            };
            if done {
                self.requests.remove(&id);
            }
        }
        out
    }

    pub fn status(&self, now: Stamp) -> CoreStatus {
        CoreStatus {
            state: self.phase.name(),
            since: self.since,
            entity_address: self.entity_address.map(addr_text),
            routing_code: self.routing_code,
            routing_code_name: self.routing_code.map(names::routing_code_name),
            last_error: self.last_error.clone(),
            last_rx_age_ms: self.last_rx.map(|rx| now.ms_since(rx)),
            writes: self.writes,
            queued: self.targets.values().map(|t| t.queue.len()).sum(),
            outstanding: self.targets.values().filter(|t| t.active.is_some()).count(),
            connect_attempts: self.connect_attempts,
            silent: self.cfg.silent,
            reconnect: self.cfg.reconnect,
            tester_present: self.tp_status(),
            recovering: self.recovering(),
            last_recovery: self
                .last_recovery
                .iter()
                .map(|(a, r)| (addr_text(*a), r.clone()))
                .collect(),
        }
    }

    pub fn next_deadline(&self) -> Option<u64> {
        let mut next: Option<u64> = None;
        let mut take = |d: u64| next = Some(next.map_or(d, |n| n.min(d)));
        match self.phase {
            Phase::Connecting { deadline } | Phase::Activating { deadline, .. } => take(deadline),
            Phase::WaitRetry { at } => take(at),
            _ => {}
        }
        for ack in &self.acks {
            take(ack.deadline);
        }
        for req in self.requests.values() {
            if let Some(d) = req.deadline {
                take(d);
            }
            if let Some(d) = req.give_up_at {
                take(d);
            }
            for r in req.responders.values() {
                if let Some(d) = r.deadline {
                    take(d);
                }
            }
        }
        for t in self.targets.values() {
            if let (Some((_, until)), false) = (t.stale, t.queue.is_empty()) {
                take(until);
            }
        }
        if let Some(d) = self.tp_due() {
            take(d);
        }
        if let Some(d) = self.probe_due() {
            take(d);
        }
        next
    }

    // ---- events -------------------------------------------------------

    /// Number events from `source` instead of 1, 2, 3 … of this tester
    /// alone (DG-058).
    pub fn set_seq_source(&mut self, source: fn() -> u64) {
        self.seq_source = Some(source);
    }

    fn seq(&mut self) -> u64 {
        let s = if let Some(f) = self.seq_source {
            f()
        } else {
            let s = self.next_seq;
            self.next_seq += 1;
            s
        };
        self.last_seq = s;
        s
    }

    fn event(&mut self, now: Stamp, kind: &'static str, detail: Value) -> u64 {
        let seq = self.seq();
        self.events.push(Event {
            seq,
            t: now,
            kind,
            dir: None,
            payload_type: None,
            name: None,
            len: None,
            hex: None,
            request_id: None,
            detail,
            raw_prefix: Vec::new(),
        });
        seq
    }

    fn message_event(
        &mut self,
        now: Stamp,
        dir: &'static str,
        raw: &[u8],
        request_id: Option<ReqId>,
        detail: Value,
    ) -> u64 {
        let seq = self.seq();
        let pt = if raw.len() >= 4 {
            u16::from_be_bytes([raw[2], raw[3]])
        } else {
            0xFFFF
        };
        let shown = &raw[..raw.len().min(EVENT_HEX_CAP)];
        self.events.push(Event {
            seq,
            t: now,
            kind: dir,
            dir: Some(dir),
            payload_type: Some(format!("0x{pt:04X}")),
            name: Some(radeau_proto::doip::type_name(pt)),
            len: Some(raw.len()),
            hex: Some(codec::hex(shown)),
            request_id,
            detail,
            raw_prefix: raw[..raw.len().min(RAW_PREFIX)].to_vec(),
        });
        seq
    }

    fn write(
        &mut self,
        now: Stamp,
        kind: WriteKind,
        bytes: Vec<u8>,
        request: Option<ReqId>,
        diag_target: Option<u16>,
    ) -> u64 {
        let seq = self.message_event(now, "tx", &bytes, request, Value::Null);
        self.write_info.insert(seq, (kind, request, diag_target));
        self.actions.push(Action::Write { seq, kind, bytes });
        seq
    }

    fn set_phase(&mut self, now: Stamp, phase: Phase, detail: Value) {
        let changed = self.phase.name() != phase.name();
        self.phase = phase;
        if changed {
            self.since = Some(now);
            let state = self.phase.name();
            let mut detail = detail;
            if let Value::Object(map) = &mut detail {
                map.insert("state".into(), json!(state));
            } else {
                detail = json!({ "state": state });
            }
            self.event(now, "connection", detail);
        }
    }

    // ---- connection ---------------------------------------------------

    /// Opens the connection: TCP connect, then routing activation (DG-001, DG-002).
    /// DG-003: 0x01/0x03 refusals retried until routingRetryMs.
    pub fn open(&mut self, now: Stamp) -> Result<(), String> {
        if !matches!(self.phase, Phase::Idle | Phase::Failed) {
            return Err(format!("connection is already {}", self.phase.name()));
        }
        self.last_error = None;
        self.attempt = Some(Attempt {
            purpose: Purpose::Open,
            until: now.mono_ns + self.cfg.timings.routing_retry_ms * MS,
        });
        self.start_connect(now);
        Ok(())
    }

    fn start_connect(&mut self, now: Stamp) {
        self.connect_attempts += 1;
        self.framer = Framer::new(self.cfg.max_message_bytes + 4);
        self.entity_address = None;
        self.routing_code = None;
        self.attempt_started = now.mono_ns;
        // DG-027: a reconnect abandons each attempt after retryMs and sends a
        // fresh SYN, instead of waiting out the kernel's SYN back-off.
        let reconnect = self
            .attempt
            .is_some_and(|a| a.purpose == Purpose::Reconnect);
        let limit = if reconnect {
            self.cfg.timings.retry_ms
        } else {
            self.cfg.timings.connect_ms
        };
        let deadline = now.mono_ns + limit * MS;
        self.set_phase(
            now,
            Phase::Connecting { deadline },
            json!({ "attempt": self.connect_attempts }),
        );
        self.actions.push(Action::Connect);
    }

    /// The operator or agent closes the connection: never reconnected (DG-029).
    pub fn disconnect(&mut self, now: Stamp) {
        let had_socket = matches!(
            self.phase,
            Phase::Connecting { .. } | Phase::Activating { .. } | Phase::Active
        );
        self.end_all(now, Outcome::ConnectionLost, "disconnected");
        self.end_recoveries(now, "cancelled", "disconnected");
        self.attempt = None;
        if had_socket {
            self.actions.push(Action::Close { hard: false });
        }
        self.set_phase(now, Phase::Idle, json!({ "reason": "disconnected" }));
    }

    /// DG-002: routing activation at once after the TCP connect.
    pub fn on_connected(&mut self, now: Stamp) {
        if !matches!(self.phase, Phase::Connecting { .. }) {
            return;
        }
        self.last_rx = Some(now);
        self.recovery_anchor_all("tcpUp", now, None);
        let bytes = codec::routing_activation_request(
            self.cfg.protocol_version,
            self.cfg.tester_address,
            self.cfg.activation_type,
            self.cfg.oem_data,
        );
        let deadline = now.mono_ns + self.cfg.timings.routing_response_ms * MS;
        self.set_phase(
            now,
            Phase::Activating {
                deadline,
                confirming: false,
            },
            Value::Null,
        );
        self.write(now, WriteKind::RoutingActivation, bytes, None, None);
    }

    /// A connect attempt failed. `error` names the OS error (DG-001).
    pub fn on_connect_error(&mut self, now: Stamp, error: &str) {
        if !matches!(self.phase, Phase::Connecting { .. }) {
            return;
        }
        self.attempt_failed(now, format!("connect failed: {error}"), false);
    }

    /// The socket closed (peer FIN/RST, read or write error).
    pub fn on_closed(&mut self, now: Stamp, reason: &str) {
        match self.phase {
            Phase::Active => self.lost(now, reason.to_string(), false),
            Phase::Activating { .. } => {
                self.attempt_failed(
                    now,
                    format!("closed during routing activation: {reason}"),
                    false,
                );
            }
            Phase::Connecting { .. } => {
                self.attempt_failed(now, format!("connect failed: {reason}"), false);
            }
            _ => {}
        }
    }

    fn attempt_failed(&mut self, now: Stamp, reason: String, retryable: bool) {
        // DG-031: a TCP connection that came up and died before routing
        // activation (e.g. accepted just before a rebooting entity closed
        // its listener) gets its tcpDown, so every tcpUp is paired.
        if matches!(self.phase, Phase::Activating { .. }) {
            self.recovery_anchor_detail(
                "tcpDown",
                now,
                &json!({ "reason": reason, "duringActivation": true }),
            );
        }
        let attempt = self.attempt;
        let retry_ns = self.cfg.timings.retry_ms * MS;
        // A reconnect starts an attempt every retryMs (DG-027).
        let retry_at = match attempt {
            Some(a) if a.purpose == Purpose::Reconnect => {
                (self.attempt_started + retry_ns).max(now.mono_ns)
            }
            _ => now.mono_ns + retry_ns,
        };
        let can_retry = match attempt {
            Some(a) if a.purpose == Purpose::Reconnect => retry_at < a.until,
            Some(a) => retryable && retry_at < a.until,
            None => false,
        };
        self.last_error = Some(reason.clone());
        if can_retry {
            self.set_phase(
                now,
                Phase::WaitRetry { at: retry_at },
                json!({ "reason": reason }),
            );
        } else {
            self.attempt = None;
            let reason = match attempt {
                Some(a) if retryable || a.purpose == Purpose::Reconnect => {
                    format!(
                        "{reason} (gave up after {} attempts)",
                        self.connect_attempts
                    )
                }
                _ => reason,
            };
            self.last_error = Some(reason.clone());
            self.end_all(now, Outcome::ConnectionLost, &reason);
            self.end_recoveries(now, "gaveUp", &reason);
            self.set_phase(now, Phase::Failed, json!({ "reason": reason }));
        }
    }

    /// The connection is gone (DG-026). Requests end `connectionLost` and are
    /// never re-sent (DG-028).
    #[allow(clippy::needless_pass_by_value)]
    fn lost(&mut self, now: Stamp, reason: String, close: bool) {
        if close {
            self.actions.push(Action::Close { hard: true });
        }
        self.end_all(now, Outcome::ConnectionLost, &reason);
        self.acks.clear();
        self.last_error = Some(reason.clone());
        let seq = self.event(now, "connectionLost", json!({ "reason": reason }));
        // DG-030: the drop that follows a positive ECU reset is expected.
        let after_reset = self.recovery_on_loss(now, &reason, seq);
        if let Some(e) = self.events.iter_mut().find(|e| e.seq == seq) {
            e.detail["afterEcuReset"] = json!(after_reset);
        }
        if self.cfg.reconnect && !self.cfg.silent {
            self.attempt = Some(Attempt {
                purpose: Purpose::Reconnect,
                until: now.mono_ns + self.cfg.timings.give_up_ms * MS,
            });
            self.set_phase(
                now,
                Phase::WaitRetry { at: now.mono_ns },
                json!({ "reason": reason }),
            );
        } else {
            self.attempt = None;
            self.set_phase(now, Phase::Failed, json!({ "reason": reason }));
        }
    }

    fn end_all(&mut self, now: Stamp, outcome: Outcome, reason: &str) {
        let ids: Vec<ReqId> = self
            .requests
            .iter()
            .filter(|(_, r)| r.rec.state != "done")
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.finish(now, id, outcome, Some(reason.to_string()));
        }
        for t in self.targets.values_mut() {
            t.queue.clear();
            t.active = None;
            t.stale = None;
        }
        self.acks.clear();
    }

    pub fn on_written(&mut self, seq: u64, now: Stamp) {
        let Some((kind, request, diag_target)) = self.write_info.remove(&seq) else {
            return;
        };
        self.writes.bump(kind);
        self.last_tx = Some(now.mono_ns);
        if let Some(ev) = self.events.iter_mut().find(|e| e.seq == seq) {
            ev.t = now;
        }
        if let Some(id) = request {
            self.request_written(id, seq, now);
        }
        match (kind, diag_target) {
            (WriteKind::TesterPresent, _) => self.tp_written(now),
            (WriteKind::Diagnostic | WriteKind::Probe, Some(target)) => {
                self.activity.insert(target, now.mono_ns);
                if kind == WriteKind::Probe {
                    self.probe_written(target, now);
                }
            }
            _ => {}
        }
        if let Some(target) = diag_target {
            {
                self.acks.push_back(AckWait {
                    target,
                    request,
                    deadline: now.mono_ns + self.cfg.timings.ack_ms * MS,
                    tx: now,
                });
            }
        }
    }

    /// A write the runner removed before it reached the socket (DG-021).
    pub fn on_write_dropped(&mut self, seq: u64, now: Stamp) {
        let Some((kind, request, _)) = self.write_info.remove(&seq) else {
            return;
        };
        self.event(now, "writeDropped", json!({ "seq": seq, "kind": kind }));
        if let Some(id) = request {
            self.finish(
                now,
                id,
                Outcome::Cancelled,
                Some("dropped before sending".into()),
            );
        }
    }

    /// The entity closed the connection cleanly (FIN). After entityIdleMs of
    /// silence from us that is its inactivity timer: `idleClosedByEntity`,
    /// not a loss, and never reconnected in any mode (DG-023).
    pub fn on_fin(&mut self, now: Stamp) {
        let idle_ns = self.cfg.timings.entity_idle_ms * MS;
        let quiet = self
            .last_tx
            .is_some_and(|tx| now.mono_ns.saturating_sub(tx) >= idle_ns / 10 * 9);
        if self.phase == Phase::Active && quiet {
            let quiet_ms = self.last_tx.map(|tx| now.mono_ns.saturating_sub(tx) / MS);
            self.end_all(now, Outcome::ConnectionLost, "idleClosedByEntity");
            self.end_recoveries(now, "cancelled", "idleClosedByEntity");
            self.attempt = None;
            self.last_error = Some("idleClosedByEntity".into());
            self.event(
                now,
                "idleClosedByEntity",
                json!({ "quietMs": quiet_ms, "entityIdleMs": self.cfg.timings.entity_idle_ms }),
            );
            self.set_phase(now, Phase::Idle, json!({ "reason": "idleClosedByEntity" }));
            return;
        }
        self.on_closed(now, "closed by the entity (FIN)");
    }

    // ---- receive ------------------------------------------------------

    pub fn on_rx(&mut self, now: Stamp, bytes: &[u8]) {
        self.last_rx = Some(now);
        let mut frames = Vec::new();
        self.framer.push(bytes, &mut frames);
        for frame in frames {
            match frame {
                Frame::Violation {
                    code,
                    fatal,
                    header,
                } => {
                    let detail = json!({
                        "code": code,
                        "name": names::header_nack_name(code),
                        "header": codec::hex(&header),
                        "closes": fatal,
                    });
                    self.event(now, "violation", detail);
                    if fatal {
                        self.lost(
                            now,
                            format!("header check failed: {}", names::header_nack_name(code)),
                            true,
                        );
                        return;
                    }
                }
                Frame::Message {
                    version,
                    payload_type,
                    body,
                } => {
                    let raw = codec::message(version, payload_type, &body);
                    self.on_message(now, payload_type, &body, &raw);
                    if matches!(
                        self.phase,
                        Phase::Failed | Phase::Idle | Phase::WaitRetry { .. }
                    ) {
                        return;
                    }
                }
            }
        }
    }

    fn on_message(&mut self, now: Stamp, pt: u16, body: &[u8], raw: &[u8]) {
        match pt {
            codec::PT_ALIVE_CHECK_REQUEST => {
                // DG-005: answered at once, whatever else is going on.
                self.message_event(now, "rx", raw, None, Value::Null);
                let bytes =
                    codec::alive_check_response(self.cfg.protocol_version, self.cfg.tester_address);
                self.write(now, WriteKind::AliveCheckResponse, bytes, None, None);
            }
            codec::PT_ROUTING_ACTIVATION_RESPONSE => {
                let code = body[4];
                let entity = u16::from_be_bytes([body[2], body[3]]);
                let detail = json!({
                    "code": code,
                    "name": names::routing_code_name(code),
                    "entityAddress": addr_text(entity),
                    "testerAddress": addr_text(u16::from_be_bytes([body[0], body[1]])),
                });
                self.message_event(now, "rx", raw, None, detail);
                self.on_routing_response(now, entity, code);
            }
            codec::PT_HEADER_NACK => {
                let code = body[0];
                let closes = names::header_nack_closes(code);
                let detail = json!({ "code": code, "name": names::header_nack_name(code), "closes": closes });
                self.message_event(now, "rx", raw, None, detail);
                if closes {
                    self.lost(
                        now,
                        format!("entity sent header NACK {}", names::header_nack_name(code)),
                        true,
                    );
                }
            }
            // DG-012: ack latency, NACK names, NACK 0x02 closes.
            codec::PT_DIAGNOSTIC_ACK | codec::PT_DIAGNOSTIC_NACK => {
                let source = u16::from_be_bytes([body[0], body[1]]);
                let code = body[4];
                let nack = pt == codec::PT_DIAGNOSTIC_NACK;
                let wait_pos = self.acks.iter().position(|w| w.target == source);
                let request = wait_pos.and_then(|p| self.acks[p].request);
                let detail = if nack {
                    json!({ "source": addr_text(source), "code": code, "name": names::diag_nack_name(code) })
                } else {
                    json!({ "source": addr_text(source), "code": code })
                };
                let seq = self.message_event(now, "rx", raw, request, detail);
                let Some(pos) = wait_pos else {
                    self.event(
                        now,
                        "unsolicited",
                        json!({ "what": if nack { "diagnosticNack" } else { "diagnosticAck" }, "source": addr_text(source) }),
                    );
                    return;
                };
                let wait = self.acks.remove(pos).expect("position is valid");
                if nack {
                    self.recovery_on_nack(wait.target, code);
                }
                if let Some(id) = wait.request {
                    if let Some(req) = self.requests.get_mut(&id) {
                        if nack {
                            req.rec.nack = Some(Nack {
                                code,
                                name: names::diag_nack_name(code),
                            });
                        } else {
                            req.rec.ack = Some(Ack {
                                t: now,
                                code,
                                latency_ms: now.ms_since(wait.tx),
                                seq,
                            });
                        }
                        self.changed.insert(id);
                    }
                    if nack {
                        self.finish(
                            now,
                            id,
                            Outcome::Nack,
                            Some(names::diag_nack_name(code).into()),
                        );
                    }
                }
                if nack && code == 0x02 {
                    self.lost(now, "diagnostic NACK invalidSourceAddress".into(), true);
                }
            }
            codec::PT_DIAGNOSTIC => {
                let source = u16::from_be_bytes([body[0], body[1]]);
                let target = u16::from_be_bytes([body[2], body[3]]);
                let uds = &body[4..];
                if target != self.cfg.tester_address {
                    let seq = self.message_event(now, "rx", raw, None, Value::Null);
                    self.event(
                        now,
                        "violation",
                        json!({ "what": "diagnostic message for another tester", "target": addr_text(target), "seq": seq }),
                    );
                    return;
                }
                self.on_uds(now, source, uds, raw);
            }
            _ => {
                self.message_event(now, "rx", raw, None, Value::Null);
            }
        }
    }

    fn on_routing_response(&mut self, now: Stamp, entity: u16, code: u8) {
        let Phase::Activating {
            deadline,
            confirming,
        } = self.phase
        else {
            self.event(
                now,
                "violation",
                json!({ "what": "routing activation response outside activation" }),
            );
            return;
        };
        self.routing_code = Some(code);
        match code {
            0x10 => {
                self.entity_address = Some(entity);
                let reconnected = self
                    .attempt
                    .is_some_and(|a| a.purpose == Purpose::Reconnect);
                self.attempt = None;
                self.last_error = None;
                self.set_phase(
                    now,
                    Phase::Active,
                    json!({ "entityAddress": addr_text(entity) }),
                );
                let seq = self.last_seq;
                self.recovery_anchor_all("routingActive", now, Some(seq));
                if reconnected {
                    // DG-033: a new connection starts in the default session.
                    self.event(now, "sessionLost", json!({ "reason": "newConnection" }));
                }
                self.pump(now);
                self.tp_tick(now);
                self.probe_tick(now);
            }
            0x11 if !confirming => {
                // Wait for the final response, as long again.
                let _ = deadline;
                self.phase = Phase::Activating {
                    deadline: now.mono_ns + self.cfg.timings.routing_response_ms * MS,
                    confirming: true,
                };
            }
            _ => {
                self.actions.push(Action::Close { hard: true });
                let reason = format!(
                    "routing activation refused: 0x{code:02X} {}",
                    names::routing_code_name(code)
                );
                self.attempt_failed(now, reason, names::routing_code_retryable(code));
            }
        }
    }

    /// DG-013: responses matched by source and SID; 0x78 restarts P2*.
    /// DG-019: functional requests collect every responder.
    fn on_uds(&mut self, now: Stamp, source: u16, uds: &[u8], raw: &[u8]) {
        let (req_sid, nrc) = if uds.len() >= 3 && uds[0] == 0x7F {
            (uds[1], Some(uds[2]))
        } else if uds.first().is_some_and(|b| *b >= 0x40) {
            (uds[0] - 0x40, None)
        } else {
            (0xFF, None)
        };
        // Physical request outstanding on this source with this SID first,
        // then a functional request collecting answers.
        let physical = self
            .targets
            .get(&source)
            .and_then(|t| t.active)
            .filter(|id| {
                self.requests
                    .get(id)
                    .is_some_and(|r| r.sid == req_sid && r.phase == ReqPhase::Waiting)
            });
        let functional = || {
            self.targets
                .get(&self.cfg.functional_address)
                .and_then(|t| t.active)
                .filter(|id| {
                    self.requests
                        .get(id)
                        .is_some_and(|r| r.sid == req_sid && r.phase == ReqPhase::Waiting)
                })
        };
        let matched = physical.or_else(functional);
        let detail = match nrc {
            Some(n) => {
                json!({ "source": addr_text(source), "uds": codec::hex(&uds[..uds.len().min(EVENT_HEX_CAP)]), "nrc": n, "nrcName": names::nrc_name(n) })
            }
            None => {
                json!({ "source": addr_text(source), "uds": codec::hex(&uds[..uds.len().min(EVENT_HEX_CAP)]) })
            }
        };
        let seq = self.message_event(now, "rx", raw, matched, detail);
        self.recovery_on_uds(now, source, req_sid, nrc, seq);
        let Some(id) = matched else {
            if req_sid == 0x3E && self.tp_answer(now, nrc) {
                let detail = json!({ "source": addr_text(source), "positive": nrc.is_none(), "nrc": nrc, "seq": seq });
                self.event(now, "testerPresentAnswer", detail);
                return;
            }
            let mut late = false;
            if let Some(t) = self.targets.get_mut(&source) {
                if t.stale.is_some_and(|(sid, _)| sid == req_sid) && nrc != Some(0x78) {
                    t.stale = None;
                    late = true;
                }
            }
            self.event(
                now,
                "unsolicited",
                json!({
                    "source": addr_text(source),
                    "uds": codec::hex(&uds[..uds.len().min(EVENT_HEX_CAP)]),
                    "lateAnswerOfEndedRequest": late,
                    "seq": seq,
                }),
            );
            if late {
                self.pump(now);
            }
            return;
        };
        let p2_star = self.requests[&id].p2_star_ns;
        let req = self.requests.get_mut(&id).expect("matched id exists");
        self.changed.insert(id);
        // A probe that gets 0x78 has its answer for this round (DG-030).
        if nrc == Some(0x78) && !req.probe {
            req.rec.pending.push(PendingStamp {
                source: addr_text(source),
                t: now,
                seq,
            });
            req.got_pending = true;
            if req.functional {
                req.responders.insert(
                    source,
                    Responder {
                        deadline: Some(now.mono_ns + p2_star),
                        done: false,
                    },
                );
            } else {
                req.deadline = Some(now.mono_ns + p2_star);
            }
            return;
        }
        let latency = req.tx.map(|tx| now.ms_since(tx));
        req.rec.responses.push(Response {
            source: addr_text(source),
            hex: codec::hex(uds),
            len: uds.len(),
            positive: nrc.is_none(),
            nrc,
            nrc_name: nrc.map(names::nrc_name),
            t: now,
            seq,
            latency_ms: latency,
        });
        if req.functional {
            req.responders.insert(
                source,
                Responder {
                    deadline: None,
                    done: true,
                },
            );
            // P2 already passed and this was the last one still pending.
            if req.deadline.is_none() && req.responders.values().all(|r| r.done) {
                self.functional_done(now, id);
                self.pump(now);
            }
            return;
        }
        if let Some(exceeded) = req.exceeded_at {
            req.rec.p2_exceeded_by_ms = Some(now.mono_ns.saturating_sub(exceeded) as f64 / 1e6);
        }
        req.rec.latency_ms = latency;
        let outcome = if nrc.is_none() {
            Outcome::Positive
        } else {
            Outcome::Negative
        };
        self.finish(now, id, outcome, None);
        self.pump(now);
    }

    // ---- timers -------------------------------------------------------

    pub fn on_timer(&mut self, now: Stamp) {
        let t = now.mono_ns;
        match self.phase {
            Phase::Connecting { deadline } if t >= deadline => {
                self.actions.push(Action::Abort);
                let reason = format!("connect timed out after {} ms", self.cfg.timings.connect_ms);
                self.attempt_failed(now, reason, false);
            }
            Phase::Activating { deadline, .. } if t >= deadline => {
                self.actions.push(Action::Close { hard: true });
                let reason = format!(
                    "no routing activation response within {} ms",
                    self.cfg.timings.routing_response_ms
                );
                self.attempt_failed(now, reason, false);
            }
            Phase::WaitRetry { at } if t >= at => self.start_connect(now),
            _ => {}
        }
        if self.phase == Phase::Active {
            if let Some(w) = self.acks.iter().find(|w| t >= w.deadline) {
                let reason = format!(
                    "no diagnostic acknowledgement from 0x{:04X} within {} ms",
                    w.target, self.cfg.timings.ack_ms
                );
                self.lost(now, reason, true);
                return;
            }
        }
        let due: Vec<ReqId> = self
            .requests
            .iter()
            .filter(|(_, r)| {
                r.deadline.is_some_and(|d| t >= d)
                    || r.give_up_at.is_some_and(|d| t >= d)
                    || r.responders
                        .values()
                        .any(|x| x.deadline.is_some_and(|d| t >= d))
            })
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            self.request_timer(now, id);
        }
        for q in self.targets.values_mut() {
            if q.stale.is_some_and(|(_, until)| t >= until) {
                q.stale = None;
            }
        }
        self.pump(now);
        self.tp_tick(now);
        self.probe_tick(now);
    }

    fn request_timer(&mut self, now: Stamp, id: ReqId) {
        let t = now.mono_ns;
        let Some(req) = self.requests.get_mut(&id) else {
            return;
        };
        if req.give_up_at.is_some_and(|d| t >= d) {
            let reason = format!(
                "no final answer within giveUpMs {}",
                req.give_up_ns.unwrap_or(0) / MS
            );
            self.finish(now, id, Outcome::Timeout, Some(reason));
            return;
        }
        if req.functional {
            for r in req.responders.values_mut() {
                if r.deadline.is_some_and(|d| t >= d) {
                    r.deadline = None;
                    r.done = true;
                    req.rec.p2_exceeded = true;
                }
            }
            if req.deadline.is_some_and(|d| t >= d) {
                req.deadline = None;
            }
            if req.deadline.is_none() && req.responders.values().all(|r| r.done) {
                self.functional_done(now, id);
            }
            return;
        }
        if req.deadline.is_none_or(|d| t < d) {
            return;
        }
        if req.suppress && !req.got_pending && req.rec.responses.is_empty() {
            // DG-015: no negative answer within P2 is the success case.
            self.finish(now, id, Outcome::NoResponse, None);
            return;
        }
        // DG-014: late answers are measured, not dropped.
        req.rec.p2_exceeded = true;
        req.exceeded_at = req.deadline;
        req.deadline = None;
        self.changed.insert(id);
        self.event(now, "p2Exceeded", json!({ "requestId": id }));
    }

    fn functional_done(&mut self, now: Stamp, id: ReqId) {
        let Some(req) = self.requests.get_mut(&id) else {
            return;
        };
        let outcome = if req.rec.responses.is_empty() {
            Outcome::NoResponse
        } else if req.rec.responses.iter().any(|r| !r.positive) {
            Outcome::Negative
        } else {
            Outcome::Positive
        };
        req.rec.latency_ms = req.rec.responses.last().and_then(|r| r.latency_ms);
        self.finish(now, id, outcome, None);
    }

    // ---- requests -----------------------------------------------------

    /// DG-011, DG-017: a raw request, capped at maxMessageBytes.
    pub fn submit(&mut self, id: ReqId, s: UdsSubmit, now: Stamp) -> Result<(), String> {
        if id >= INTERNAL_ID_BASE {
            return Err("request id out of range".into());
        }
        self.submit_inner(id, s, now, false)
    }

    fn submit_inner(
        &mut self,
        id: ReqId,
        s: UdsSubmit,
        now: Stamp,
        probe: bool,
    ) -> Result<(), String> {
        if self.phase != Phase::Active {
            return Err(format!(
                "connection is {}{}",
                self.phase.name(),
                self.last_error
                    .as_ref()
                    .map_or_default(|e| format!(" ({e})"))
            ));
        }
        if s.payload.is_empty() {
            return Err("request is empty".into());
        }
        if s.payload.len() > self.cfg.max_message_bytes {
            return Err(format!(
                "request of {} bytes is over maxMessageBytes {}",
                s.payload.len(),
                self.cfg.max_message_bytes
            ));
        }
        let (address, target_cfg) = if s.functional {
            (self.cfg.functional_address, None)
        } else {
            let address = s.target.unwrap_or(self.cfg.targets[0].address);
            (
                address,
                self.cfg
                    .targets
                    .iter()
                    .find(|t| t.address == address)
                    .cloned(),
            )
        };
        let queue = self.targets.entry(address).or_default();
        if queue.queue.len() >= QUEUE_CAP {
            return Err(format!(
                "queue for 0x{address:04X} is full ({QUEUE_CAP} requests)"
            ));
        }
        let p2_ms = s
            .p2_ms
            .or(target_cfg.as_ref().and_then(|t| t.p2_ms))
            .unwrap_or(self.cfg.timings.p2_ms);
        let p2_star_ms = s
            .p2_star_ms
            .or(target_cfg.as_ref().and_then(|t| t.p2_star_ms))
            .unwrap_or(self.cfg.timings.p2_star_ms);
        let suppress = names::suppresses_positive_response(&s.payload);
        let rec = RequestRecord {
            id,
            target: addr_text(address),
            target_name: target_cfg.and_then(|t| t.name),
            addressing: if s.functional {
                "functional"
            } else {
                "physical"
            },
            state: "queued",
            outcome: None,
            reason: None,
            request: Sent {
                hex: codec::hex(&s.payload),
                len: s.payload.len(),
                t: None,
                seq: None,
            },
            suppress_positive_response: suppress,
            ack: None,
            nack: None,
            pending: Vec::new(),
            responses: Vec::new(),
            latency_ms: None,
            latency_source: "host",
            p2_ms,
            p2_star_ms,
            p2_exceeded: false,
            p2_exceeded_by_ms: None,
            queued_at: now,
            done_at: None,
        };
        let req = Req {
            rec,
            sid: s.payload[0],
            payload: s.payload,
            address,
            functional: s.functional,
            suppress,
            p2_ns: p2_ms * MS,
            p2_star_ns: p2_star_ms * MS,
            give_up_ns: s.give_up_ms.map(|g| g * MS),
            phase: ReqPhase::Queued,
            tx: None,
            deadline: None,
            give_up_at: None,
            exceeded_at: None,
            got_pending: false,
            responders: BTreeMap::new(),
            probe,
            is_reset: false,
        };
        let mut req = req;
        req.is_reset = !probe && !req.functional && req.sid == 0x11;
        self.requests.insert(id, req);
        self.targets.entry(address).or_default().queue.push_back(id);
        self.changed.insert(id);
        self.pump(now);
        Ok(())
    }

    /// Stops waiting; nothing is sent to the ECU (DG-018).
    pub fn cancel(&mut self, id: ReqId, now: Stamp) -> Result<(), String> {
        match self.requests.get(&id) {
            Some(r) if r.rec.state != "done" => {}
            _ => return Err(format!("request {id} is not queued or pending")),
        }
        self.finish(now, id, Outcome::Cancelled, Some("cancelled".into()));
        self.pump(now);
        Ok(())
    }

    fn pump(&mut self, now: Stamp) {
        if self.phase != Phase::Active {
            return;
        }
        let t = now.mono_ns;
        let mut start = Vec::new();
        for q in self.targets.values_mut() {
            if q.active.is_some() || q.queue.is_empty() {
                continue;
            }
            if q.stale.is_some_and(|(_, until)| t < until) {
                continue;
            }
            q.stale = None;
            if let Some(id) = q.queue.pop_front() {
                q.active = Some(id);
                start.push(id);
            }
        }
        for id in start {
            let (bytes, kind, address) = {
                let req = self.requests.get_mut(&id).expect("queued request exists");
                req.phase = ReqPhase::Sending;
                req.rec.state = "pending";
                (
                    codec::diagnostic(
                        self.cfg.protocol_version,
                        self.cfg.tester_address,
                        req.address,
                        &req.payload,
                    ),
                    if req.probe {
                        WriteKind::Probe
                    } else {
                        WriteKind::Diagnostic
                    },
                    req.address,
                )
            };
            self.changed.insert(id);
            self.write(now, kind, bytes, Some(id), Some(address));
        }
    }

    fn request_written(&mut self, id: ReqId, seq: u64, now: Stamp) {
        let Some(req) = self.requests.get_mut(&id) else {
            return;
        };
        req.phase = ReqPhase::Waiting;
        req.tx = Some(now);
        req.rec.request.t = Some(now);
        req.rec.request.seq = Some(seq);
        req.deadline = Some(now.mono_ns + req.p2_ns);
        req.give_up_at = req.give_up_ns.map(|g| now.mono_ns + g);
        let reset = req.is_reset.then_some(req.address);
        self.changed.insert(id);
        if let Some(target) = reset {
            self.reset_written(now, target, seq);
        }
    }

    fn finish(&mut self, now: Stamp, id: ReqId, outcome: Outcome, reason: Option<String>) {
        let Some(req) = self.requests.get_mut(&id) else {
            return;
        };
        if req.rec.state == "done" {
            return;
        }
        let sent = req.phase != ReqPhase::Queued;
        let answered = req.rec.responses.iter().any(|r| r.nrc != Some(0x78));
        req.rec.state = "done";
        req.rec.outcome = Some(outcome);
        req.rec.reason = reason;
        req.rec.done_at = Some(now);
        req.deadline = None;
        req.give_up_at = None;
        req.responders.clear();
        let (address, sid, p2_star) = (req.address, req.sid, req.p2_star_ns);
        let functional = req.functional;
        let (probe, is_reset) = (req.probe, req.is_reset);
        let response_seq = req.rec.responses.last().map(|r| r.seq);
        self.changed.insert(id);
        if let Some(q) = self.targets.get_mut(&address) {
            q.queue.retain(|x| *x != id);
            if q.active == Some(id) {
                q.active = None;
                if sent
                    && !answered
                    && !functional
                    && !probe
                    && matches!(outcome, Outcome::Cancelled | Outcome::Timeout)
                {
                    q.stale = Some((sid, now.mono_ns + p2_star));
                }
            }
        }
        let rec = &self.requests[&id].rec;
        let detail = json!({
            "outcome": outcome,
            "target": rec.target,
            "latencyMs": rec.latency_ms,
            "p2Exceeded": rec.p2_exceeded,
        });
        let seq = self.event(now, "request", detail);
        if let Some(e) = self.events.iter_mut().find(|e| e.seq == seq) {
            e.request_id = Some(id);
            if probe {
                e.kind = "probe";
            }
        }
        if sent && !functional {
            self.activity.insert(address, now.mono_ns);
        }
        if probe {
            self.probe_finished(now, id, address, outcome);
        }
        if is_reset && sent {
            self.reset_finished(now, address, outcome, response_seq);
        }
    }
}

#[path = "tests/core_tests.rs"]
#[cfg(test)]
mod tests;
