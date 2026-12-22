//! NS-005: the fault verbs that act on the virtual switch, where every frame
//! passes on its way to the monitor link: `drop_events`, `delay_events`,
//! `link_flap` and the switch side of `pause_node` / `resume_node` (a paused
//! node's port carries nothing). The SD lifecycle and the gPTP domain take
//! the verbs they own (`sd_lifecycle`, `gptp_clock`).
//!
//! - `drop_events` loses the next `count` events of a service: UDP SOME/IP
//!   notifications of the service sent from its node's port (SOME/IP-TP
//!   segments excepted, so no message is cut in half).
//! - `delay_events` holds those events `delay_ms` and lets them out with
//!   their switch time moved by as much, for `duration_ms`.
//! - `link_flap` loses every frame entering the switch on the port for `ms`.
//!   The nodes do not see the loss: their state machines run on.

use crate::{
    fusion::Inputs,
    monitor::Record,
    sd_lifecycle::{Fault, FaultKind},
    topology::NODES,
};
use radeau_proto::{
    ethernet::{EthernetFrame, ETHERTYPE_IPV4},
    ipv4::{Ipv4Packet, PROTOCOL_UDP},
    someip,
    udp::UdpDatagram,
};

/// Switch ports: the five nodes and the tester.
pub const PORTS: usize = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub events_dropped: u64,
    pub events_delayed: u64,
    pub lost_link_flap: u64,
    pub lost_paused: u64,
}

#[derive(Default)]
pub struct SwitchFaults {
    faults: Vec<Fault>,
    paused: [bool; PORTS],
    /// Port `i + 1` is down until this switch time, ns.
    flap_until: [u64; PORTS],
    drop_left: [u32; 5],
    /// (delay ns, until switch time ns) per node's service.
    delay: [(u64, u64); 5],
    held: Vec<Record>,
    /// NS-008: what reached the fusion ECU.
    pub(crate) inputs: Inputs,
    pub counters: Counters,
}

impl SwitchFaults {
    pub fn new(faults: &[Fault]) -> Self {
        let mut faults: Vec<Fault> = faults.to_vec();
        faults.sort_by_key(|fault| fault.at_ms);
        Self {
            faults,
            ..Self::default()
        }
    }

    pub fn inject(&mut self, fault: Fault) {
        let at = self.faults.partition_point(|f| f.at_ms <= fault.at_ms);
        self.faults.insert(at, fault);
    }

    /// Applies the faults due at millisecond `ms`.
    pub fn tick(&mut self, ms: u64) {
        let t = ms.saturating_mul(1_000_000);
        while self.faults.first().is_some_and(|fault| fault.at_ms <= ms) {
            let fault = self.faults.remove(0);
            let node = fault.node;
            match fault.kind {
                FaultKind::PauseNode if node < PORTS => self.paused[node] = true,
                // A reboot is a node that starts again.
                FaultKind::ResumeNode | FaultKind::RebootNode if node < PORTS => {
                    self.paused[node] = false
                }
                FaultKind::DropEvents { count } if node < 5 => {
                    self.drop_left[node] = self.drop_left[node].saturating_add(count)
                }
                FaultKind::DelayEvents {
                    delay_ms,
                    duration_ms,
                } if node < 5 => {
                    self.delay[node] = (
                        delay_ms.saturating_mul(1_000_000),
                        t.saturating_add(duration_ms.saturating_mul(1_000_000)),
                    )
                }
                FaultKind::LinkFlap { ms: down } if node < PORTS => {
                    self.flap_until[node] = t.saturating_add(down.saturating_mul(1_000_000))
                }
                _ => {}
            }
        }
    }

    /// Faults scheduled but not yet applied.
    pub fn pending(&self) -> &[Fault] {
        &self.faults
    }

    pub fn paused(&self, node: usize) -> bool {
        self.paused[node]
    }

    /// (events left to drop, current delay ms) of node `node`'s service at
    /// switch time `t`.
    pub fn service_faults(&self, node: usize, t: u64) -> (u32, u64) {
        let (delay, until) = self.delay[node];
        let delay_ms = if t < until { delay / 1_000_000 } else { 0 };
        (self.drop_left[node], delay_ms)
    }

    /// One frame entering the switch: passed on, lost, or held back.
    pub fn pass(&mut self, record: Record) -> Option<Record> {
        let port = usize::from(record.port).checked_sub(1)?;
        if port < PORTS {
            if self.paused[port] {
                self.counters.lost_paused += 1;
                return None;
            }
            if record.time < self.flap_until[port] {
                self.counters.lost_link_flap += 1;
                return None;
            }
        }
        if port < 5 && is_event_of(&record, port) {
            if self.drop_left[port] > 0 {
                self.drop_left[port] -= 1;
                self.counters.events_dropped += 1;
                return None;
            }
            let (delay, until) = self.delay[port];
            if delay > 0 && record.time < until {
                let mut late = record;
                late.time = late.time.saturating_add(delay);
                let at = self.held.partition_point(|held| held.time <= late.time);
                self.held.insert(at, late);
                self.counters.events_delayed += 1;
                return None;
            }
            self.inputs.delivered(port, record.time, &record.frame);
        }
        Some(record)
    }

    /// Held events whose (moved) switch time is at or before `now`.
    pub fn release(&mut self, now: u64) -> Vec<Record> {
        let split = self.held.partition_point(|held| held.time <= now);
        let released: Vec<Record> = self.held.drain(..split).collect();
        // Only events are ever held.
        for record in &released {
            let node = usize::from(record.port).saturating_sub(1);
            self.inputs.delivered(node, record.time, &record.frame);
        }
        released
    }
}

/// Whether `record` is a UDP SOME/IP notification (not a TP segment) of
/// node `node`'s service.
fn is_event_of(record: &Record, node: usize) -> bool {
    let Ok(frame) = EthernetFrame::parse(&record.frame) else {
        return false;
    };
    if frame.ethertype != ETHERTYPE_IPV4 {
        return false;
    }
    let Ok(ip) = Ipv4Packet::parse(frame.payload) else {
        return false;
    };
    if ip.protocol != PROTOCOL_UDP {
        return false;
    }
    let Ok(udp) = UdpDatagram::parse(ip.payload) else {
        return false;
    };
    let Ok((header, _)) = someip::parse(udp.payload) else {
        return false;
    };
    header.service_id == NODES[node].service && header.message_type == someip::MSG_NOTIFICATION
}
