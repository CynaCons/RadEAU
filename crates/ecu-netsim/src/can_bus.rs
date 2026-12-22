//! CN-040: the two CAN buses of the simulated vehicle. Channel 0 is the
//! 500 kbit/s classical bus of `vehicle-chassis.dbc`, channel 1 the CAN FD bus
//! of `vehicle-powertrain-fd.dbc`: every message with a cycle time is sent on
//! it, with values that depend on the time alone. The gateway repeats what
//! `VehicleMotion` carried on SOME/IP (`VehicleDynamics`).

use crate::sd_lifecycle::{Fault, FaultKind};
use radeau_catalog::{decode_scaled, encode_scaled, from_dbc_bytes, BusMessage, Signal};
use radeau_proto::can::CanFrame;

const CHASSIS: &[u8] = include_bytes!("../../../fixtures/can/vehicle-chassis.dbc");
const POWERTRAIN: &[u8] = include_bytes!("../../../fixtures/can/vehicle-powertrain-fd.dbc");

pub const CHANNELS: usize = 2;
/// Error frame class: protocol violation and bus error (SocketCAN).
const ERROR_CLASS: u32 = 0x88;
/// What the gateway repeats on SOME/IP.
const GATEWAY_MESSAGE: &str = "VehicleMotion";

/// One scheduled message and the faults on it.
struct Scheduled {
    channel: u8,
    message: BusMessage,
    /// Signal order for encoding: selectors before what they select.
    order: Vec<usize>,
    due: u64,
    count: u64,
    /// The data last sent.
    last: Vec<u8>,
    missing_until: u64,
    stuck_until: u64,
    /// (cycle ms, until ms).
    cycle: (u64, u64),
}

pub struct CanBus {
    messages: Vec<Scheduled>,
    /// Error frames still to send per channel, one a millisecond.
    errors: [u32; CHANNELS],
    faults: Vec<Fault>,
    /// (signal name, value) of the last `VehicleMotion` sent.
    motion: Vec<(String, f64)>,
}

fn depth(signal: &Signal) -> usize {
    signal.mux.as_ref().map_or(0, |m| 1 + depth(&m.selector))
}

/// The built-in schedule's messages: (channel, message).
fn scheduled() -> Vec<(u8, BusMessage)> {
    [CHASSIS, POWERTRAIN]
        .iter()
        .enumerate()
        .flat_map(|(channel, bytes)| {
            let (db, _) = from_dbc_bytes("vehicle", bytes).expect("the committed DBC is valid");
            db.messages
                .into_iter()
                .filter(|m| m.cycle_ms.is_some_and(|c| c > 0))
                .map(move |m| (channel as u8, m))
        })
        .collect()
}

/// The names a fault may name, in schedule order.
pub fn message_names() -> Vec<String> {
    scheduled().into_iter().map(|(_, m)| m.name).collect()
}

/// The values the vehicle has at `ms`, by signal name; other signals follow
/// their width.
fn value(signal: &Signal, ms: u64, count: u64) -> f64 {
    let t = ms as f64 / 1000.0;
    let speed = 20.0 + 8.0 * (t / 2.0).sin();
    match signal.name.as_str() {
        "VehicleSpeed" => speed,
        "YawRate" => 0.15 * (t / 2.0).sin(),
        "AccelX" => 4.0 * (t / 2.0).cos(),
        "AccelY" => 0.6 * (t / 3.0).sin(),
        "Angle" => 90.0 * (t / 3.0).sin(),
        n if n.starts_with("WheelSpeed") => {
            let side = if n.ends_with("Left") { -0.4 } else { 0.4 };
            speed * 3.6 + side * (t / 3.0).sin()
        }
        n if n.ends_with("Counter") => {
            let width = signal.bits.map_or(8, |b| b.bit_len.min(32));
            (count % (1u64 << width)) as f64 * signal.factor + signal.offset
        }
        _ => {
            // A slow wave around the middle of what the slice can hold.
            let width = signal.bits.map_or(8, |b| b.bit_len.min(24));
            if width == 1 {
                return signal.factor + signal.offset;
            }
            let span = ((1u64 << width) - 1) as f64;
            let wave = (t / 4.0 + f64::from(signal.bits.map_or(0, |b| b.bit_offset))).sin();
            let signed = matches!(
                signal.base,
                radeau_catalog::BaseType::I8
                    | radeau_catalog::BaseType::S16
                    | radeau_catalog::BaseType::I32
                    | radeau_catalog::BaseType::I64
            );
            let raw = if signed {
                (span * 0.1 * wave).round()
            } else {
                (span * (0.3 + 0.1 * wave)).round()
            };
            raw * signal.factor + signal.offset
        }
    }
}

