//! SD-002, SD-003, SD-004, SD-007: the SOME/IP-SD server and client
//! lifecycle of the sensor-fusion scenario, one simulated millisecond at a
//! time (the accelerated and the wall-clock paths call the same code).
//!
//! - Server (every node, one service instance each): a seeded initial wait of
//!   10–100 ms, a repetition phase of three offers spaced 30, 60 and 120 ms,
//!   then cyclic offers every second with TTL 3 s.
//! - Client: Find for every wanted service not yet offered, on the same
//!   initial-wait and repetition cadence (a client has no cyclic Find).
//!   Every offer seen is answered 1 ms later by a unicast Subscribe (TTL 3 s),
//!   which renews the subscription long before its TTL.
//! - The server answers 1 ms later with SubscribeAck (TTL 3 s), or with a
//!   Nack (Ack with TTL 0) for an eventgroup it does not provide: fusion asks
//!   the lidar for the configured bad eventgroup 2 along with eventgroup 1.
//! - Events of a service flow only while at least one subscriber holds an
//!   acknowledged, unexpired subscription (`events_allowed`); events are
//!   still sent to the scenario's broadcast address, so the gate is per
//!   service, not per subscriber.
//! - Faults (`--fault VERB:NODE@SECONDS`, a scenario file's `faults`, the
//!   control channel): `stop_offer` sends a StopOffer (TTL 0) and ends the
//!   node's subscriptions, `resume_offer` offers again from a fresh initial
//!   wait, `pause_node` makes the node's SD and events fall silent (its
//!   services then die by TTL) until `resume_node` (offer at once),
//!   `reboot_node` restarts its SD: session id 1, reboot flag, a new initial
//!   wait; its subscriptions are forgotten on both sides and relearned.
//! - Each node has its own SD session counter (all its SD messages); the
//!   reboot flag stays set until that counter wraps.

use crate::{ip_frame, ip_frame_to, node_mac, standard_traffic::ScheduledFrame, NODES};
use radeau_proto::{
    sd::{self, SdEntry},
    someip,
};
use std::collections::BTreeMap;

pub const INITIAL_WAIT_MIN_MS: u64 = 10;
pub const INITIAL_WAIT_MAX_MS: u64 = 100;
pub const REPETITION_BASE_MS: u64 = 30;
pub const REPETITIONS_MAX: u32 = 3;
pub const CYCLIC_OFFER_MS: u64 = 1000;
pub const OFFER_TTL_S: u32 = 3;
pub const SUBSCRIBE_TTL_S: u32 = 3;
pub const ANSWER_DELAY_MS: u64 = 1;
/// The eventgroup every server provides.
pub const EVENTGROUP: u16 = 1;
/// SD-003: the configured bad eventgroup; subscribing to it gets a Nack.
pub const BAD_EVENTGROUP: u16 = 2;
pub const SD_MULTICAST: [u8; 4] = [224, 244, 224, 245];

const CAMERA: usize = 0;
const RADAR: usize = 1;
const LIDAR: usize = 2;
const DYNAMICS: usize = 3;
const FUSION: usize = 4;

/// (client node, server node, eventgroup): fusion consumes the four sensor
/// services (and asks the lidar for the bad eventgroup), dynamics consumes
/// fusion's objects.
pub const SUBSCRIPTIONS: [(usize, usize, u16); 6] = [
    (FUSION, CAMERA, EVENTGROUP),
    (FUSION, RADAR, EVENTGROUP),
    (FUSION, LIDAR, EVENTGROUP),
    (FUSION, LIDAR, BAD_EVENTGROUP),
    (FUSION, DYNAMICS, EVENTGROUP),
    (DYNAMICS, FUSION, EVENTGROUP),
];

pub const NODE_NAMES: [&str; 5] = ["camera", "radar", "lidar", "dynamics", "fusion"];

