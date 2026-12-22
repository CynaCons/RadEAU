//! Frame builders: SOME/IP events with catalog payloads, IPv4/UDP framing,
//! ARP, ICMPv6 Router Solicitation and the runt frame.

use crate::{
    fusion::Fused,
    gptp_clock,
    topology::{Node, NODES},
};
use radeau_catalog::{BaseType, Catalog, Signal};
use radeau_proto::{
    arp::{self, ArpPacket},
    ethernet::{EthernetFrame, VlanTag},
    icmp::IcmpPacket,
    ipv4::{self, Ipv4Packet},
    ipv6::Ipv6Packet,
    someip,
    udp::UdpDatagram,
};

// NS-001: generated traffic uses serialized Ethernet II / IPv4 / UDP builders with checksums.

pub(crate) fn next_id(v: u16) -> u16 {
    // SP-003: simulator SOME/IP session ids wrap 0xFFFF -> 1; zero is skipped.
    if v == u16::MAX {
        1
    } else {
        v + 1
    }
}

pub(crate) fn next_noise(state: &mut u64) -> u8 {
    *state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
    (*state >> 32) as u8
}

/// Encodes only catalog-defined signal bytes; the fixed frame-size tail remains
/// zero except for the PT-003 sample stamp (PTP-corrected node time) in its
/// last 8 bytes when `stamp` is given. The seed only affects bounded latency
/// jitter, never arbitrary bytes. `fused` (the fusion ECU only) replaces the
/// values that depend on the sensors (NS-008).
#[allow(clippy::too_many_arguments)]
pub(crate) fn event(
    node: Node,
    method: u16,
    session: u16,
    rng: &mut u64,
    ident: &mut u16,
    catalog: &Catalog,
    stamp: Option<u64>,
    fused: Option<&Fused>,
    // CN-040: values the gateway takes from CAN, by signal name.
    gateway: &[(String, f64)],
) -> Vec<u8> {
    // NS-001: simulator events are fully serialized Ethernet II / IPv4 / UDP frames.
    let mut payload = vec![0u8; node.size];
    if let Some(event) = catalog.event(node.service, method) {
        let phase = session as f64 / 20.0;
        for signal in &event.signals {
            let mut physical = waveform(signal, phase, rng);
            if let Some((_, value)) = gateway.iter().find(|(name, _)| *name == signal.name) {
                physical = *value;
            }
            if let Some(fused) = fused {
                physical = fused.value(&signal.name, physical);
            }
            encode_signal(signal, physical, &mut payload);
        }
    }
    if let Some(stamp) = stamp {
        gptp_clock::write_stamp(&mut payload, stamp);
    }
    let mut message = Vec::new();
    someip::build(
        &someip::SomeIpHeader {
            service_id: node.service,
            method_id: method,
            length: 0,
            client_id: node.port,
            session_id: session,
            protocol_version: 1,
            interface_version: 1,
            message_type: someip::MSG_NOTIFICATION,
            return_code: 0,
        },
        &payload,
        &mut message,
    );
    ip_frame(node, [255; 4], &message, ident)
}

pub(crate) fn waveform(signal: &Signal, phase: f64, rng: &mut u64) -> f64 {
    let sine = phase.sin();
    match signal.name.as_str() {
        "SegmentId" | "ShapePoints" => (phase * 20.0).floor().rem_euclid(4096.0),
        "SpeedLimit" => [50.0, 80.0, 100.0, 130.0][(phase / 5.0).floor().rem_euclid(4.0) as usize],
        "Curvature" => 0.002 * sine,
        "Gradient" => 3.0 * phase.cos(),
        "HorizonLength" => 1500.0 + 500.0 * sine,
        n if n.contains("Count") => (8.0 + (phase / 3.0).floor()).rem_euclid(80.0),
        "FrameCounter" => (phase * 20.0).floor().rem_euclid(u16::MAX as f64),
        "PointCount" => 12_000.0 + 2_000.0 * sine,
        "QualityMean" | "MeanIntensity" => 75.0 + 15.0 * sine,
        n if n.contains("Range") => 30.0 + 20.0 * sine,
        n if n.contains("Speed") => {
            if n == "VehicleSpeed" {
                20.0 + 8.0 * sine
            } else {
                -2.0 + 4.0 * sine
            }
        }
        "YawRate" => 0.15 * sine,
        "AccelX" => 1.2 * sine,
        "ExposureTime" => 8.0 + sine,
        "InputLatencyCam" => 20.0 + (next_noise(rng) % 11) as f64 * 0.1,
        "MatchedTracks" => 25.0 + 4.0 * sine,
        "UnmatchedTracks" => 2.0 + (phase.cos() + 1.0),
        _ => 0.0,
    }
}