/// The data of `message` at `ms`, its `count`-th time.
fn payload(message: &BusMessage, order: &[usize], ms: u64, count: u64) -> Vec<u8> {
    let mut data = vec![0u8; usize::from(message.length)];
    for &i in order {
        let signal = &message.signals[i];
        // A selector steps through the values something is selected by.
        let selects: Vec<u64> = message
            .signals
            .iter()
            .filter_map(|s| s.mux.as_ref())
            .filter(|m| *m.selector == *signal)
            .flat_map(|m| m.ranges.iter().map(|r| r.0))
            .collect();
        let physical = if selects.is_empty() {
            value(signal, ms, count)
        } else {
            let mut values = selects;
            values.sort_unstable();
            values.dedup();
            values[(count % values.len() as u64) as usize] as f64 * signal.factor + signal.offset
        };
        encode_scaled(signal, physical, &mut data);
    }
    data
}

fn record(frame: CanFrame<'_>) -> Vec<u8> {
    let mut out = Vec::new();
    frame.build(&mut out);
    out
}

impl CanBus {
    pub fn new(faults: &[Fault]) -> Self {
        let messages = scheduled()
            .into_iter()
            .enumerate()
            .map(|(i, (channel, message))| {
                let mut order: Vec<usize> = (0..message.signals.len()).collect();
                order.sort_by_key(|&s| depth(&message.signals[s]));
                Scheduled {
                    channel,
                    // Spread the first frames, so a cycle is not one burst.
                    due: i as u64 % 10,
                    message,
                    order,
                    count: 0,
                    last: Vec::new(),
                    missing_until: 0,
                    stuck_until: 0,
                    cycle: (0, 0),
                }
            })
            .collect();
        let mut faults: Vec<Fault> = faults.iter().copied().filter(|f| f.kind.is_can()).collect();
        faults.sort_by_key(|f| f.at_ms);
        Self {
            messages,
            errors: [0; CHANNELS],
            faults,
            motion: Vec::new(),
        }
    }

    pub fn inject(&mut self, fault: Fault) {
        let at = self.faults.partition_point(|f| f.at_ms <= fault.at_ms);
        self.faults.insert(at, fault);
    }

    /// Faults scheduled but not yet applied.
    pub fn pending(&self) -> &[Fault] {
        &self.faults
    }

    /// What the gateway repeats on SOME/IP.
    pub fn gateway(&self) -> &[(String, f64)] {
        &self.motion
    }

    fn apply(&mut self, ms: u64) {
        while self.faults.first().is_some_and(|f| f.at_ms <= ms) {
            let fault = self.faults.remove(0);
            match fault.kind {
                FaultKind::CanErrorBurst { count } => {
                    if let Some(left) = self.errors.get_mut(fault.node) {
                        *left = left.saturating_add(count);
                    }
                }
                kind => {
                    let Some(m) = self.messages.get_mut(fault.node) else {
                        continue;
                    };
                    match kind {
                        FaultKind::CanMissing { duration_ms } => {
                            m.missing_until = ms.saturating_add(duration_ms)
                        }
                        FaultKind::CanStuck { duration_ms } => {
                            m.stuck_until = ms.saturating_add(duration_ms)
                        }
                        FaultKind::CanCycle {
                            cycle_ms,
                            duration_ms,
                        } => {
                            m.cycle = (cycle_ms, ms.saturating_add(duration_ms));
                            m.due = m.due.min(ms.saturating_add(cycle_ms));
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// The frames due at millisecond `ms`: (channel, link type 227 record).
    pub fn frames_at(&mut self, ms: u64) -> Vec<(u8, Vec<u8>)> {
        self.apply(ms);
        let mut out = Vec::new();
        for (channel, left) in self.errors.iter_mut().enumerate() {
            if *left > 0 {
                *left -= 1;
                out.push((
                    channel as u8,
                    record(CanFrame {
                        id: ERROR_CLASS,
                        extended: false,
                        remote: false,
                        error: true,
                        fd: false,
                        brs: false,
                        esi: false,
                        len: 8,
                        data: &[0; 8],
                    }),
                ));
            }
        }
        for m in &mut self.messages {
            if ms < m.due {
                continue;
            }
            let cycle = if ms < m.cycle.1 {
                m.cycle.0
            } else {
                u64::from(m.message.cycle_ms.unwrap_or(100))
            };
            m.due = ms + cycle.max(1);
            if ms < m.missing_until {
                continue;
            }
            if ms >= m.stuck_until || m.last.is_empty() {
                m.last = payload(&m.message, &m.order, ms, m.count);
            }
            m.count += 1;
            if m.message.name == GATEWAY_MESSAGE {
                self.motion = m
                    .message
                    .signals
                    .iter()
                    .filter_map(|s| Some((s.name.clone(), decode_scaled(s, &m.last)?)))
                    .collect();
            }
            let extended = m.message.frame & 0x8000_0000 != 0;
            out.push((
                m.channel,
                record(CanFrame {
                    id: m.message.frame & 0x1FFF_FFFF,
                    extended,
                    remote: false,
                    error: false,
                    fd: m.message.fd,
                    brs: m.message.fd,
                    esi: false,
                    len: m.message.length,
                    data: &m.last,
                }),
            ));
        }
        out
    }
}