/// The fault verbs (§7). Scripted with `--fault`, listed in a scenario file
/// (NS-006) or sent over the control channel (NS-005); every path ends in a
/// `Fault` applied at its millisecond by the SD lifecycle, the gPTP domain
/// and the switch (`faults::SwitchFaults`), each taking the verbs it owns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultKind {
    /// StopOffer (TTL 0); the node's subscriptions end, its events stop.
    StopOffer,
    /// Offers again from a fresh initial wait and repetition phase.
    ResumeOffer,
    /// The node falls silent: SD, events, gPTP and every other frame of its
    /// switch port.
    PauseNode,
    /// A paused node continues where it stopped: offers at once, its clock
    /// is disciplined again.
    ResumeNode,
    /// SD restart (session 1, reboot flag) and a fresh clock.
    RebootNode,
    /// The next `count` events of the node's service are lost.
    DropEvents { count: u32 },
    /// Events of the node's service leave `delay_ms` late for `duration_ms`.
    DelayEvents { delay_ms: u64, duration_ms: u64 },
    /// PT-002 / NV-003: the node's clock steps by `ns`.
    ClockStep { ns: i64 },
    /// The node's free-running frequency error changes by `ppb`.
    ClockDrift { ppb: i64 },
    /// Every frame of switch port `node + 1` is lost for `ms`.
    LinkFlap { ms: u64 },
    /// CN-040: a CAN message is not sent for `duration_ms`. `Fault::node` of
    /// the CAN message faults is its index in the CAN schedule.
    CanMissing { duration_ms: u64 },
    /// The message repeats its last data.
    CanStuck { duration_ms: u64 },
    /// The message is sent every `cycle_ms`.
    CanCycle { cycle_ms: u64, duration_ms: u64 },
    /// `count` error frames; `Fault::node` is the channel.
    CanErrorBurst { count: u32 },
}

impl FaultKind {
    /// A fault of the CAN buses, which SD, gPTP and the switch do not see.
    pub fn is_can(&self) -> bool {
        matches!(
            self,
            FaultKind::CanMissing { .. }
                | FaultKind::CanStuck { .. }
                | FaultKind::CanCycle { .. }
                | FaultKind::CanErrorBurst { .. }
        )
    }

    pub fn verb(&self) -> &'static str {
        match self {
            FaultKind::StopOffer => "stop_offer",
            FaultKind::ResumeOffer => "resume_offer",
            FaultKind::PauseNode => "pause_node",
            FaultKind::ResumeNode => "resume_node",
            FaultKind::RebootNode => "reboot_node",
            FaultKind::DropEvents { .. } => "drop_events",
            FaultKind::DelayEvents { .. } => "delay_events",
            FaultKind::ClockStep { .. } => "clock_step",
            FaultKind::ClockDrift { .. } => "clock_drift",
            FaultKind::LinkFlap { .. } => "link_flap",
            FaultKind::CanMissing { .. } => "can_missing",
            FaultKind::CanStuck { .. } => "can_stuck",
            FaultKind::CanCycle { .. } => "can_cycle",
            FaultKind::CanErrorBurst { .. } => "can_error_burst",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    pub kind: FaultKind,
    /// Node index (`NODE_NAMES`); for `link_flap` the switch port − 1, so
    /// 5 is the tester port.
    pub node: usize,
    pub at_ms: u64,
}

/// Parses `VERB:NODE@SECONDS`, e.g. `pause_node:camera@8` or
/// `stop_offer:radar@6.5`. The verbs without arguments, and `clock_step`
/// with its default +500 µs.
pub fn parse_fault(text: &str) -> Result<Fault, String> {
    let usage = || {
        format!(
            "invalid fault {text:?}: expected VERB:NODE@SECONDS with VERB stop_offer, resume_offer, pause_node, resume_node, reboot_node or clock_step and NODE one of {} (clock_step: not fusion, the grandmaster)",
            NODE_NAMES.join(", ")
        )
    };
    let (verb, rest) = text.split_once(':').ok_or_else(usage)?;
    let (node, at) = rest.split_once('@').ok_or_else(usage)?;
    let kind = match verb {
        "stop_offer" => FaultKind::StopOffer,
        "resume_offer" => FaultKind::ResumeOffer,
        "pause_node" => FaultKind::PauseNode,
        "resume_node" => FaultKind::ResumeNode,
        "reboot_node" => FaultKind::RebootNode,
        "clock_step" => FaultKind::ClockStep {
            ns: crate::gptp_clock::CLOCK_STEP_NS as i64,
        },
        _ => return Err(usage()),
    };
    let node = NODE_NAMES
        .iter()
        .position(|name| *name == node)
        .ok_or_else(usage)?;
    if matches!(kind, FaultKind::ClockStep { .. }) && node == FUSION {
        return Err(usage());
    }
    let seconds: f64 = at.parse().map_err(|_| usage())?;
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(usage());
    }
    Ok(Fault {
        kind,
        node,
        at_ms: (seconds * 1000.0).round() as u64,
    })
}

/// The SD state of one node, for the control channel's listings.
pub struct NodeSdState {
    pub paused: bool,
    pub offering: bool,
    pub events_flowing: bool,
    /// Acknowledged, unexpired subscribers (client node, eventgroup).
    pub subscribers: Vec<(usize, u16)>,
}

