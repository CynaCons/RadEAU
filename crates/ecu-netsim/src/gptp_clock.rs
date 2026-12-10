//! PT-002, PT-003, PT-005, PT-006: the scenario's gPTP domain, one simulated
//! millisecond at a time (the accelerated and the wall-clock paths call the
//! same code).
//!
//! - Time base: the virtual switch's clock is the reference ("true" time, the
//!   monitor stamps). The grandmaster is fusion (port 5), whose clock is that
//!   time; PTP time is ns since the simulator started.
//! - Sync / Follow_Up every 125 ms from the grandmaster, recorded as the
//!   switch forwards them: the switch acts as a peer-to-peer transparent
//!   clock, so the Follow_Up correctionField carries the upstream link delay
//!   plus the residence time, and preciseOriginTimestamp + correction is the
//!   recorded Sync's switch time.
//! - Every node (grandmaster included) runs peer delay on its link once a
//!   second in both directions: the switch port asks the node, and the node
//!   asks the switch port. Pdelay_Resp's correctionField carries the
//!   responder's ingress PHY latency and Pdelay_Resp_Follow_Up's its egress
//!   latency (IEEE 1588 11.4.3: they lengthen the turnaround), so a requester
//!   that ignores them measures the wrong delay.
//! - Announce every second from the grandmaster.
//! - Every other node has a free-running clock (seeded offset within
//!   ±500 µs, drift within ±50 ppm) disciplined by a PI servo on each
//!   Sync/Follow_Up: offset = rx stamp − (preciseOrigin + corrections +
//!   measured mean path delay). Node timestamps carry ±8 ns of noise.
//! - Sensor payloads carry the sample time in the node's PTP-corrected clock
//!   (PT-003): the last 8 bytes of every sensor event, u64 big-endian ns.
//! - Faults: `clock_step` steps a node's clock (+500 µs from the command
//!   line), `clock_drift` changes its free-running rate; `pause_node`
//!   silences its gPTP (its clock free-runs) until `resume_node`; `reboot_node` restarts its
//!   clock with a fresh seeded offset and drift and forgets the path delay.

use crate::{
    node_mac,
    sd_lifecycle::{Fault, FaultKind},
    standard_traffic::SWITCH_MAC,
    NODES,
};
use radeau_proto::{
    ethernet::EthernetFrame,
    gptp::{self, AnnounceBody, PortIdentity, PtpBody, PtpMessage},
};

pub const SYNC_MS: u64 = 125;
pub const PDELAY_MS: u64 = 1000;
pub const ANNOUNCE_MS: u64 = 1000;
/// The grandmaster: fusion.
pub const GM: usize = 4;
/// `clock_step` amount.
pub const CLOCK_STEP_NS: f64 = 500_000.0;
pub const INITIAL_OFFSET_MAX_NS: f64 = 500_000.0;
pub const INITIAL_DRIFT_MAX_PPM: f64 = 50.0;
/// PI servo gains per Sync interval (dimensionless): the offset shrinks by
/// about |λ| = √(1 − KP) ≈ 0.95 per Sync, so a 500 µs offset with 50 ppm
/// drift is below 5 µs after roughly 15 s.
pub const KP: f64 = 0.1;
pub const KI: f64 = 0.005;
/// Node timestamp noise, ± ns (uniform).
pub const TIMESTAMP_NOISE_NS: f64 = 8.0;
/// Sensor processing latency from sample to send, ns (camera, radar, lidar,
/// dynamics, fusion), and its ± jitter: the configured bounds of PT-003.
pub const SENSOR_LATENCY_NS: [u64; 5] = [2_000_000, 1_000_000, 3_000_000, 500_000, 1_500_000];
pub const SENSOR_JITTER_NS: u64 = 20_000;
/// Bytes of the payload stamp at the end of a sensor event.
pub const STAMP_LEN: usize = 8;