pub(crate) fn encode_signal(signal: &Signal, physical: f64, payload: &mut [u8]) {
    // Whole-byte fields at a fixed offset only (no bit slices, no members
    // placed per message, no strings).
    if signal.factor == 0.0
        || signal.bits.is_some()
        || !signal.steps.is_empty()
        || signal.byte_len != signal.base.byte_len()
    {
        return;
    }
    let raw = ((physical - signal.offset) / signal.factor).round();
    let end = signal.byte_offset.saturating_add(signal.byte_len);
    let Some(out) = payload.get_mut(signal.byte_offset..end) else {
        return;
    };
    match signal.base {
        BaseType::U8 => out.copy_from_slice(&[(raw.clamp(0.0, u8::MAX as f64)) as u8]),
        BaseType::U16 => {
            out.copy_from_slice(&((raw.clamp(0.0, u16::MAX as f64)) as u16).to_be_bytes())
        }
        BaseType::U32 => {
            out.copy_from_slice(&((raw.clamp(0.0, u32::MAX as f64)) as u32).to_be_bytes())
        }
        BaseType::U64 => out.copy_from_slice(&((raw.max(0.0)) as u64).to_be_bytes()),
        BaseType::I8 => {
            out.copy_from_slice(&[(raw.clamp(i8::MIN as f64, i8::MAX as f64)) as i8 as u8])
        }
        BaseType::S16 => out
            .copy_from_slice(&((raw.clamp(i16::MIN as f64, i16::MAX as f64)) as i16).to_be_bytes()),
        BaseType::I32 => out
            .copy_from_slice(&((raw.clamp(i32::MIN as f64, i32::MAX as f64)) as i32).to_be_bytes()),
        BaseType::I64 => out.copy_from_slice(&(raw as i64).to_be_bytes()),
        BaseType::F32 => out.copy_from_slice(&(raw as f32).to_be_bytes()),
        BaseType::F64 => out.copy_from_slice(&raw.to_be_bytes()),
        BaseType::Bool => out.copy_from_slice(&[u8::from(raw != 0.0)]),
        BaseType::String => {}
    }
}

pub(crate) fn ip_frame(node: Node, dst: [u8; 4], message: &[u8], ident: &mut u16) -> Vec<u8> {
    let dmac = [1, 0, 0x5e, dst[1] & 0x7f, dst[2], dst[3]];
    ip_frame_to(node, dst, dmac, message, ident)
}