/// One node's SD instance: its server schedule, its client Find schedule
/// and, as a server, its acknowledged subscribers.
#[derive(Clone, Debug)]
struct NodeSd {
    session: u16,
    reboot: bool,
    paused: bool,
    offering: bool,
    /// Next offer (or `None` after a StopOffer) and offers sent so far.
    next_offer_ms: Option<u64>,
    offers: u32,
    next_find_ms: Option<u64>,
    finds: u32,
    /// (client, eventgroup, expiry ms) of acknowledged subscriptions.
    subscribers: Vec<(usize, u16, u64)>,
    /// Client side: servers whose offer this node saw and still trusts.
    seen: [bool; 5],
}

impl NodeSd {
    fn start(at_ms: u64, wait: u64) -> Self {
        Self {
            session: 1,
            reboot: true,
            paused: false,
            offering: true,
            next_offer_ms: Some(at_ms + wait),
            offers: 0,
            next_find_ms: Some(at_ms + wait),
            finds: 0,
            subscribers: Vec::new(),
            seen: [false; 5],
        }
    }
}

#[derive(Clone, Debug)]
enum Pending {
    Subscribe { client: usize, server: usize },
    Answer { server: usize, client: usize },
}

pub struct SdLifecycle {
    seed: u64,
    nodes: Vec<NodeSd>,
    restarts: [u64; 5],
    resumes: [u64; 5],
    pending: Vec<(u64, Pending)>,
    faults: Vec<Fault>,
}

/// SD-007: the seeded initial wait of node `node`'s `epoch`-th start.
pub fn initial_wait_ms(seed: u64, node: usize, epoch: u64) -> u64 {
    let mut x = seed ^ ((node as u64 + 1) << 32) ^ epoch.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    // splitmix64
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    INITIAL_WAIT_MIN_MS + x % (INITIAL_WAIT_MAX_MS - INITIAL_WAIT_MIN_MS + 1)
}

/// SD-007: the delay after the `sent`-th message of a server (or client)
/// schedule: 30, 60, 120 ms through the repetition phase, then the cyclic
/// period (servers) or `None` (clients stop finding).
fn after(sent: u32, cyclic: bool) -> Option<u64> {
    if sent <= REPETITIONS_MAX {
        Some(REPETITION_BASE_MS << (sent - 1))
    } else if cyclic {
        Some(CYCLIC_OFFER_MS)
    } else {
        None
    }
}

impl SdLifecycle {
    pub fn new(seed: u64, mut faults: Vec<Fault>) -> Self {
        faults.retain(|fault| !fault.kind.is_can() && fault.node < NODES.len());
        faults.sort_by_key(|fault| fault.at_ms);
        Self {
            seed,
            nodes: (0..NODES.len())
                .map(|node| NodeSd::start(0, initial_wait_ms(seed, node, 0)))
                .collect(),
            restarts: [0; 5],
            resumes: [0; 5],
            pending: Vec::new(),
            faults,
        }
    }

    /// NS-005: a fault from the control channel, applied at its `at_ms`
    /// (the next simulated millisecond).
    pub fn inject(&mut self, fault: Fault) {
        if fault.node >= self.nodes.len() {
            return;
        }
        let at = self.faults.partition_point(|f| f.at_ms <= fault.at_ms);
        self.faults.insert(at, fault);
    }

    pub fn state(&self, node: usize, ms: u64) -> NodeSdState {
        let sd = &self.nodes[node];
        NodeSdState {
            paused: sd.paused,
            offering: sd.offering,
            events_flowing: self.events_allowed(node, ms),
            subscribers: sd
                .subscribers
                .iter()
                .filter(|(_, _, expiry)| *expiry > ms)
                .map(|(client, eventgroup, _)| (*client, *eventgroup))
                .collect(),
        }
    }

    /// SD-003: whether node `node` may send its events at `ms`: it offers and
    /// at least one subscriber holds an acknowledged, unexpired subscription.
    pub fn events_allowed(&self, node: usize, ms: u64) -> bool {
        let sd = &self.nodes[node];
        !sd.paused
            && sd.offering
            && sd
                .subscribers
                .iter()
                .any(|(_, eventgroup, expiry)| *eventgroup == EVENTGROUP && *expiry > ms)
    }