/// Offsets inside the second of the periodic exchanges, ms.
const SWITCH_PDELAY_AT_MS: u64 = 300;
const NODE_PDELAY_AT_MS: u64 = 600;
const ANNOUNCE_AT_MS: u64 = 900;
const PDELAY_SPACING_MS: u64 = 20;
/// The Follow_Up (and Pdelay_Resp_Follow_Up) leaves this long after its
/// event message.
const FOLLOW_UP_AFTER_NS: u64 = 50_000;
/// Switch PHY latencies (ingress, egress), ns.
const SWITCH_LATENCY_NS: (u64, u64) = (120, 80);
/// The switch's Pdelay turnaround, ns.
const SWITCH_TURNAROUND_NS: u64 = 40_000;

/// Seeded uniform numbers (splitmix64).
#[derive(Clone, Debug)]
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    /// Uniform in [0, 1).
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    /// Uniform in [-max, max].
    fn symmetric(&mut self, max: f64) -> f64 {
        (self.unit() * 2.0 - 1.0) * max
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo + 1)
    }
}

/// PT-002: one node's clock: an offset to the reference and a free-running
/// frequency error, disciplined by a PI servo that adjusts the frequency.
#[derive(Clone, Debug)]
pub struct NodeClock {
    base_t: f64,
    base_offset: f64,
    drift_ppb: f64,
    adj_ppb: f64,
    integral: f64,
    /// The mean link delay the node measured with its own Pdelay, ns.
    pub path_delay_ns: Option<f64>,
}

impl NodeClock {
    pub fn new(offset_ns: f64, drift_ppm: f64) -> Self {
        Self {
            base_t: 0.0,
            base_offset: offset_ns,
            drift_ppb: drift_ppm * 1000.0,
            adj_ppb: 0.0,
            integral: 0.0,
            path_delay_ns: None,
        }
    }

    /// Node time − reference time at reference time `t`, ns.
    pub fn offset_at(&self, t: f64) -> f64 {
        self.base_offset + (t - self.base_t) * (self.drift_ppb - self.adj_ppb) * 1e-9
    }

    /// The node's (disciplined) clock reading at reference time `t`, ns.
    pub fn time_at(&self, t: f64) -> f64 {
        t + self.offset_at(t)
    }

    /// The node clock's rate error against the reference, ppm.
    fn rebase(&mut self, t: f64) {
        self.base_offset = self.offset_at(t);
        self.base_t = t;
    }

    /// PT-002: one Sync / Follow_Up sample. `rx_stamp` is the node's receive
    /// timestamp of the Sync, `gm_time` the Follow_Up's preciseOriginTimestamp
    /// plus the Sync and Follow_Up correction fields. Returns the measured
    /// offset, ns.
    pub fn servo_sample(&mut self, t_rx: f64, rx_stamp: f64, gm_time: f64, interval_s: f64) -> f64 {
        let measured = rx_stamp - (gm_time + self.path_delay_ns.unwrap_or(0.0));
        self.rebase(t_rx);
        self.integral += KI * measured;
        // Frequency adjustment in ppb (= ns/s), bounded like a real PHC.
        self.adj_ppb = ((KP * measured + self.integral) / interval_s).clamp(-500_000.0, 500_000.0);
        measured
    }

    /// One mean path delay measurement, ns (exponentially smoothed).
    pub fn path_delay_sample(&mut self, delay_ns: f64) {
        self.path_delay_ns = Some(match self.path_delay_ns {
            Some(old) => old + 0.25 * (delay_ns - old),
            None => delay_ns,
        });
    }

    /// `clock_drift`: the free-running frequency error changes by `ppb` at
    /// reference time `t` (the servo then pulls the offset back).
    pub fn drift_step(&mut self, t: f64, ppb: f64) {
        self.rebase(t);
        self.drift_ppb += ppb;
    }

    /// `clock_step`: the clock jumps by `ns` at reference time `t`.
    pub fn step(&mut self, t: f64, ns: f64) {
        self.rebase(t);
        self.base_offset += ns;
    }
}

