//! NV-003: RadEAU's passive gPTP model — the sync tree with per-clock offset
//! to the grandmaster and rate ratio, derived from what is observed on the
//! wire only (Sync / Follow_Up, Pdelay exchanges, Announce).
//!
//! - Grandmaster time at a capture instant: the last Sync's capture time maps
//!   to its Follow_Up's preciseOriginTimestamp plus the Sync and Follow_Up
//!   correction fields; between Syncs the capture clock runs at the rate
//!   measured over the last two Syncs.
//! - A Pdelay exchange (Req → Resp → Resp_Follow_Up, matched by the
//!   requesting port identity and sequence id) gives the link's mean path
//!   delay and, for the responder, its offset to the grandmaster:
//!   `((t2 − gm(t1)) + (t3 − gm(t4))) / 2`, with t1/t4 the capture times of
//!   the Req and the Resp, t2/t3 the responder's timestamps and both
//!   correction fields consumed (they lengthen the turnaround,
//!   IEEE 1588 11.4.3). The rate ratio is Δt3 / Δgm(t4) between two
//!   exchanges of the same responder.
//! - The capture point is taken to be the requesting bridge: only exchanges
//!   asked by a clock seen on two or more ports (a bridge, as with the
//!   simulator's switch mirror) are evaluated; the others only count.
//! - Bounded: 64 clocks, 64 links, 256 open exchanges, 600 points of
//!   history per clock; everything past a cap is counted.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::time::Instant;

use radeau_proto::{
    ethernet::EthernetFrame,
    gptp::{self, AnnounceBody, PortIdentity, PtpBody},
};
use serde::{Deserialize, Serialize};

use crate::{
    codes::{PROTO_GPTP, PROTO_PTP},
    frame::GenFrame,
};

pub const MAX_CLOCKS: usize = 64;
pub const MAX_LINKS: usize = 64;
pub const MAX_OPEN_EXCHANGES: usize = 256;
pub const MAX_HISTORY: usize = 600;
/// A clock with no measurement for this long is shown silent.
pub const SILENT_AFTER_S: f64 = 3.0;
/// PT-002's convergence bound: within it a clock is shown synced.
pub const SYNCED_NS: f64 = 5_000.0;
/// Rate ratios are only computed between exchanges this far apart.
const RATE_MIN_SPAN_NS: f64 = 0.5e9;
const RATE_MAX_SPAN_NS: f64 = 10e9;

#[derive(Debug, Clone, Default)]
struct ClockAcc {
    mac: u64,
    ports: BTreeSet<u16>,
    offset_ns: Option<f64>,
    rate_ppm: Option<f64>,
    path_delay_ns: Option<f64>,
    last_s: Option<f64>,
    measurements: u64,
    /// The bridge port that measured this clock.
    upstream: Option<PortIdentity>,
    /// (t3 on the wire, gm(t4)) of the last evaluated exchange.
    prev_rate: Option<(i128, i128)>,
    history: VecDeque<(f64, f64, Option<f64>)>,
}

#[derive(Debug, Clone, Default)]
struct LinkAcc {
    requester_mac: u64,
    responder_mac: u64,
    delay_ns: Option<f64>,
    exchanges: u64,
    last_s: f64,
}

#[derive(Debug, Clone)]
struct Exchange {
    t1_ns: i128,
    t_s: f64,
    resp: Option<(PortIdentity, u64, u128, i64, i128)>,
}

#[derive(Debug, Clone, Default)]
struct GmAcc {
    source: Option<PortIdentity>,
    mac: u64,
    announce: Option<AnnounceBody>,
    syncs: u64,
    announces: u64,
    last_sync_cap_ns: Option<i128>,
    interval_sum_ns: f64,
    intervals: u64,
    last_sync_s: Option<f64>,
}