    /// The SD frames of millisecond `ms`, in a deterministic order.
    pub fn frames_at(&mut self, ms: u64, ident: &mut u16) -> Vec<ScheduledFrame> {
        // (sender, unicast destination or None for the SD multicast group)
        let mut outbox: BTreeMap<(usize, Option<usize>), Vec<SdEntry>> = BTreeMap::new();

        while self.faults.first().is_some_and(|fault| fault.at_ms <= ms) {
            let fault = self.faults.remove(0);
            self.apply(fault, ms, &mut outbox);
        }
        for sd in &mut self.nodes {
            sd.subscribers.retain(|(_, _, expiry)| *expiry > ms);
        }

        for node in 0..self.nodes.len() {
            if self.nodes[node].paused {
                continue;
            }
            // Server: offer on the initial-wait / repetition / cyclic schedule.
            if self.nodes[node].offering && self.nodes[node].next_offer_ms == Some(ms) {
                outbox
                    .entry((node, None))
                    .or_default()
                    .push(offer_entry(node, OFFER_TTL_S));
                let sd = &mut self.nodes[node];
                sd.offers += 1;
                sd.next_offer_ms = after(sd.offers, true).map(|delay| ms + delay);
                // Every live client that wants this service subscribes.
                let mut clients: Vec<usize> = SUBSCRIPTIONS
                    .iter()
                    .filter(|(client, server, _)| *server == node && !self.nodes[*client].paused)
                    .map(|(client, _, _)| *client)
                    .collect();
                clients.dedup();
                for client in clients {
                    self.nodes[client].seen[node] = true;
                    self.pending.push((
                        ms + ANSWER_DELAY_MS,
                        Pending::Subscribe {
                            client,
                            server: node,
                        },
                    ));
                }
            }
            // Client: Find what is still unseen, initial wait + repetitions.
            if self.nodes[node].next_find_ms == Some(ms) {
                let mut wanted: Vec<usize> = SUBSCRIPTIONS
                    .iter()
                    .filter(|(client, server, _)| {
                        *client == node && !self.nodes[node].seen[*server]
                    })
                    .map(|(_, server, _)| *server)
                    .collect();
                wanted.dedup();
                let sd = &mut self.nodes[node];
                sd.finds += 1;
                sd.next_find_ms = after(sd.finds, false).map(|delay| ms + delay);
                if wanted.is_empty() {
                    sd.next_find_ms = None;
                }
                for server in wanted {
                    outbox
                        .entry((node, None))
                        .or_default()
                        .push(find_entry(server));
                }
            }
        }

        let due: Vec<Pending> = {
            let (due, later): (Vec<_>, Vec<_>) =
                self.pending.drain(..).partition(|(at, _)| *at <= ms);
            self.pending = later;
            due.into_iter().map(|(_, pending)| pending).collect()
        };
        for pending in due {
            match pending {
                Pending::Subscribe { client, server } => {
                    if self.nodes[client].paused || !self.nodes[client].seen[server] {
                        continue;
                    }
                    let entries = outbox.entry((client, Some(server))).or_default();
                    for (_, _, eventgroup) in SUBSCRIPTIONS
                        .iter()
                        .filter(|(c, s, _)| *c == client && *s == server)
                    {
                        entries.push(SdEntry::eventgroup(
                            sd::ENTRY_SUBSCRIBE_EVENTGROUP,
                            NODES[server].service,
                            1,
                            1,
                            SUBSCRIBE_TTL_S,
                            *eventgroup,
                        ));
                    }
                    self.pending
                        .push((ms + ANSWER_DELAY_MS, Pending::Answer { server, client }));
                }
                Pending::Answer { server, client } => {
                    let sd = &self.nodes[server];
                    if sd.paused || !sd.offering || self.nodes[client].paused {
                        continue;
                    }
                    let expiry = ms + u64::from(SUBSCRIBE_TTL_S) * 1000;
                    let mut entries = Vec::new();
                    for (_, _, eventgroup) in SUBSCRIPTIONS
                        .iter()
                        .filter(|(c, s, _)| *c == client && *s == server)
                    {
                        let ok = *eventgroup == EVENTGROUP;
                        entries.push(SdEntry::eventgroup(
                            sd::ENTRY_SUBSCRIBE_EVENTGROUP_ACK,
                            NODES[server].service,
                            1,
                            1,
                            if ok { SUBSCRIBE_TTL_S } else { 0 },
                            *eventgroup,
                        ));
                        if ok {
                            let subscribers = &mut self.nodes[server].subscribers;
                            subscribers.retain(|(c, e, _)| !(*c == client && *e == *eventgroup));
                            subscribers.push((client, *eventgroup, expiry));
                        }
                    }
                    outbox
                        .entry((server, Some(client)))
                        .or_default()
                        .extend(entries);
                }
            }
        }

        let mut frames = Vec::new();
        for ((sender, destination), entries) in outbox {
            if entries.is_empty() {
                continue;
            }
            frames.push(ScheduledFrame {
                port: NODES[sender].port,
                frame: self.message(sender, destination, &entries, ident),
            });
        }
        frames
    }