/// One link: the node's clock and the link's physical properties.
#[derive(Clone, Debug)]
struct Link {
    clock: NodeClock,
    /// One-way propagation delay, ns.
    delay_ns: u64,
    /// The node's PHY latencies (ingress, egress), ns.
    latency_ns: (u64, u64),
    /// The node's Pdelay turnaround (base), ns.
    turnaround_ns: u64,
    switch_seq: u16,
    node_seq: u16,
    paused: bool,
}

/// One frame the domain emits at `time` (reference ns) on switch port `port`.
#[derive(Clone, Debug)]
pub struct TimedFrame {
    pub time: u64,
    pub port: u16,
    pub frame: Vec<u8>,
}

/// The scenario's gPTP domain.
pub struct GptpDomain {
    rng: Rng,
    seed: u64,
    links: Vec<Link>,
    faults: Vec<Fault>,
    reboots: [u64; 5],
    sync_seq: u16,
    announce_seq: u16,
    pending: Vec<TimedFrame>,
    next_ms: u64,
}

fn link_for(seed: u64, node: usize, epoch: u64) -> Link {
    let mut rng = Rng(seed ^ ((node as u64 + 1) << 40) ^ epoch.wrapping_mul(0x5851_f42d_4c95_7f2d));
    let clock = if node == GM {
        NodeClock::new(0.0, 0.0)
    } else {
        let sign = if rng.next() & 1 == 0 { 1.0 } else { -1.0 };
        let offset = sign * (100_000.0 + rng.unit() * (INITIAL_OFFSET_MAX_NS - 100_000.0));
        NodeClock::new(offset, rng.symmetric(INITIAL_DRIFT_MAX_PPM))
    };
    Link {
        clock,
        delay_ns: rng.range(300, 900),
        latency_ns: (rng.range(80, 300), rng.range(80, 300)),
        turnaround_ns: rng.range(80_000, 160_000),
        switch_seq: 1,
        node_seq: 1,
        paused: false,
    }
}

/// The verbs the gPTP domain acts on.
fn owns(kind: FaultKind) -> bool {
    matches!(
        kind,
        FaultKind::ClockStep { .. }
            | FaultKind::ClockDrift { .. }
            | FaultKind::PauseNode
            | FaultKind::ResumeNode
            | FaultKind::RebootNode
    )
}

impl GptpDomain {
    pub fn new(seed: u64, faults: &[Fault]) -> Self {
        let mut faults: Vec<Fault> = faults
            .iter()
            .copied()
            .filter(|fault| owns(fault.kind))
            .collect();
        faults.sort_by_key(|fault| fault.at_ms);
        Self {
            rng: Rng(seed ^ 0x6770_7470),
            seed,
            links: (0..NODES.len())
                .map(|node| link_for(seed, node, 0))
                .collect(),
            faults,
            reboots: [0; 5],
            sync_seq: 1,
            announce_seq: 1,
            pending: Vec::new(),
            next_ms: 0,
        }
    }

    /// NS-005: a fault from the control channel, applied at its `at_ms`.
    pub fn inject(&mut self, fault: Fault) {
        if !owns(fault.kind) {
            return;
        }
        let at = self.faults.partition_point(|f| f.at_ms <= fault.at_ms);
        self.faults.insert(at, fault);
    }

    /// The true offset of node `node`'s clock at reference time `t_ns` and
    /// whether its gPTP is silent (control channel listing).
    pub fn node_clock(&self, node: usize, t_ns: u64) -> (f64, bool) {
        let link = &self.links[node];
        (link.clock.offset_at(t_ns as f64), link.paused)
    }

    /// Replaces node `node`'s clock (tests: a fixed initial offset and drift).
    #[cfg(test)]
    pub fn set_clock(&mut self, node: usize, offset_ns: f64, drift_ppm: f64) {
        self.links[node].clock = NodeClock::new(offset_ns, drift_ppm);
    }