/// The passive gPTP model of one session (or file).
#[derive(Debug, Clone, Default)]
pub struct PtpModel {
    clocks: BTreeMap<[u8; 8], ClockAcc>,
    links: BTreeMap<(PortIdentity, PortIdentity), LinkAcc>,
    open: HashMap<(PortIdentity, u16), Exchange>,
    /// Syncs waiting for their Follow_Up: (source, sequence) → (capture ns,
    /// Sync correction).
    syncs: HashMap<(PortIdentity, u16), (i128, i64)>,
    /// (capture ns, grandmaster ns) of the last two Sync / Follow_Up pairs.
    sync_refs: VecDeque<(i128, i128)>,
    gm: GmAcc,
    domain: Option<u8>,
    messages: PtpMessageCounts,
    dropped_keys: u64,
    last_t_s: f64,
    last_wall: Option<Instant>,
}

/// Messages observed by type.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PtpMessageCounts {
    pub sync: u64,
    pub follow_up: u64,
    pub pdelay_req: u64,
    pub pdelay_resp: u64,
    pub pdelay_resp_follow_up: u64,
    pub announce: u64,
    pub other: u64,
}

/// The grandmaster as Sync and Announce describe it.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PtpGrandmaster {
    /// Clock identity, colon hex.
    pub identity: String,
    pub mac: String,
    pub name: Option<String>,
    pub priority1: Option<u8>,
    pub priority2: Option<u8>,
    pub clock_class: Option<u8>,
    pub clock_accuracy: Option<u8>,
    pub time_source: Option<u8>,
    pub steps_removed: Option<u16>,
    pub current_utc_offset: Option<i16>,
    pub syncs: u64,
    pub announces: u64,
    /// Mean capture-time spacing of Syncs, ms.
    pub sync_interval_ms: Option<f64>,
    pub last_sync_s: Option<f64>,
}

/// The bridge port a clock hangs off in the sync tree.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PtpUpstream {
    pub identity: String,
    pub port: u16,
}

/// A clock's history, index-aligned: capture seconds, offset to the
/// grandmaster (ns) and rate ratio (ppm, absent on the first exchange).
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PtpSeries {
    pub t_s: Vec<f64>,
    pub offset_ns: Vec<f64>,
    pub rate_ppm: Vec<Option<f64>>,
}

/// One clock of the domain.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PtpClockRow {
    pub identity: String,
    pub mac: String,
    pub name: Option<String>,
    /// `grandmaster`, `bridge` or `endStation`.
    pub role: &'static str,
    pub ports: Vec<u16>,
    /// `grandmaster`, `bridge`, `synced` (|offset| ≤ 5 µs), `converging`,
    /// `measuring` (no evaluated exchange yet) or `silent`.
    pub state: &'static str,
    pub offset_ns: Option<f64>,
    pub rate_ppm: Option<f64>,
    pub path_delay_ns: Option<f64>,
    pub last_s: Option<f64>,
    pub measurements: u64,
    pub upstream: Option<PtpUpstream>,
    pub series: PtpSeries,
}

/// One peer-delay link (requester port → responder port).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PtpLinkRow {
    pub requester: String,
    pub requester_name: Option<String>,
    pub responder: String,
    pub responder_name: Option<String>,
    pub mean_path_delay_ns: Option<f64>,
    pub exchanges: u64,
    pub last_s: f64,
}

/// `ptp_state` result.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PtpSnapshot {
    /// "ring" (the current or last session) or "file".
    pub source: String,
    pub path: Option<String>,
    pub live: bool,
    pub now_s: f64,
    pub domain: Option<u8>,
    pub grandmaster: Option<PtpGrandmaster>,
    pub clocks: Vec<PtpClockRow>,
    pub links: Vec<PtpLinkRow>,
    pub messages: PtpMessageCounts,
    pub dropped_keys: u64,
}

/// `ptp_state` parameters: the live session's model, or one built from a
/// whole capture file.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PtpStateParams {
    pub path: Option<String>,
}

