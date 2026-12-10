//! SP-036: the classic traffic profile (`--profile classic`). A classic
//! gateway ECU (10.42.0.40, behind the dynamics port) sends the four events
//! of `fixtures/arxml/classic-gateway-system.arxml` as SOME/IP notifications
//! whose payloads are I-signal I-PDUs:
//!
//! | service | event | PDU | bytes | order | cycle | UDP |
//! |---|---|---|---|---|---|---|
//! | BodyStatus 0x2101 | 0x8001 DoorState | DoorStatePdu | 4 | little | 100 ms | 30600 |
//! | BodyStatus 0x2101 | 0x8002 LightState | LightStatePdu | 3 | big | 200 ms | 30600 |
//! | PowertrainInfo 0x2102 | 0x8001 EngineData | EngineDataPdu | 8 | big | 20 ms | 30601 |
//! | PowertrainInfo 0x2102 | 0x8005 BatteryData | BatteryDataPdu | 6 | little | 100 ms | 30601 |
//!
//! Signals are packed bit by bit from the AUTOSAR start positions here, not
//! from the catalog, so decoding this traffic with the imported extract
//! checks the importer against an independent encoder. Values follow the
//! message count `k` of each event ([`door`], [`light`], [`engine`],
//! [`battery`]).

use crate::{frames::node_mac, next_id, NODES};
use radeau_proto::{
    ethernet::{EthernetFrame, ETHERTYPE_IPV4},
    ipv4::{self, Ipv4Packet},
    someip,
    udp::UdpDatagram,
};

pub(crate) const GATEWAY_IP: [u8; 4] = [10, 42, 0, 40];
const GATEWAY_MAC: [u8; 6] = [0x02, 0x52, 0x41, 0x44, 0, 0x40];
/// Switch port the gateway hangs off (the dynamics port).
const PORT: u16 = 4;

pub(crate) struct ScheduledFrame {
    pub(crate) port: u16,
    pub(crate) frame: Vec<u8>,
}

/// One classic event: ids, cycle, offset in the cycle, UDP port, interface
/// version and its payload builder.
struct Stream {
    service: u16,
    event: u16,
    cycle: u64,
    phase: u64,
    udp: u16,
    version: u8,
    build: fn(u64) -> Vec<u8>,
}

const STREAMS: [Stream; 4] = [
    Stream {
        service: 0x2101,
        event: 0x8001,
        cycle: 100,
        phase: 3,
        udp: 30600,
        version: 1,
        build: door,
    },
    Stream {
        service: 0x2101,
        event: 0x8002,
        cycle: 200,
        phase: 7,
        udp: 30600,
        version: 1,
        build: light,
    },
    Stream {
        service: 0x2102,
        event: 0x8001,
        cycle: 20,
        phase: 1,
        udp: 30601,
        version: 2,
        build: engine,
    },
    Stream {
        service: 0x2102,
        event: 0x8005,
        cycle: 100,
        phase: 53,
        udp: 30601,
        version: 2,
        build: battery,
    },
];

/// Sets `raw`'s `len` bits little endian (Intel): the LSB at `start`
/// (`byte * 8 + bit`, bit 0 the LSB of a byte), counting upwards.
pub(crate) fn pack_le(p: &mut [u8], start: usize, len: usize, raw: u64) {
    for i in 0..len {
        let b = start + i;
        if raw >> i & 1 == 1 {
            p[b / 8] |= 1 << (b % 8);
        }
    }
}

/// Sets `raw`'s `len` bits big endian (Motorola): the MSB at `start`, going
/// down to bit 0 of a byte, then on at bit 7 of the next byte.
pub(crate) fn pack_be(p: &mut [u8], start: usize, len: usize, raw: u64) {
    let mut b = start;
    for i in (0..len).rev() {
        if raw >> i & 1 == 1 {
            p[b / 8] |= 1 << (b % 8);
        }
        b = if b.is_multiple_of(8) {
            (b / 8 + 1) * 8 + 7
        } else {
            b - 1
        };
    }
}

/// DoorStatePdu: front left open `k/10 % 2`, front right `k/25 % 2`, window
/// `k % 101` %, lock state `k/7 % 3`, interior temperature raw `600 + k % 50`
/// (0.1 degC, -40: 20.0..24.9 degC).
pub(crate) fn door(k: u64) -> Vec<u8> {
    let mut p = vec![0; 4];
    pack_le(&mut p, 0, 1, k / 10 % 2);
    pack_le(&mut p, 1, 1, k / 25 % 2);
    pack_le(&mut p, 2, 7, k % 101);
    pack_le(&mut p, 9, 2, k / 7 % 3);
    pack_le(&mut p, 12, 10, 600 + k % 50);
    p
}