    /// The true offset of node `node`'s clock at reference time `t_ns`.
    #[cfg(test)]
    pub fn offset_ns(&self, node: usize, t_ns: u64) -> f64 {
        self.links[node].clock.offset_at(t_ns as f64)
    }

    #[cfg(test)]
    pub fn clock(&self, node: usize) -> &NodeClock {
        &self.links[node].clock
    }

    #[cfg(test)]
    pub fn link_delay_ns(&self, node: usize) -> u64 {
        self.links[node].delay_ns
    }

    /// PT-003: the payload stamp of a sensor sample sent at `t_ns`: the
    /// node's PTP time minus its (jittered) processing latency.
    pub fn sample_stamp_ns(&mut self, node: usize, t_ns: u64) -> u64 {
        let latency = SENSOR_LATENCY_NS[node] as f64 + self.rng.symmetric(SENSOR_JITTER_NS as f64);
        (self.links[node].clock.time_at(t_ns as f64) - latency)
            .max(0.0)
            .round() as u64
    }

    fn noise(&mut self) -> f64 {
        self.rng.symmetric(TIMESTAMP_NOISE_NS)
    }

    /// Schedules everything of millisecond `ms` (call once per ms, in order).
    pub fn tick(&mut self, ms: u64) {
        self.next_ms = ms + 1;
        let t = ms * 1_000_000;
        while self.faults.first().is_some_and(|fault| fault.at_ms <= ms) {
            let fault = self.faults.remove(0);
            let link = &mut self.links[fault.node];
            match fault.kind {
                FaultKind::ClockStep { ns } => link.clock.step(t as f64, ns as f64),
                FaultKind::ClockDrift { ppb } => link.clock.drift_step(t as f64, ppb as f64),
                FaultKind::PauseNode => link.paused = true,
                FaultKind::ResumeNode => link.paused = false,
                FaultKind::RebootNode => {
                    self.reboots[fault.node] += 1;
                    let fresh = link_for(self.seed, fault.node, self.reboots[fault.node]);
                    link.clock = fresh.clock;
                    link.paused = false;
                }
                _ => {}
            }
        }
        if ms.is_multiple_of(SYNC_MS) {
            self.sync(t);
        }
        let in_second = ms % PDELAY_MS;
        for node in 0..self.links.len() {
            let spacing = node as u64 * PDELAY_SPACING_MS;
            if in_second == SWITCH_PDELAY_AT_MS + spacing {
                self.switch_pdelay(node, t);
            }
            if in_second == NODE_PDELAY_AT_MS + spacing {
                self.node_pdelay(node, t);
            }
        }
        if ms % ANNOUNCE_MS == ANNOUNCE_AT_MS {
            self.announce(t);
        }
    }

    /// Frames due at or before `limit_ns`, in time order.
    pub fn due(&mut self, limit_ns: u64) -> Vec<TimedFrame> {
        self.pending.sort_by_key(|frame| frame.time);
        let split = self.pending.partition_point(|frame| frame.time <= limit_ns);
        self.pending.drain(..split).collect()
    }

    fn push(&mut self, time: u64, port: u16, src: [u8; 6], msg: PtpMessage) {
        let mut payload = Vec::new();
        gptp::build_message(&msg, &mut payload);
        let mut frame = Vec::new();
        EthernetFrame::build(
            gptp::GPTP_MULTICAST,
            src,
            gptp::ETHERTYPE_GPTP,
            &payload,
            &mut frame,
        );
        self.pending.push(TimedFrame { time, port, frame });
    }

    fn gm_identity() -> PortIdentity {
        PortIdentity::from_mac(node_mac(NODES[GM]), 1)
    }