fn identity_string(id: &[u8; 8]) -> String {
    id.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn port_string(port: &PortIdentity) -> String {
    format!(
        "{}/{}",
        identity_string(&port.clock_identity),
        port.port_number
    )
}

fn mac_u64(mac: [u8; 6]) -> u64 {
    mac.into_iter().fold(0, |v, b| (v << 8) | u64::from(b))
}

impl PtpModel {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn last_t_s(&self) -> f64 {
        self.last_t_s
    }

    /// Wall-clock seconds since the last observed gPTP message, if any.
    pub fn wall_since_last(&self) -> Option<f64> {
        self.last_wall.map(|at| at.elapsed().as_secs_f64())
    }

    /// Folds one classified frame (live ring or file) into the model.
    pub fn observe(&mut self, frame: &GenFrame, wire: &[u8]) {
        if !frame.bus.is_ethernet() {
            return; // CN-001
        }
        if frame.proto != PROTO_GPTP && frame.proto != PROTO_PTP {
            return;
        }
        let Ok(eth) = EthernetFrame::parse(wire) else {
            return;
        };
        if eth.ethertype != gptp::ETHERTYPE_GPTP {
            return;
        }
        let t_ns = (frame.t_s * 1e9).round() as i128;
        self.observe_message(frame.t_s, t_ns, mac_u64(eth.src), eth.payload);
    }

    /// Folds one gPTP message (Ethernet payload) captured at `t_s` /
    /// `t_ns` (the same instant, seconds and integer ns) from `src_mac`.
    pub fn observe_message(&mut self, t_s: f64, t_ns: i128, src_mac: u64, payload: &[u8]) {
        let Ok(msg) = gptp::parse_message(payload) else {
            self.messages.other += 1;
            return;
        };
        self.last_t_s = self.last_t_s.max(t_s);
        self.last_wall = Some(Instant::now());
        self.domain.get_or_insert(msg.domain);
        self.touch_clock(&msg.source, src_mac);
        match msg.body {
            PtpBody::Sync { .. } => {
                self.messages.sync += 1;
                if self.syncs.len() >= 16 {
                    self.syncs.clear();
                }
                self.syncs
                    .insert((msg.source, msg.sequence_id), (t_ns, msg.correction_ns));
                let gm = &mut self.gm;
                gm.source = Some(msg.source);
                gm.mac = src_mac;
                gm.syncs += 1;
                gm.last_sync_s = Some(t_s);
                if let Some(prev) = gm.last_sync_cap_ns {
                    gm.interval_sum_ns += (t_ns - prev) as f64;
                    gm.intervals += 1;
                }
                gm.last_sync_cap_ns = Some(t_ns);
            }
            PtpBody::FollowUp {
                precise_origin_ns, ..
            } => {
                self.messages.follow_up += 1;
                if let Some((cap, sync_correction)) =
                    self.syncs.remove(&(msg.source, msg.sequence_id))
                {
                    // Correction fields consumed: GM time of the Sync at the
                    // capture point.
                    let gm_ns = precise_origin_ns as i128
                        + i128::from(msg.correction_ns)
                        + i128::from(sync_correction);
                    if self.sync_refs.len() == 2 {
                        self.sync_refs.pop_front();
                    }
                    self.sync_refs.push_back((cap, gm_ns));
                }
            }
            PtpBody::Announce(body) => {
                self.messages.announce += 1;
                self.gm.announces += 1;
                self.gm.announce = Some(body);
                if self.gm.source.is_none() {
                    self.gm.source = Some(msg.source);
                    self.gm.mac = src_mac;
                }
            }
            PtpBody::PdelayReq => {
                self.messages.pdelay_req += 1;
                if self.open.len() >= MAX_OPEN_EXCHANGES {
                    // Drop the oldest open exchange.
                    if let Some(key) = self
                        .open
                        .iter()
                        .min_by(|a, b| a.1.t1_ns.cmp(&b.1.t1_ns))
                        .map(|(k, _)| *k)
                    {
                        self.open.remove(&key);
                        self.dropped_keys += 1;
                    }
                }
                self.open.insert(
                    (msg.source, msg.sequence_id),
                    Exchange {
                        t1_ns: t_ns,
                        t_s,
                        resp: None,
                    },
                );
            }
            PtpBody::PdelayResp {
                request_receipt_ns,
                requesting,
            } => {
                self.messages.pdelay_resp += 1;
                if let Some(exchange) = self.open.get_mut(&(requesting, msg.sequence_id)) {
                    exchange.resp = Some((
                        msg.source,
                        src_mac,
                        request_receipt_ns,
                        msg.correction_ns,
                        t_ns,
                    ));
                }
            }
            PtpBody::PdelayRespFollowUp {
                response_origin_ns,
                requesting,
            } => {
                self.messages.pdelay_resp_follow_up += 1;
                let Some(exchange) = self.open.remove(&(requesting, msg.sequence_id)) else {
                    return;
                };
                let Some((responder, responder_mac, t2, c_resp, t4)) = exchange.resp else {
                    return;
                };
                if responder != msg.source {
                    return;
                }
                self.evaluate(
                    requesting,
                    responder,
                    responder_mac,
                    exchange.t1_ns,
                    t2 as i128 - i128::from(c_resp),
                    response_origin_ns as i128 + i128::from(msg.correction_ns),
                    t4,
                    t_s.max(exchange.t_s),
                );
            }
        }
    }

    fn touch_clock(&mut self, source: &PortIdentity, mac: u64) -> bool {
        if !self.clocks.contains_key(&source.clock_identity) {
            if self.clocks.len() >= MAX_CLOCKS {
                self.dropped_keys += 1;
                return false;
            }
            self.clocks.insert(
                source.clock_identity,
                ClockAcc {
                    mac,
                    ..ClockAcc::default()
                },
            );
        }
        if let Some(clock) = self.clocks.get_mut(&source.clock_identity) {
            clock.ports.insert(source.port_number);
        }
        true
    }

    /// Grandmaster time at capture ns `c`, if a Sync / Follow_Up pair was seen.
    fn gm_at(&self, c: i128) -> Option<i128> {
        let &(cap, gm) = self.sync_refs.back()?;
        let rate = match (self.sync_refs.front(), self.sync_refs.len()) {
            (Some(&(cap0, gm0)), 2) if cap > cap0 => (gm - gm0) as f64 / (cap - cap0) as f64,
            _ => 1.0,
        };
        // Clamped: a hostile Follow_Up pair can make `rate` huge; within
        // ±2^100 ns the offset and rate sums below cannot overflow.
        const LIMIT: i128 = 1 << 100;
        let step = (((c - cap) as f64) * rate).round() as i128;
        Some(gm.saturating_add(step).clamp(-LIMIT, LIMIT))
    }

    /// One complete exchange; `t2w` / `t3w` are the responder's timestamps
    /// with the correction fields applied (wire instants in its clock).
    #[allow(clippy::too_many_arguments)]
    fn evaluate(
        &mut self,
        requester: PortIdentity,
        responder: PortIdentity,
        responder_mac: u64,
        t1: i128,
        t2w: i128,
        t3w: i128,
        t4: i128,
        t_s: f64,
    ) {
        let requester_mac = self
            .clocks
            .get(&requester.clock_identity)
            .map_or(0, |c| c.mac);
        let bridge = self
            .clocks
            .get(&requester.clock_identity)
            .is_some_and(|c| c.ports.len() >= 2);
        let key = (requester, responder);
        if !self.links.contains_key(&key) && self.links.len() >= MAX_LINKS {
            self.dropped_keys += 1;
            return;
        }
        let delay = ((t4 - t1) - (t3w - t2w)) as f64 / 2.0;
        let gm = (self.gm_at(t1), self.gm_at(t4));
        let link = self.links.entry(key).or_default();
        link.requester_mac = requester_mac;
        link.responder_mac = responder_mac;
        link.exchanges += 1;
        link.last_s = t_s;
        if !bridge {
            return;
        }
        link.delay_ns = Some(delay);
        let (Some(gm1), Some(gm4)) = gm else {
            return;
        };
        let offset = ((t2w - gm1) + (t3w - gm4)) as f64 / 2.0;
        let Some(clock) = self.clocks.get_mut(&responder.clock_identity) else {
            return;
        };
        let rate = clock.prev_rate.and_then(|(p3, p4)| {
            let span = (gm4 - p4) as f64;
            (RATE_MIN_SPAN_NS..=RATE_MAX_SPAN_NS)
                .contains(&span)
                .then(|| ((t3w - p3) as f64 / span - 1.0) * 1e6)
        });
        clock.prev_rate = Some((t3w, gm4));
        clock.offset_ns = Some(offset);
        if rate.is_some() {
            clock.rate_ppm = rate;
        }
        clock.path_delay_ns = Some(delay);
        clock.last_s = Some(t_s);
        clock.measurements += 1;
        clock.upstream = Some(requester);
        if clock.history.len() >= MAX_HISTORY {
            clock.history.pop_front();
        }
        clock.history.push_back((t_s, offset, rate));
    }

    /// The model at `now_s`; `name` resolves a MAC address to a display name.
    pub fn snapshot(&self, now_s: f64, name: impl Fn(u64) -> Option<String>) -> PtpSnapshot {
        let gm_identity = self
            .gm
            .announce
            .map(|a| a.grandmaster_identity)
            .or(self.gm.source.map(|s| s.clock_identity));
        let grandmaster = gm_identity.map(|identity| {
            let a = self.gm.announce;
            PtpGrandmaster {
                identity: identity_string(&identity),
                mac: crate::topology::mac_string(self.gm.mac),
                name: name(self.gm.mac),
                priority1: a.map(|a| a.priority1),
                priority2: a.map(|a| a.priority2),
                clock_class: a.map(|a| a.clock_class),
                clock_accuracy: a.map(|a| a.clock_accuracy),
                time_source: a.map(|a| a.time_source),
                steps_removed: a.map(|a| a.steps_removed),
                current_utc_offset: a.map(|a| a.current_utc_offset),
                syncs: self.gm.syncs,
                announces: self.gm.announces,
                sync_interval_ms: (self.gm.intervals > 0)
                    .then_some(self.gm.interval_sum_ns / self.gm.intervals as f64 / 1e6),
                last_sync_s: self.gm.last_sync_s,
            }
        });
        let clocks = self
            .clocks
            .iter()
            .map(|(identity, acc)| {
                let role = if Some(*identity) == gm_identity {
                    "grandmaster"
                } else if acc.ports.len() >= 2 {
                    "bridge"
                } else {
                    "endStation"
                };
                let state = match (role, acc.offset_ns, acc.last_s) {
                    ("grandmaster", ..) => "grandmaster",
                    ("bridge", ..) => "bridge",
                    (_, Some(_), Some(last)) if now_s - last > SILENT_AFTER_S => "silent",
                    (_, Some(offset), _) if offset.abs() <= SYNCED_NS => "synced",
                    (_, Some(_), _) => "converging",
                    _ => "measuring",
                };
                let mut series = PtpSeries::default();
                for &(t, offset, rate) in &acc.history {
                    series.t_s.push(t);
                    series.offset_ns.push(offset);
                    series.rate_ppm.push(rate);
                }
                PtpClockRow {
                    identity: identity_string(identity),
                    mac: crate::topology::mac_string(acc.mac),
                    name: name(acc.mac),
                    role,
                    ports: acc.ports.iter().copied().collect(),
                    state,
                    offset_ns: acc.offset_ns,
                    rate_ppm: acc.rate_ppm,
                    path_delay_ns: acc.path_delay_ns,
                    last_s: acc.last_s,
                    measurements: acc.measurements,
                    upstream: acc.upstream.map(|u| PtpUpstream {
                        identity: identity_string(&u.clock_identity),
                        port: u.port_number,
                    }),
                    series,
                }
            })
            .collect();
        let links = self
            .links
            .iter()
            .map(|((requester, responder), acc)| PtpLinkRow {
                requester: port_string(requester),
                requester_name: name(acc.requester_mac),
                responder: port_string(responder),
                responder_name: name(acc.responder_mac),
                mean_path_delay_ns: acc.delay_ns,
                exchanges: acc.exchanges,
                last_s: acc.last_s,
            })
            .collect();
        PtpSnapshot {
            source: "ring".into(),
            path: None,
            live: false,
            now_s,
            domain: self.domain,
            grandmaster,
            clocks,
            links,
            messages: self.messages.clone(),
            dropped_keys: self.dropped_keys,
        }
    }
}

/// NV-003: the `ptp_state` entry point for the desktop shell.
pub fn ptp_state(
    capture: crate::host::State<'_, crate::capture::CaptureState>,
    params: PtpStateParams,
) -> Result<PtpSnapshot, String> {
    capture.ptp_state(&params)
}

/// NV-003: builds the model from a whole capture file, names from a
/// topology folded over the same frames, reported at the file's last frame.
pub fn from_file(path: &str, names: &HashMap<u32, String>) -> Result<PtpSnapshot, String> {
    let mut topology = crate::topology::Topology::default();
    for (ip, name) in names {
        topology.set_ip_name(*ip, name.clone());
    }
    crate::analysis::for_each_file_frame(path, |frame, wire| topology.observe(frame, wire))?;
    let mut snapshot = topology.ptp_snapshot(topology.ptp.last_t_s());
    snapshot.source = "file".into();
    snapshot.path = Some(path.to_string());
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use radeau_proto::gptp::{build_message, PtpMessage};

    const GM_MAC: u64 = 0x0252_4144_0005;
    const BRIDGE_MAC: u64 = 0x0252_4144_ff01;
    const NODE_MAC: u64 = 0x0252_4144_0003;

    fn id(mac: u64, port: u16) -> PortIdentity {
        let b = mac.to_be_bytes();
        PortIdentity::from_mac([b[2], b[3], b[4], b[5], b[6], b[7]], port)
    }

    fn feed(
        model: &mut PtpModel,
        t_ns: i128,
        mac: u64,
        source: PortIdentity,
        seq: u16,
        correction: i64,
        body: PtpBody,
    ) {
        let mut wire = Vec::new();
        build_message(
            &PtpMessage {
                domain: 0,
                sequence_id: seq,
                correction_ns: correction,
                source,
                log_message_interval: 0,
                body,
            },
            &mut wire,
        );
        model.observe_message(t_ns as f64 / 1e9, t_ns, mac, &wire);
    }

    /// A Sync at capture `cap` whose Follow_Up says the GM time there is
    /// `cap + gm_minus_cap` (split over origin and correction).
    fn sync(model: &mut PtpModel, seq: u16, cap: i128, gm_minus_cap: i128) {
        let gm = id(GM_MAC, 1);
        feed(
            model,
            cap,
            GM_MAC,
            gm,
            seq,
            0,
            PtpBody::Sync { origin_ns: 0 },
        );
        feed(
            model,
            cap + 50_000,
            GM_MAC,
            gm,
            seq,
            3_000,
            PtpBody::FollowUp {
                precise_origin_ns: (cap + gm_minus_cap - 3_000) as u128,
                cumulative_scaled_rate_offset: 0,
            },
        );
    }

    /// One exchange asked by bridge port `port` at capture `t1`; the node's
    /// clock is `offset` ns ahead of GM time, running `ppm` fast since 0.
    #[allow(clippy::too_many_arguments)]
    fn exchange(
        model: &mut PtpModel,
        port: u16,
        seq: u16,
        t1: i128,
        gm_minus_cap: i128,
        offset: f64,
        ppm: f64,
        delay: i128,
    ) {
        let (c_resp, c_fu) = (100i64, 50i64);
        let requester = id(BRIDGE_MAC, port);
        let node = id(NODE_MAC, 1);
        let rx = t1 + delay;
        let tx = rx + 100_000;
        let t4 = tx + delay;
        let node_time = |t: i128| (t + gm_minus_cap) as f64 * (1.0 + ppm * 1e-6) + offset;
        let t2 = (node_time(rx) + c_resp as f64).round() as u128;
        let t3 = (node_time(tx) - c_fu as f64).round() as u128;
        feed(model, t1, BRIDGE_MAC, requester, seq, 0, PtpBody::PdelayReq);
        feed(
            model,
            t4,
            NODE_MAC,
            node,
            seq,
            c_resp,
            PtpBody::PdelayResp {
                request_receipt_ns: t2,
                requesting: requester,
            },
        );
        feed(
            model,
            t4 + 20_000,
            NODE_MAC,
            node,
            seq,
            c_fu,
            PtpBody::PdelayRespFollowUp {
                response_origin_ns: t3,
                requesting: requester,
            },
        );
    }

    fn node_row(snapshot: &PtpSnapshot) -> &PtpClockRow {
        snapshot
            .clocks
            .iter()
            .find(|c| c.mac == "02:52:41:44:00:03")
            .unwrap()
    }

    #[test]
    fn offset_delay_and_rate_from_a_bridge_exchange_nv_003() {
        // NV-003: offset to the grandmaster, mean path delay (both correction
        // fields consumed) and rate ratio, as observed on the wire.
        let mut model = PtpModel::default();
        let gm_minus_cap = 5_000_000_000i128;
        sync(&mut model, 1, 0, gm_minus_cap);
        // The bridge shows two ports before its first exchange.
        feed(
            &mut model,
            1_000,
            BRIDGE_MAC,
            id(BRIDGE_MAC, 5),
            1,
            0,
            PtpBody::PdelayReq,
        );
        exchange(
            &mut model,
            3,
            1,
            300_000_000,
            gm_minus_cap,
            1_000.0,
            0.0,
            500,
        );
        let snapshot = model.snapshot(0.5, |_| None);
        let node = node_row(&snapshot);
        assert!(
            (node.offset_ns.unwrap() - 1_000.0).abs() <= 1.0,
            "{:?}",
            node.offset_ns
        );
        assert!(
            (node.path_delay_ns.unwrap() - 500.0).abs() <= 1.0,
            "{:?}",
            node.path_delay_ns
        );
        assert_eq!(node.state, "synced");
        assert_eq!(node.rate_ppm, None);
        let up = node.upstream.as_ref().unwrap();
        assert_eq!(up.port, 3);
        assert_eq!(node.role, "endStation");

        // A second exchange 1 s later with the node 10 ppm fast.
        let mut model = PtpModel::default();
        sync(&mut model, 1, 0, gm_minus_cap);
        sync(&mut model, 2, 125_000_000, gm_minus_cap);
        feed(
            &mut model,
            1_000,
            BRIDGE_MAC,
            id(BRIDGE_MAC, 5),
            1,
            0,
            PtpBody::PdelayReq,
        );
        exchange(&mut model, 3, 1, 300_000_000, 0, -20_000.0, 10.0, 600);
        exchange(&mut model, 3, 2, 1_300_000_000, 0, -20_000.0, 10.0, 600);
        let snapshot = model.snapshot(1.5, |mac| (mac == NODE_MAC).then(|| "lidar".to_string()));
        let node = node_row(&snapshot);
        assert_eq!(node.name.as_deref(), Some("lidar"));
        assert!(
            (node.rate_ppm.unwrap() - 10.0).abs() < 0.01,
            "{:?}",
            node.rate_ppm
        );
        assert_eq!(node.state, "converging");
        assert_eq!(node.series.t_s.len(), 2);
        assert_eq!(node.series.rate_ppm[0], None);
        assert_eq!(snapshot.links.len(), 1);
        assert_eq!(snapshot.links[0].exchanges, 2);
        let gm = snapshot.grandmaster.unwrap();
        assert_eq!(gm.syncs, 2);
        assert_eq!(gm.sync_interval_ms, Some(125.0));
        assert_eq!(snapshot.messages.pdelay_resp_follow_up, 2);
        let roles: Vec<_> = snapshot
            .clocks
            .iter()
            .map(|c| (c.mac.as_str(), c.role))
            .collect();
        assert!(roles.contains(&("02:52:41:44:ff:01", "bridge")));
        assert!(roles.contains(&("02:52:41:44:00:05", "grandmaster")));
    }

    #[test]
    fn end_station_exchanges_only_count_and_silence_shows_nv_003() {
        // An exchange asked by a single-port clock is not evaluated (the
        // capture point is taken to be the bridge).
        let mut model = PtpModel::default();
        sync(&mut model, 1, 0, 0);
        exchange(&mut model, 3, 1, 300_000_000, 0, 1_000.0, 0.0, 500);
        let snapshot = model.snapshot(0.5, |_| None);
        assert_eq!(snapshot.links[0].exchanges, 1);
        assert_eq!(snapshot.links[0].mean_path_delay_ns, None);
        assert_eq!(node_row(&snapshot).state, "measuring");

        let mut model = PtpModel::default();
        sync(&mut model, 1, 0, 0);
        feed(
            &mut model,
            1_000,
            BRIDGE_MAC,
            id(BRIDGE_MAC, 5),
            1,
            0,
            PtpBody::PdelayReq,
        );
        exchange(&mut model, 3, 1, 300_000_000, 0, 9_000.0, 0.0, 500);
        assert_eq!(node_row(&model.snapshot(1.0, |_| None)).state, "converging");
        assert_eq!(node_row(&model.snapshot(3.5, |_| None)).state, "silent");
    }

    #[test]
    fn hostile_follow_up_times_do_not_overflow_nv_003() {
        // NV-003: two Syncs 1 ns apart whose Follow_Ups jump 2^47 s make the
        // rate ~10^23; an exchange days later must not overflow (it used to
        // panic in `gm_at`, and the offset sum after it).
        let mut model = PtpModel::default();
        feed(
            &mut model,
            1_000,
            BRIDGE_MAC,
            id(BRIDGE_MAC, 5),
            1,
            0,
            PtpBody::PdelayReq,
        );
        sync(&mut model, 1, 0, 0);
        sync(&mut model, 2, 1, (1i128 << 47) * 1_000_000_000);
        exchange(&mut model, 3, 1, 2_000_000_000_000_000, 0, 0.0, 0.0, 500);
        let snapshot = model.snapshot(2e6, |_| None);
        assert_eq!(snapshot.links.len(), 1);
        assert!(node_row(&snapshot).offset_ns.is_some_and(f64::is_finite));
    }

    #[test]
    fn clocks_and_open_exchanges_are_bounded() {
        let mut model = PtpModel::default();
        for n in 0..(MAX_CLOCKS as u64 + 6) {
            feed(
                &mut model,
                n as i128,
                0x0200_0000_0000 + n,
                id(0x0200_0000_0000 + n, 1),
                1,
                0,
                PtpBody::PdelayReq,
            );
        }
        let snapshot = model.snapshot(1.0, |_| None);
        assert_eq!(snapshot.clocks.len(), MAX_CLOCKS);
        assert_eq!(snapshot.dropped_keys, 6);
        assert!(model.open.len() <= MAX_OPEN_EXCHANGES);
        model.clear();
        assert!(model.snapshot(0.0, |_| None).clocks.is_empty());
    }
}