/// LightStatePdu: headlamp mode `k/5 % 5`, ambient light raw `k * 37 % 4096`
/// (0.5 lx), fog lamp `k/4 % 2`, dimmer raw `k * 3 % 251` (0.4 %).
pub(crate) fn light(k: u64) -> Vec<u8> {
    let mut p = vec![0; 3];
    pack_be(&mut p, 7, 3, k / 5 % 5);
    pack_be(&mut p, 4, 12, k * 37 % 4096);
    pack_be(&mut p, 8, 1, k / 4 % 2);
    pack_be(&mut p, 23, 8, k * 3 % 251);
    p
}

/// EngineDataPdu: engine speed raw `3200 + (k % 400) * 8` (0.25 rpm: 800 to
/// 1598 rpm), coolant raw 130 (90 degC), throttle raw `k * 7 % 1001` (0.1 %),
/// gear `k/50 % 4`, torque raw `k % 400 - 200` (signed 12 bits, 0.5 Nm),
/// alive counter `k % 16`.
pub(crate) fn engine(k: u64) -> Vec<u8> {
    let mut p = vec![0; 8];
    pack_be(&mut p, 7, 16, 3200 + (k % 400) * 8);
    pack_be(&mut p, 23, 8, 130);
    pack_be(&mut p, 31, 10, k * 7 % 1001);
    pack_be(&mut p, 37, 4, k / 50 % 4);
    pack_be(&mut p, 47, 12, ((k % 400) as i64 - 200) as u64 & 0xfff);
    pack_be(&mut p, 59, 4, k % 16);
    p
}

/// BatteryDataPdu: voltage raw `1380 + k % 40` (0.01 V), current raw
/// `k % 100 - 50` (signed 14 bits, 0.1 A), state of charge `80 + k/100 % 10`
/// %, charging `k % 2`, hottest cell raw 65 (25 degC).
pub(crate) fn battery(k: u64) -> Vec<u8> {
    let mut p = vec![0; 6];
    pack_le(&mut p, 0, 16, 1380 + k % 40);
    pack_le(&mut p, 16, 14, ((k % 100) as i64 - 50) as u64 & 0x3fff);
    pack_le(&mut p, 30, 7, 80 + k / 100 % 10);
    pack_le(&mut p, 37, 1, k % 2);
    pack_le(&mut p, 40, 8, 65);
    p
}

/// The classic gateway's event streams; silent unless the profile is on.
pub(crate) struct ClassicTraffic {
    on: bool,
    counts: [u64; 4],
    sessions: [u16; 2],
}

impl ClassicTraffic {
    pub(crate) fn new(on: bool) -> Self {
        Self {
            on,
            counts: [0; 4],
            sessions: [1; 2],
        }
    }

    /// Called once per simulated millisecond in both loops.
    pub(crate) fn frames_at(&mut self, ms: u64, ident: &mut u16) -> Vec<ScheduledFrame> {
        let mut out = Vec::new();
        if !self.on {
            return out;
        }
        for (i, s) in STREAMS.iter().enumerate() {
            if ms % s.cycle != s.phase {
                continue;
            }
            let k = self.counts[i];
            self.counts[i] += 1;
            let sess = &mut self.sessions[usize::from(s.service == 0x2102)];
            let session = *sess;
            *sess = next_id(session);
            let mut message = Vec::new();
            someip::build(
                &someip::SomeIpHeader {
                    service_id: s.service,
                    method_id: s.event,
                    length: 0,
                    client_id: 0,
                    session_id: session,
                    protocol_version: 1,
                    interface_version: s.version,
                    message_type: someip::MSG_NOTIFICATION,
                    return_code: 0,
                },
                &(s.build)(k),
                &mut message,
            );
            out.push(ScheduledFrame {
                port: PORT,
                frame: frame(s.udp, &message, ident),
            });
        }
        out
    }
}

/// Gateway -> fusion ECU, unicast, UDP `port` both ways.
fn frame(port: u16, message: &[u8], ident: &mut u16) -> Vec<u8> {
    let fusion = NODES[4];
    let mut udp = Vec::new();
    UdpDatagram::build(GATEWAY_IP, fusion.ip, port, port, message, &mut udp);
    let mut ip = Vec::new();
    Ipv4Packet::build(
        GATEWAY_IP,
        fusion.ip,
        ipv4::PROTOCOL_UDP,
        *ident,
        64,
        0,
        &udp,
        &mut ip,
    );
    *ident = next_id(*ident);
    let mut out = Vec::new();
    EthernetFrame::build(node_mac(fusion), GATEWAY_MAC, ETHERTYPE_IPV4, &ip, &mut out);
    out
}