    /// PT-005: Sync / Follow_Up as the switch forwards them at `t`; every
    /// listening node runs its servo on the pair (PT-002).
    fn sync(&mut self, t: u64) {
        if self.links[GM].paused {
            return;
        }
        let gm_link = self.links[GM].delay_ns;
        let residence = self.rng.range(2_000, 8_000);
        // (The very first Sync, at 0, cannot reach back before the start.)
        let correction = (gm_link + residence).min(t);
        let origin = t - correction;
        let seq = self.sync_seq;
        self.sync_seq = crate::next_id(seq);
        let source = Self::gm_identity();
        let gm_mac = node_mac(NODES[GM]);
        let port = NODES[GM].port;
        self.push(
            t,
            port,
            gm_mac,
            PtpMessage {
                domain: 0,
                sequence_id: seq,
                correction_ns: 0,
                source,
                log_message_interval: -3,
                body: PtpBody::Sync { origin_ns: 0 },
            },
        );
        self.push(
            t + FOLLOW_UP_AFTER_NS,
            port,
            gm_mac,
            PtpMessage {
                domain: 0,
                sequence_id: seq,
                correction_ns: correction as i64,
                source,
                log_message_interval: -3,
                body: PtpBody::FollowUp {
                    precise_origin_ns: u128::from(origin),
                    cumulative_scaled_rate_offset: 0,
                },
            },
        );
        // Correction fields consumed: the grandmaster time of the Sync as it
        // leaves the switch is origin + correction.
        let gm_time = (origin + correction) as f64;
        for node in 0..self.links.len() {
            if node == GM || self.links[node].paused {
                continue;
            }
            let t_rx = (t + self.links[node].delay_ns) as f64;
            let noise = self.noise();
            let link = &mut self.links[node];
            let rx_stamp = link.clock.time_at(t_rx) + noise;
            link.clock
                .servo_sample(t_rx, rx_stamp, gm_time, SYNC_MS as f64 / 1000.0);
        }
    }

    /// PT-006: the switch port asks node `node` (Pdelay_Req at `t`); the
    /// node answers with t2/t3 in its own clock.
    fn switch_pdelay(&mut self, node: usize, t: u64) {
        if self.links[node].paused {
            return;
        }
        let port = NODES[node].port;
        let switch_id = PortIdentity::from_mac(SWITCH_MAC, port);
        let node_id = PortIdentity::from_mac(node_mac(NODES[node]), 1);
        let seq = self.links[node].switch_seq;
        self.links[node].switch_seq = crate::next_id(seq);
        let jitter = self.rng.range(0, 20_000);
        let (n2, n3) = (self.noise(), self.noise());
        let link = &self.links[node];
        let (delay, (ingress, egress)) = (link.delay_ns, link.latency_ns);
        let t1 = t;
        let rx = t1 + delay;
        let tx = rx + link.turnaround_ns + jitter;
        let t4 = tx + delay;
        // The node's MAC stamps: later than the wire on ingress, earlier on
        // egress; the corrections put the latencies back.
        let t2 = (link.clock.time_at(rx as f64) + ingress as f64 + n2).round() as u128;
        let t3 = (link.clock.time_at(tx as f64) - egress as f64 + n3).round() as u128;
        self.push(t1, port, SWITCH_MAC, pdelay_req(switch_id, seq));
        let mac = node_mac(NODES[node]);
        self.push(
            t4,
            port,
            mac,
            pdelay_resp(node_id, switch_id, seq, ingress, t2),
        );
        self.push(
            t4 + FOLLOW_UP_AFTER_NS,
            port,
            mac,
            pdelay_resp_follow_up(node_id, switch_id, seq, egress, t3),
        );
    }