    fn apply(
        &mut self,
        fault: Fault,
        ms: u64,
        outbox: &mut BTreeMap<(usize, Option<usize>), Vec<SdEntry>>,
    ) {
        let node = fault.node;
        match fault.kind {
            FaultKind::StopOffer => {
                if self.nodes[node].offering && !self.nodes[node].paused {
                    outbox
                        .entry((node, None))
                        .or_default()
                        .push(offer_entry(node, 0));
                }
                let sd = &mut self.nodes[node];
                sd.offering = false;
                sd.next_offer_ms = None;
                sd.subscribers.clear();
                for other in &mut self.nodes {
                    other.seen[node] = false;
                }
            }
            FaultKind::ResumeOffer => {
                let sd = &self.nodes[node];
                if !sd.offering {
                    self.resumes[node] += 1;
                    // A fresh epoch of the seeded initial wait, apart from
                    // the reboot epochs.
                    let wait = initial_wait_ms(self.seed, node, (1 << 32) + self.resumes[node]);
                    let sd = &mut self.nodes[node];
                    sd.offering = true;
                    sd.offers = 0;
                    sd.next_offer_ms = Some(ms + wait);
                }
            }
            FaultKind::PauseNode => self.nodes[node].paused = true,
            FaultKind::ResumeNode => {
                let sd = &mut self.nodes[node];
                if sd.paused {
                    sd.paused = false;
                    // The cyclic offer it missed goes out at once.
                    if sd.offering {
                        sd.next_offer_ms = Some(ms);
                    }
                }
            }
            FaultKind::DropEvents { .. }
            | FaultKind::DelayEvents { .. }
            | FaultKind::ClockStep { .. }
            | FaultKind::ClockDrift { .. }
            | FaultKind::LinkFlap { .. }
            | FaultKind::CanMissing { .. }
            | FaultKind::CanStuck { .. }
            | FaultKind::CanCycle { .. }
            | FaultKind::CanErrorBurst { .. } => {}
            FaultKind::RebootNode => {
                self.restarts[node] += 1;
                let wait = initial_wait_ms(self.seed, node, self.restarts[node]);
                self.nodes[node] = NodeSd::start(ms, wait);
                // Servers see the reboot flag on its next message and drop
                // what it had subscribed; its pending answers are void.
                for other in &mut self.nodes {
                    other.subscribers.retain(|(client, _, _)| *client != node);
                    other.seen[node] = false;
                }
                self.pending.retain(|(_, pending)| match pending {
                    Pending::Subscribe { client, server } | Pending::Answer { server, client } => {
                        *client != node && *server != node
                    }
                });
            }
        }
    }

    fn message(
        &mut self,
        sender: usize,
        destination: Option<usize>,
        entries: &[SdEntry],
        ident: &mut u16,
    ) -> Vec<u8> {
        let sd = &mut self.nodes[sender];
        let flags = if sd.reboot { sd::FLAG_REBOOT } else { 0 } | sd::FLAG_UNICAST;
        let session = sd.session;
        sd.session = crate::next_id(session);
        if sd.session < session {
            // SD-004: the reboot flag clears when the session id wraps.
            sd.reboot = false;
        }
        let mut body = Vec::new();
        sd::build_entries(flags, entries, &mut body);
        let mut message = Vec::new();
        someip::build(
            &someip::SomeIpHeader {
                service_id: someip::SD_SERVICE_ID,
                method_id: someip::SD_METHOD_ID,
                length: 0,
                client_id: 0,
                session_id: session,
                protocol_version: 1,
                interface_version: 1,
                message_type: someip::MSG_NOTIFICATION,
                return_code: 0,
            },
            &body,
            &mut message,
        );
        let node = NODES[sender];
        match destination {
            None => ip_frame(node, SD_MULTICAST, &message, ident),
            Some(peer) => ip_frame_to(node, NODES[peer].ip, node_mac(NODES[peer]), &message, ident),
        }
    }
}

fn offer_entry(node: usize, ttl: u32) -> SdEntry {
    SdEntry {
        entry_type: sd::ENTRY_OFFER_SERVICE,
        service_id: NODES[node].service,
        instance_id: 1,
        major_version: 1,
        ttl,
        minor_version: 0,
    }
}

fn find_entry(server: usize) -> SdEntry {
    SdEntry {
        entry_type: sd::ENTRY_FIND_SERVICE,
        service_id: NODES[server].service,
        instance_id: 0xffff,
        major_version: 0xff,
        ttl: OFFER_TTL_S,
        minor_version: 0xffff_ffff,
    }
}