/// SD-003: a unicast SD message (Subscribe / Ack) goes to the peer's MAC.
pub(crate) fn ip_frame_to(
    node: Node,
    dst: [u8; 4],
    dmac: [u8; 6],
    message: &[u8],
    ident: &mut u16,
) -> Vec<u8> {
    let mut udp = Vec::new();
    let port = if node.port == 3 && message.get(..2) != Some(&someip::SD_SERVICE_ID.to_be_bytes()) {
        30501
    } else {
        30490
    };
    UdpDatagram::build(node.ip, dst, port, port, message, &mut udp);
    let mut ip = Vec::new();
    Ipv4Packet::build(
        node.ip,
        dst,
        ipv4::PROTOCOL_UDP,
        *ident,
        64,
        0,
        &udp,
        &mut ip,
    );
    *ident = next_id(*ident);
    let mut out = Vec::new();
    let smac = node_mac(node);
    if node.port == 3 {
        EthernetFrame::build_tagged(
            dmac,
            smac,
            VlanTag {
                pcp: 5,
                dei: false,
                vid: 10,
            },
            radeau_proto::ethernet::ETHERTYPE_IPV4,
            &ip,
            &mut out,
        );
    } else {
        EthernetFrame::build(
            dmac,
            smac,
            radeau_proto::ethernet::ETHERTYPE_IPV4,
            &ip,
            &mut out,
        );
    }
    out
}

pub(crate) fn node_mac(node: Node) -> [u8; 6] {
    [2, 0x52, 0x41, 0x44, 0, node.port as u8]
}

pub(crate) fn arp_frame(sender: Node, target: Node, reply: bool) -> Vec<u8> {
    let mut payload = Vec::new();
    ArpPacket::build(
        &ArpPacket {
            hw_type: arp::HTYPE_ETHERNET,
            proto_type: arp::PTYPE_IPV4,
            hw_len: 6,
            proto_len: 4,
            opcode: if reply {
                arp::OPCODE_REPLY
            } else {
                arp::OPCODE_REQUEST
            },
            sender_mac: node_mac(sender),
            sender_ip: sender.ip,
            target_mac: if reply { node_mac(target) } else { [0; 6] },
            target_ip: target.ip,
        },
        &mut payload,
    );
    let dst = if reply { node_mac(target) } else { [0xff; 6] };
    let mut out = Vec::new();
    if sender.port == 3 {
        EthernetFrame::build_tagged(
            dst,
            node_mac(sender),
            VlanTag {
                pcp: 5,
                dei: false,
                vid: 10,
            },
            radeau_proto::ethernet::ETHERTYPE_ARP,
            &payload,
            &mut out,
        )
    } else {
        EthernetFrame::build(
            dst,
            node_mac(sender),
            radeau_proto::ethernet::ETHERTYPE_ARP,
            &payload,
            &mut out,
        )
    }
    out
}

pub(crate) fn router_solicitation() -> Vec<u8> {
    let mac = node_mac(NODES[4]);
    let src = [
        0xfe,
        0x80,
        0,
        0,
        0,
        0,
        0,
        0,
        mac[0] ^ 0x02,
        mac[1],
        mac[2],
        0xff,
        0xfe,
        mac[3],
        mac[4],
        mac[5],
    ];
    let dst = [0xff, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
    let mut icmp = Vec::new();
    IcmpPacket::build(133, 0, 0, [0; 4], &[], &mut icmp);
    let sum = icmpv6_checksum(src, dst, &icmp);
    icmp[2..4].copy_from_slice(&sum.to_be_bytes());
    let mut ip = Vec::new();
    Ipv6Packet::build(src, dst, 58, 255, &icmp, &mut ip);
    let mut out = Vec::new();
    EthernetFrame::build(
        [0x33, 0x33, 0, 0, 0, 2],
        mac,
        radeau_proto::ethernet::ETHERTYPE_IPV6,
        &ip,
        &mut out,
    );
    out
}

pub(crate) fn icmpv6_checksum(src: [u8; 16], dst: [u8; 16], message: &[u8]) -> u16 {
    let length = (message.len() as u32).to_be_bytes();
    let next_header = [0, 0, 0, 58];
    radeau_proto::internet_checksum(&[&src, &dst, &length, &next_header, message])
}

pub(crate) fn runt_frame() -> Vec<u8> {
    let mut header = Vec::new();
    EthernetFrame::build(
        node_mac(NODES[4]),
        node_mac(NODES[3]),
        radeau_proto::ethernet::ETHERTYPE_IPV4,
        &[],
        &mut header,
    );
    header.truncate(10);
    header
}