    /// PT-006: node `node` asks its switch port; it measures the mean path
    /// delay from its own t1/t4 and the switch's t2/t3 with both correction
    /// fields consumed.
    fn node_pdelay(&mut self, node: usize, t: u64) {
        if self.links[node].paused {
            return;
        }
        let port = NODES[node].port;
        let switch_id = PortIdentity::from_mac(SWITCH_MAC, port);
        let node_id = PortIdentity::from_mac(node_mac(NODES[node]), 1);
        let seq = self.links[node].node_seq;
        self.links[node].node_seq = crate::next_id(seq);
        let jitter = self.rng.range(0, 10_000);
        let (n1, n4) = (self.noise(), self.noise());
        let delay = self.links[node].delay_ns;
        let (ingress, egress) = SWITCH_LATENCY_NS;
        // The node sends at `t - delay` so the switch sees it at `t`.
        let sent = t - delay.min(t);
        let at_switch = t;
        let tx = at_switch + SWITCH_TURNAROUND_NS + jitter;
        let back = tx + delay;
        let t2 = u128::from(at_switch + ingress);
        let t3 = u128::from(tx - egress);
        let mac = node_mac(NODES[node]);
        self.push(at_switch, port, mac, pdelay_req(node_id, seq));
        self.push(
            tx,
            port,
            SWITCH_MAC,
            pdelay_resp(switch_id, node_id, seq, ingress, t2),
        );
        self.push(
            tx + FOLLOW_UP_AFTER_NS,
            port,
            SWITCH_MAC,
            pdelay_resp_follow_up(switch_id, node_id, seq, egress, t3),
        );
        if node == GM {
            return;
        }
        let link = &mut self.links[node];
        let t1 = link.clock.time_at(sent as f64) + n1;
        let t4 = link.clock.time_at(back as f64) + n4;
        // IEEE 1588 11.4.3: turnaround = (t3 − t2) + both correction fields.
        let turnaround = (t3 as f64 - t2 as f64) + ingress as f64 + egress as f64;
        link.clock.path_delay_sample(((t4 - t1) - turnaround) / 2.0);
    }

    /// PT-006: the grandmaster's Announce.
    fn announce(&mut self, t: u64) {
        if self.links[GM].paused {
            return;
        }
        let seq = self.announce_seq;
        self.announce_seq = crate::next_id(seq);
        let source = Self::gm_identity();
        self.push(
            t,
            NODES[GM].port,
            node_mac(NODES[GM]),
            PtpMessage {
                domain: 0,
                sequence_id: seq,
                correction_ns: 0,
                source,
                log_message_interval: 0,
                body: PtpBody::Announce(AnnounceBody {
                    current_utc_offset: 37,
                    priority1: 246,
                    clock_class: 248,
                    clock_accuracy: 0xFE,
                    offset_scaled_log_variance: 0x4100,
                    priority2: 248,
                    grandmaster_identity: source.clock_identity,
                    steps_removed: 0,
                    time_source: 0xA0,
                }),
            },
        );
    }
}

fn pdelay_req(source: PortIdentity, seq: u16) -> PtpMessage {
    PtpMessage {
        domain: 0,
        sequence_id: seq,
        correction_ns: 0,
        source,
        log_message_interval: 0,
        body: PtpBody::PdelayReq,
    }
}

fn pdelay_resp(
    source: PortIdentity,
    requesting: PortIdentity,
    seq: u16,
    correction: u64,
    t2: u128,
) -> PtpMessage {
    PtpMessage {
        domain: 0,
        sequence_id: seq,
        correction_ns: correction as i64,
        source,
        log_message_interval: 0x7f,
        body: PtpBody::PdelayResp {
            request_receipt_ns: t2,
            requesting,
        },
    }
}

fn pdelay_resp_follow_up(
    source: PortIdentity,
    requesting: PortIdentity,
    seq: u16,
    correction: u64,
    t3: u128,
) -> PtpMessage {
    PtpMessage {
        domain: 0,
        sequence_id: seq,
        correction_ns: correction as i64,
        source,
        log_message_interval: 0x7f,
        body: PtpBody::PdelayRespFollowUp {
            response_origin_ns: t3,
            requesting,
        },
    }
}

/// PT-003: writes the sample stamp into the last [`STAMP_LEN`] bytes of a
/// sensor payload (u64 big-endian ns of PTP time).
pub fn write_stamp(payload: &mut [u8], stamp_ns: u64) {
    if let Some(start) = payload.len().checked_sub(STAMP_LEN) {
        payload[start..].copy_from_slice(&stamp_ns.to_be_bytes());
    }
}
