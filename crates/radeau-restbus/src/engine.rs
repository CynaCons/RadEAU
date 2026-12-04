//! Frame templates and the cyclic scheduler (RB-003..RB-005, RB-007, RB-008).
//!
//! Every message is compiled once into a complete wire frame. A send only
//! patches the dynamic fields in place (RB-011: no allocation per send) — alive counters, SOME/IP session ids,
//! the SD session and reboot flag, the IPv4 identification, SecOC freshness and
//! MAC — and refreshes the IPv4 header and UDP checksums. Nothing is allocated
//! per send. Scheduling is a binary heap of absolute deadlines on a drift-free
//! grid (`due += period`); a runner that falls more than a period behind skips
//! the missed slots and counts them rather than bursting to catch up.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use radeau_proto::ethernet::{EthernetFrame, VlanTag, ETHERTYPE_IPV4};
use radeau_proto::internet_checksum;
use radeau_proto::ipv4::{Ipv4Packet, PROTOCOL_UDP};
use radeau_proto::udp::UdpDatagram;
use serde::Serialize;

use crate::config::{
    self, parse_hex, parse_ip, parse_mac, secoc_overhead, CounterConfig, E2eConfig, MessageConfig,
    MessageKind, NmLayout, Problem, RestbusConfig, SecocConfig, SECOC_DEFAULT_FRESHNESS_BITS,
    SECOC_DEFAULT_MAC_BITS,
};
use crate::secoc::{write_truncated_freshness, write_truncated_mac, SecocKey};
use crate::signals::{encode_all, is_e2e_signal, Encoding, SignalConfig, SignalValue};

const NS_PER_MS: f64 = 1_000_000.0;
/// SOME/IP-SD reboot flag (SD flags byte, bit 7).
const SD_FLAG_REBOOT: u8 = 0x80;
const SD_FLAG_UNICAST: u8 = 0x40;

#[derive(Debug, Clone)]
enum Dyn {
    Counter {
        at: usize,
        bits: u8,
        high_nibble: bool,
        value: u64,
        step: u64,
        max: u64,
    },
    SomeipSession {
        at: usize,
        value: u16,
    },
    SdSession {
        at: usize,
        flags_at: usize,
        value: u16,
        wrapped: bool,
    },
    /// AUTOSAR E2E Profile 6 over `data_start..data_start + data_len` (RB-019).
    E2eP06 {
        data_start: usize,
        data_len: usize,
        offset: usize,
        data_id: u16,
        counter: u8,
    },
    Secoc {
        auth_start: usize,
        auth_len: usize,
        fv_at: usize,
        fv_bits: u8,
        mac_at: usize,
        mac_bits: u16,
        data_id: u16,
        key: Box<SecocKey>,
        freshness: u64,
    },
}

impl Dyn {
    fn carry_state_from(&mut self, old: &Dyn) {
        match (self, old) {
            (Dyn::Counter { value, .. }, Dyn::Counter { value: v, .. }) => *value = *v,
            (Dyn::SomeipSession { value, .. }, Dyn::SomeipSession { value: v, .. }) => *value = *v,
            (
                Dyn::SdSession { value, wrapped, .. },
                Dyn::SdSession {
                    value: v,
                    wrapped: w,
                    ..
                },
            ) => {
                *value = *v;
                *wrapped = *w;
            }
            (Dyn::Secoc { freshness, .. }, Dyn::Secoc { freshness: f, .. }) => *freshness = *f,
            (Dyn::E2eP06 { counter, .. }, Dyn::E2eP06 { counter: c, .. }) => *counter = *c,
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Stats {
    sent: u64,
    errors: u64,
    missed: u64,
    late_max_ns: u64,
    late_sum_ns: u64,
    last_sent_ns: Option<u64>,
    last_error: Option<String>,
}

#[derive(Debug, Clone)]
struct Msg {
    config: MessageConfig,
    enabled: bool,
    period_ns: u64,
    offset_ns: u64,
    frame: Vec<u8>,
    ip_off: Option<usize>,
    dyns: Vec<Dyn>,
    ip_id: u16,
    generation: u32,
    stats: Stats,
}

/// Per-message status for the UI and automation (RB-008).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageStatus {
    pub name: String,
    pub node: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub enabled: bool,
    pub cycle_ms: f64,
    pub frame_len: usize,
    pub payload: String,
    /// Named signals the page can edit (RB-020); 0 for unbound messages.
    pub signals: usize,
    pub sent: u64,
    pub errors: u64,
    pub missed: u64,
    pub late_max_us: f64,
    pub late_mean_us: f64,
    pub last_error: Option<String>,
}

const ONE_SHOT: u32 = u32::MAX;

pub struct Engine {
    msgs: Vec<Msg>,
    heap: BinaryHeap<Reverse<(u64, u32, u32)>>,
    started: bool,
}

fn ms_to_ns(ms: f64) -> u64 {
    // Validated finite and non-negative; sub-ns precision is irrelevant.
    #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
    let ns = (ms * NS_PER_MS).round() as u64;
    ns
}

fn width_mask(bits: u8) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}

fn counter_dyn(c: &CounterConfig, base: usize) -> Dyn {
    let field_max = width_mask(c.bits);
    let max = c.max.map_or(field_max, |m| m.0);
    Dyn::Counter {
        at: base + c.offset,
        bits: c.bits,
        high_nibble: c.high_nibble,
        value: c.start.map_or(0, |s| s.0),
        step: c.step.map_or(1, |s| s.0),
        max,
    }
}

/// Appends `authentic | fv | mac` placeholders and returns the SecOC dyn.
fn secoc_dyn(s: &SecocConfig, auth_start: usize, auth_len: usize) -> Result<Dyn, String> {
    let fv_bits = s.freshness_bits.unwrap_or(SECOC_DEFAULT_FRESHNESS_BITS);
    let mac_bits = s.mac_bits.unwrap_or(SECOC_DEFAULT_MAC_BITS);
    let key = SecocKey::new(&parse_hex(&s.key)?)?;
    Ok(Dyn::Secoc {
        auth_start,
        auth_len,
        fv_at: auth_start + auth_len,
        fv_bits,
        mac_at: auth_start + auth_len + usize::from(fv_bits).div_ceil(8),
        mac_bits,
        data_id: s.data_id.0 as u16,
        key: Box::new(key),
        freshness: s.freshness_start.map_or(0, |f| f.0),
    })
}

/// The payload a message sends before dynamic fields: the configured hex,
/// zero-extended to `payloadLength`, with every signal encoded (RB-018).
pub(crate) fn effective_payload(
    hex: &str,
    payload_length: Option<usize>,
    signals: &[SignalConfig],
) -> Result<Vec<u8>, String> {
    let mut bytes = parse_hex(hex)?;
    if let Some(n) = payload_length {
        if n > bytes.len() {
            bytes.resize(n, 0);
        }
    }
    encode_all(signals, &mut bytes)?;
    Ok(bytes)
}

/// E2E dyn for a payload starting at `payload_start`; `data_start` is where
/// the protected data begins (SOME/IP: the request ID, 8 bytes earlier).
fn e2e_dyn(e: &E2eConfig, data_start: usize, payload_start: usize, data_end: usize) -> Dyn {
    Dyn::E2eP06 {
        data_start,
        data_len: data_end - data_start,
        offset: payload_start - data_start + e.header_offset,
        data_id: e.data_id.0 as u16,
        counter: e.counter_start.map_or(0, |c| c.0 as u8),
    }
}

/// UdpNm PDU bytes for a layout (RB-021).
pub(crate) fn nm_pdu(
    layout: NmLayout,
    node_id: Option<u64>,
    cbv: Option<u64>,
    user_data: &str,
) -> Result<Vec<u8>, String> {
    let mut pdu = vec![0u8; layout.header_len()];
    if let Some(i) = layout.nid {
        pdu[i] = node_id.unwrap_or(0) as u8;
    }
    if let Some(i) = layout.cbv {
        pdu[i] = cbv.unwrap_or(0) as u8;
    }
    pdu.extend_from_slice(&parse_hex(user_data)?);
    Ok(pdu)
}

/// The named signals of a UdpNm PDU: NodeId, ControlBitVector and one bit per PNC (RB-021).
pub fn nm_signals(m: &MessageConfig) -> Vec<SignalConfig> {
    let MessageKind::UdpNm {
        nid_position,
        cbv_position,
        pnc,
        ..
    } = &m.kind
    else {
        return Vec::new();
    };
    let layout = NmLayout::new(*nid_position, *cbv_position);
    let byte = |name: &str, at: usize| SignalConfig {
        name: name.into(),
        byte_offset: at,
        byte_len: 1,
        encoding: Encoding::Unsigned,
        byte_order: crate::signals::ByteOrder::Big,
        bit_position: None,
        bit_length: None,
        factor: 1.0,
        offset: 0.0,
        unit: String::new(),
        min: None,
        max: None,
        value_table: std::collections::BTreeMap::new(),
        bitfield: Vec::new(),
        value: 0.0,
    };
    let mut out = Vec::new();
    if let Some(i) = layout.nid {
        out.push(byte("NodeId", i));
    }
    if let Some(i) = layout.cbv {
        let mut s = byte("ControlBitVector", i);
        s.bitfield = [
            (0x01, "Repeat Message Request"),
            (0x08, "NM Coordinator Sleep"),
            (0x10, "Active Wakeup"),
            (0x20, "Partial Network Learning"),
            (0x40, "Partial Network Information"),
        ]
        .iter()
        .map(|(mask, label)| crate::signals::BitfieldFlag {
            mask: *mask,
            value: *mask,
            label: (*label).into(),
        })
        .collect();
        out.push(s);
    }
    if let Some(pnc) = pnc {
        for byte_idx in 0..pnc.length {
            for bit in 0..8u8 {
                let n = (byte_idx * 8) as u64 + u64::from(bit);
                let mut s = byte(
                    &pnc.names
                        .get(&n)
                        .cloned()
                        .unwrap_or_else(|| format!("PNC_{n}")),
                    pnc.offset + byte_idx,
                );
                s.encoding = Encoding::Bool;
                s.bit_position = Some(bit);
                s.bit_length = Some(1);
                out.push(s);
            }
        }
    }
    out
}

/// Application bytes plus dyns with offsets relative to the application start.
fn build_app(m: &MessageConfig, src_ip: [u8; 4]) -> Result<(Vec<u8>, Vec<Dyn>), String> {
    let mut app = Vec::new();
    let mut dyns = Vec::new();
    let mut secocs = Vec::new();
    match &m.kind {
        MessageKind::Raw { payload, .. } => {
            app = parse_hex(payload)?;
            dyns.extend(m.counters.iter().map(|c| counter_dyn(c, 0)));
        }
        MessageKind::Udp { payload } => {
            app = effective_payload(payload, m.payload_length, &m.signals)?;
            dyns.extend(m.counters.iter().map(|c| counter_dyn(c, 0)));
            if let Some(e) = &m.e2e {
                dyns.push(e2e_dyn(e, 0, 0, app.len()));
            }
            if let Some(s) = &m.secoc {
                let len = app.len();
                app.resize(len + secoc_overhead(s), 0);
                secocs.push(secoc_dyn(s, 0, len)?);
            }
        }
        MessageKind::SomeipEvent {
            service_id,
            event_id,
            client_id,
            interface_version,
            payload,
        } => {
            let body = effective_payload(payload, m.payload_length, &m.signals)?;
            let extra = m.secoc.as_ref().map_or(0, secoc_overhead);
            let length = (8 + body.len() + extra) as u32;
            app.extend_from_slice(&(service_id.0 as u16).to_be_bytes());
            app.extend_from_slice(&(event_id.0 as u16).to_be_bytes());
            app.extend_from_slice(&length.to_be_bytes());
            app.extend_from_slice(&(client_id.map_or(0, |c| c.0) as u16).to_be_bytes());
            app.extend_from_slice(&1u16.to_be_bytes()); // session, patched per send
            app.push(1); // protocol version
            app.push(interface_version.map_or(1, |v| v.0 as u8));
            app.push(radeau_proto::someip::MSG_NOTIFICATION);
            app.push(0); // E_OK
            dyns.push(Dyn::SomeipSession { at: 10, value: 1 });
            let len = body.len();
            app.extend_from_slice(&body);
            dyns.extend(m.counters.iter().map(|c| counter_dyn(c, 16)));
            if let Some(e) = &m.e2e {
                // The transformer protects request ID .. return code, then the payload.
                dyns.push(e2e_dyn(e, 8, 16, 16 + len));
            }
            if let Some(s) = &m.secoc {
                app.resize(16 + len + extra, 0);
                secocs.push(secoc_dyn(s, 16, len)?);
            }
        }
        MessageKind::SomeipSdOffer { services } => {
            let entries_len = services.len() * 16;
            let options_len = services.len() * 12;
            let length = (8 + 12 + entries_len + options_len) as u32;
            app.extend_from_slice(&radeau_proto::someip::SD_SERVICE_ID.to_be_bytes());
            app.extend_from_slice(&radeau_proto::someip::SD_METHOD_ID.to_be_bytes());
            app.extend_from_slice(&length.to_be_bytes());
            app.extend_from_slice(&0u16.to_be_bytes()); // client id
            app.extend_from_slice(&1u16.to_be_bytes()); // session, patched per send
            app.extend_from_slice(&[1, 1, radeau_proto::someip::MSG_NOTIFICATION, 0]);
            app.push(SD_FLAG_REBOOT | SD_FLAG_UNICAST);
            app.extend_from_slice(&[0, 0, 0]);
            app.extend_from_slice(&(entries_len as u32).to_be_bytes());
            for (j, s) in services.iter().enumerate() {
                app.push(radeau_proto::sd::ENTRY_OFFER_SERVICE);
                app.push(j as u8); // index of first option run
                app.push(0); // index of second option run
                app.push(0x10); // one option in the first run, none in the second
                app.extend_from_slice(&(s.service_id.0 as u16).to_be_bytes());
                app.extend_from_slice(&(s.instance_id.0 as u16).to_be_bytes());
                app.push(s.major_version.map_or(1, |v| v.0 as u8));
                let ttl = s.ttl.map_or(3, |t| t.0) as u32 & 0x00FF_FFFF;
                app.extend_from_slice(&ttl.to_be_bytes()[1..]);
                app.extend_from_slice(&(s.minor_version.map_or(0, |v| v.0) as u32).to_be_bytes());
            }
            app.extend_from_slice(&(options_len as u32).to_be_bytes());
            for s in services {
                app.extend_from_slice(&9u16.to_be_bytes());
                app.push(0x04); // IPv4 endpoint option
                app.push(0);
                app.extend_from_slice(&src_ip);
                app.push(0);
                app.push(if s.tcp { 0x06 } else { 0x11 });
                app.extend_from_slice(&s.port.to_be_bytes());
            }
            dyns.push(Dyn::SdSession {
                at: 10,
                flags_at: 16,
                value: 1,
                wrapped: false,
            });
        }
        MessageKind::UdpNm {
            node_id,
            control_bit_vector,
            user_data,
            nid_position,
            cbv_position,
            ..
        } => {
            let layout = NmLayout::new(*nid_position, *cbv_position);
            app = nm_pdu(
                layout,
                node_id.map(|n| n.0),
                control_bit_vector.map(|c| c.0),
                user_data,
            )?;
            dyns.extend(
                m.counters
                    .iter()
                    .map(|c| counter_dyn(c, layout.header_len())),
            );
        }
        MessageKind::PduContainer { pdus } => {
            for pdu in pdus {
                let body = effective_payload(&pdu.payload, pdu.payload_length, &pdu.signals)?;
                let extra = pdu.secoc.as_ref().map_or(0, secoc_overhead);
                app.extend_from_slice(&(pdu.id.0 as u32).to_be_bytes());
                app.extend_from_slice(&((body.len() + extra) as u32).to_be_bytes());
                let start = app.len();
                app.extend_from_slice(&body);
                dyns.extend(pdu.counters.iter().map(|c| counter_dyn(c, start)));
                if let Some(e) = &pdu.e2e {
                    dyns.push(e2e_dyn(e, start, start, start + body.len()));
                }
                if let Some(s) = &pdu.secoc {
                    app.resize(start + body.len() + extra, 0);
                    secocs.push(secoc_dyn(s, start, body.len())?);
                }
            }
        }
    }
    // SecOC runs after every counter/session so the MAC covers the final bytes.
    dyns.extend(secocs);
    Ok((app, dyns))
}

fn shift(dyns: &mut [Dyn], by: usize) {
    for d in dyns {
        match d {
            Dyn::Counter { at, .. } | Dyn::SomeipSession { at, .. } => *at += by,
            Dyn::E2eP06 { data_start, .. } => *data_start += by,
            Dyn::SdSession { at, flags_at, .. } => {
                *at += by;
                *flags_at += by;
            }
            Dyn::Secoc {
                auth_start,
                fv_at,
                mac_at,
                ..
            } => {
                *auth_start += by;
                *fv_at += by;
                *mac_at += by;
            }
        }
    }
}

fn compile(config: &RestbusConfig, m: &MessageConfig) -> Result<Msg, String> {
    let node = config
        .nodes
        .iter()
        .find(|n| n.name == m.node)
        .ok_or_else(|| format!("unknown node '{}'", m.node))?;
    let src_mac = parse_mac(&node.mac)?;
    let src_ip = node.ip.as_deref().map(parse_ip).transpose()?;
    let (app, mut dyns) = build_app(m, src_ip.unwrap_or_default())?;
    let mut frame = Vec::with_capacity(18 + 28 + app.len());
    let (dst_mac, ethertype, l3) = if let MessageKind::Raw { ether_type, .. } = &m.kind {
        let mac = parse_mac(m.dst.mac.as_deref().unwrap_or_default())?;
        (mac, ether_type.0 as u16, None)
    } else {
        let dst_ip = parse_ip(m.dst.ip.as_deref().unwrap_or_default())?;
        let src_ip = src_ip.ok_or_else(|| format!("node '{}' has no ip", node.name))?;
        let dst_mac = match m.dst.mac.as_deref() {
            Some(mac) => parse_mac(mac)?,
            None if dst_ip == [255; 4] => [0xFF; 6],
            // RFC 1112 multicast MAC mapping.
            None => [0x01, 0x00, 0x5E, dst_ip[1] & 0x7F, dst_ip[2], dst_ip[3]],
        };
        let dst_port = m.dst.port.unwrap_or(0);
        let src_port = m.src_port.unwrap_or(dst_port);
        let mut udp = Vec::with_capacity(8 + app.len());
        UdpDatagram::build(src_ip, dst_ip, src_port, dst_port, &app, &mut udp);
        let mut ip = Vec::with_capacity(20 + udp.len());
        Ipv4Packet::build(src_ip, dst_ip, PROTOCOL_UDP, 0, 64, 0, &udp, &mut ip);
        (dst_mac, ETHERTYPE_IPV4, Some(ip))
    };
    let payload = l3.as_deref().unwrap_or(&app);
    if let Some(vlan) = node.vlan {
        EthernetFrame::build_tagged(
            dst_mac,
            src_mac,
            VlanTag {
                pcp: vlan.pcp,
                dei: false,
                vid: vlan.id,
            },
            ethertype,
            payload,
            &mut frame,
        );
    } else {
        EthernetFrame::build(dst_mac, src_mac, ethertype, payload, &mut frame);
    }
    let l2 = if node.vlan.is_some() { 18 } else { 14 };
    let ip_off = l3.is_some().then_some(l2);
    shift(&mut dyns, l2 + if ip_off.is_some() { 28 } else { 0 });
    Ok(Msg {
        config: m.clone(),
        enabled: m.enabled,
        period_ns: ms_to_ns(m.cycle_ms),
        offset_ns: ms_to_ns(m.offset_ms),
        frame,
        ip_off,
        dyns,
        ip_id: 0,
        generation: 0,
        stats: Stats::default(),
    })
}

impl Msg {
    /// Patch every dynamic field for the next send (RB-004, RB-005, RB-006).
    fn prepare(&mut self) {
        let frame = &mut self.frame;
        for d in &mut self.dyns {
            match d {
                Dyn::Counter {
                    at,
                    bits,
                    high_nibble,
                    value,
                    step,
                    max,
                } => {
                    let v = *value;
                    match *bits {
                        4 if *high_nibble => frame[*at] = (frame[*at] & 0x0F) | ((v as u8) << 4),
                        4 => frame[*at] = (frame[*at] & 0xF0) | (v as u8 & 0x0F),
                        8 => frame[*at] = v as u8,
                        16 => frame[*at..*at + 2].copy_from_slice(&(v as u16).to_be_bytes()),
                        _ => frame[*at..*at + 4].copy_from_slice(&(v as u32).to_be_bytes()),
                    }
                    // max <= u32::MAX (validated), so max + 1 cannot overflow.
                    *value = (v + *step) % (*max + 1);
                }
                Dyn::SomeipSession { at, value } => {
                    frame[*at..*at + 2].copy_from_slice(&value.to_be_bytes());
                    *value = if *value == u16::MAX { 1 } else { *value + 1 };
                }
                Dyn::SdSession {
                    at,
                    flags_at,
                    value,
                    wrapped,
                } => {
                    frame[*at..*at + 2].copy_from_slice(&value.to_be_bytes());
                    if *wrapped {
                        frame[*flags_at] &= !SD_FLAG_REBOOT;
                    }
                    if *value == u16::MAX {
                        *value = 1;
                        *wrapped = true;
                    } else {
                        *value += 1;
                    }
                }
                Dyn::E2eP06 {
                    data_start,
                    data_len,
                    offset,
                    data_id,
                    counter,
                } => {
                    crate::e2e::p06_protect(
                        &mut frame[*data_start..*data_start + *data_len],
                        *offset,
                        *data_id,
                        *counter,
                    );
                    *counter = counter.wrapping_add(1);
                }
                Dyn::Secoc {
                    auth_start,
                    auth_len,
                    fv_at,
                    fv_bits,
                    mac_at,
                    mac_bits,
                    data_id,
                    key,
                    freshness,
                } => {
                    let fv_len = usize::from(*fv_bits).div_ceil(8);
                    write_truncated_freshness(
                        *freshness,
                        *fv_bits,
                        &mut frame[*fv_at..*fv_at + fv_len],
                    );
                    let full = key.authenticator(
                        *data_id,
                        &frame[*auth_start..*auth_start + *auth_len],
                        *freshness,
                    );
                    let mac_len = usize::from(*mac_bits).div_ceil(8);
                    write_truncated_mac(&full, *mac_bits, &mut frame[*mac_at..*mac_at + mac_len]);
                    *freshness = freshness.wrapping_add(1);
                }
            }
        }
        if let Some(ip) = self.ip_off {
            let id = self.ip_id;
            self.ip_id = self.ip_id.wrapping_add(1);
            let hdr = &mut frame[ip..ip + 20];
            hdr[4..6].copy_from_slice(&id.to_be_bytes());
            hdr[10..12].copy_from_slice(&[0, 0]);
            let sum = internet_checksum(&[hdr]);
            hdr[10..12].copy_from_slice(&sum.to_be_bytes());
            let udp = ip + 20;
            frame[udp + 6..udp + 8].copy_from_slice(&[0, 0]);
            let mut pseudo = [0u8; 12];
            pseudo[0..8].copy_from_slice(&frame[ip + 12..ip + 20]);
            pseudo[9] = PROTOCOL_UDP;
            pseudo[10..12].copy_from_slice(&frame[udp + 4..udp + 6]);
            let sum = internet_checksum(&[&pseudo, &frame[udp..]]);
            let sum = if sum == 0 { 0xFFFF } else { sum };
            frame[udp + 6..udp + 8].copy_from_slice(&sum.to_be_bytes());
        }
    }

    fn payload_text(&self) -> String {
        let c = &self.config;
        let bytes = match &c.kind {
            MessageKind::Raw { payload, .. } => parse_hex(payload),
            MessageKind::Udp { payload } | MessageKind::SomeipEvent { payload, .. } => {
                effective_payload(payload, c.payload_length, &c.signals)
            }
            MessageKind::UdpNm { user_data, .. } => parse_hex(user_data),
            MessageKind::SomeipSdOffer { .. } | MessageKind::PduContainer { .. } => Ok(Vec::new()),
        };
        bytes.map_or_else(|_| String::new(), |b| hex_text(&b))
    }
}

fn hex_text(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Signals of one message (or one container PDU) with their current values (RB-020).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageSignals {
    pub message: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdu: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdu_name: Option<String>,
    /// Payload bytes the signals live in, as sent before E2E/SecOC stamping.
    pub payload: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub e2e: Option<E2eConfig>,
    pub signals: Vec<SignalValue>,
}

/// A new signal value: physical number or value-table label (RB-020).
#[derive(Debug, Clone, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(untagged)]
pub enum SignalInput {
    Number(f64),
    Label(String),
}

fn view(
    message: &MessageConfig,
    pdu: Option<usize>,
    pdu_name: Option<String>,
    payload: &[u8],
    signals: &[SignalConfig],
    e2e: Option<&E2eConfig>,
    owned: bool,
) -> MessageSignals {
    MessageSignals {
        message: message.name.clone(),
        kind: message.kind.type_name(),
        pdu,
        pdu_name,
        payload: hex_text(payload),
        e2e: e2e.cloned(),
        signals: signals
            .iter()
            .map(|s| {
                let source = if is_e2e_signal(&s.name) {
                    "e2e"
                } else if owned {
                    "signal"
                } else {
                    "wire"
                };
                s.value_view(payload, source)
            })
            .collect(),
    }
}

/// Every signal view of a message config.
pub fn message_signals(m: &MessageConfig) -> Vec<MessageSignals> {
    match &m.kind {
        MessageKind::Udp { payload } | MessageKind::SomeipEvent { payload, .. } => {
            let bytes =
                effective_payload(payload, m.payload_length, &m.signals).unwrap_or_default();
            vec![view(
                m,
                None,
                None,
                &bytes,
                &m.signals,
                m.e2e.as_ref(),
                true,
            )]
        }
        MessageKind::PduContainer { pdus } => pdus
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.signals.is_empty())
            .map(|(j, p)| {
                let bytes =
                    effective_payload(&p.payload, p.payload_length, &p.signals).unwrap_or_default();
                view(
                    m,
                    Some(j),
                    p.name.clone(),
                    &bytes,
                    &p.signals,
                    p.e2e.as_ref(),
                    true,
                )
            })
            .collect(),
        MessageKind::UdpNm {
            node_id,
            control_bit_vector,
            user_data,
            nid_position,
            cbv_position,
            ..
        } => {
            let layout = NmLayout::new(*nid_position, *cbv_position);
            let bytes = nm_pdu(
                layout,
                node_id.map(|n| n.0),
                control_bit_vector.map(|c| c.0),
                user_data,
            )
            .unwrap_or_default();
            vec![view(m, None, None, &bytes, &nm_signals(m), None, false)]
        }
        MessageKind::Raw { .. } | MessageKind::SomeipSdOffer { .. } => Vec::new(),
    }
}

/// Number of named signals without building their views.
pub fn signal_count(m: &MessageConfig) -> usize {
    match &m.kind {
        MessageKind::PduContainer { pdus } => pdus.iter().map(|p| p.signals.len()).sum(),
        MessageKind::UdpNm {
            nid_position,
            cbv_position,
            pnc,
            ..
        } => {
            let layout = NmLayout::new(*nid_position, *cbv_position);
            usize::from(layout.nid.is_some())
                + usize::from(layout.cbv.is_some())
                + pnc.as_ref().map_or(0, |p| p.length * 8)
        }
        _ => m.signals.len(),
    }
}

/// Apply one signal value to a message config (RB-020); returns the edited config.
pub fn with_signal(
    m: &MessageConfig,
    pdu: Option<usize>,
    signal: &str,
    input: &SignalInput,
) -> Result<MessageConfig, String> {
    if is_e2e_signal(signal) {
        return Err(format!("{signal} is stamped by E2E on every send"));
    }
    let mut updated = m.clone();
    let resolve = |s: &SignalConfig| -> Result<f64, String> {
        match input {
            SignalInput::Number(v) => Ok(*v),
            SignalInput::Label(l) => s
                .label_value(l)
                .or_else(|| l.trim().parse().ok())
                .ok_or_else(|| {
                    format!(
                        "'{l}' is not a value of {} ({})",
                        s.name,
                        s.value_table
                            .values()
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }),
        }
    };
    let set = |signals: &mut [SignalConfig]| -> Result<(), String> {
        let s = signals
            .iter_mut()
            .find(|s| s.name == signal)
            .ok_or_else(|| format!("no signal named '{signal}' in '{}'", m.name))?;
        let v = resolve(s)?;
        s.to_raw(v)?;
        s.value = v;
        Ok(())
    };
    match (&mut updated.kind, pdu) {
        (MessageKind::Udp { .. } | MessageKind::SomeipEvent { .. }, None) => {
            set(&mut updated.signals)?;
        }
        (MessageKind::PduContainer { pdus }, Some(j)) => {
            let p = pdus
                .get_mut(j)
                .ok_or_else(|| format!("no PDU at index {j}"))?;
            set(&mut p.signals)?;
        }
        (MessageKind::PduContainer { pdus }, None) => {
            let p = pdus
                .iter_mut()
                .find(|p| p.signals.iter().any(|s| s.name == signal))
                .ok_or_else(|| format!("no signal named '{signal}' in '{}'", m.name))?;
            set(&mut p.signals)?;
        }
        (
            MessageKind::UdpNm {
                node_id,
                control_bit_vector,
                user_data,
                nid_position,
                cbv_position,
                ..
            },
            None,
        ) => {
            let layout = NmLayout::new(*nid_position, *cbv_position);
            let mut bytes = nm_pdu(
                layout,
                node_id.map(|n| n.0),
                control_bit_vector.map(|c| c.0),
                user_data,
            )?;
            let s = nm_signals(m)
                .into_iter()
                .find(|s| s.name == signal)
                .ok_or_else(|| format!("no signal named '{signal}' in '{}'", m.name))?;
            let raw = s.to_raw(resolve(&s)?)?;
            s.write_raw(&mut bytes, raw);
            if let Some(i) = layout.nid {
                *node_id = Some(config::Num(u64::from(bytes[i])));
            }
            if let Some(i) = layout.cbv {
                *control_bit_vector = Some(config::Num(u64::from(bytes[i])));
            }
            *user_data = hex_text(&bytes[layout.header_len()..]);
        }
        _ => return Err(format!("'{}' has no signals", m.name)),
    }
    Ok(updated)
}

impl Engine {
    /// Validate and compile a config (RB-002, RB-003).
    pub fn new(config: &RestbusConfig) -> Result<Self, Vec<Problem>> {
        let problems = config::validate(config);
        if !problems.is_empty() {
            return Err(problems);
        }
        let mut msgs = Vec::with_capacity(config.messages.len());
        for (i, m) in config.messages.iter().enumerate() {
            msgs.push(compile(config, m).map_err(|message| {
                vec![Problem {
                    path: format!("messages[{i}]"),
                    message,
                }]
            })?);
        }
        Ok(Self {
            msgs,
            heap: BinaryHeap::new(),
            started: false,
        })
    }

    pub fn len(&self) -> usize {
        self.msgs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.msgs.is_empty()
    }

    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.msgs.iter().position(|m| m.config.name == name)
    }

    /// The current wire frame of a message (as last sent, or the template).
    pub fn frame(&self, idx: usize) -> &[u8] {
        &self.msgs[idx].frame
    }

    fn schedule(&mut self, idx: usize, due: u64) {
        let m = &self.msgs[idx];
        if m.enabled && m.period_ns > 0 {
            self.heap.push(Reverse((due, idx as u32, m.generation)));
        }
    }

    /// Arm every enabled cyclic message at `now + offset` (RB-003).
    pub fn start(&mut self, now_ns: u64) {
        self.heap.clear();
        self.started = true;
        for idx in 0..self.msgs.len() {
            let due = now_ns + self.msgs[idx].offset_ns;
            self.schedule(idx, due);
        }
    }

    pub fn stop(&mut self) {
        self.heap.clear();
        self.started = false;
    }

    pub fn next_due(&self) -> Option<u64> {
        self.heap.peek().map(|Reverse((due, _, _))| *due)
    }

    /// Send everything due at or before `now_ns`; returns the number of frames handed to `send`.
    pub fn poll<F>(&mut self, now_ns: u64, mut send: F) -> usize
    where
        F: FnMut(&[u8]) -> Result<(), String>,
    {
        let mut count = 0;
        while let Some(&Reverse((due, idx, generation))) = self.heap.peek() {
            if due > now_ns {
                break;
            }
            self.heap.pop();
            let i = idx as usize;
            let one_shot = generation == ONE_SHOT;
            {
                let m = &self.msgs[i];
                if !one_shot && (generation != m.generation || !m.enabled) {
                    continue;
                }
            }
            let m = &mut self.msgs[i];
            m.prepare();
            let late = now_ns - due;
            match send(&m.frame) {
                Ok(()) => {
                    m.stats.sent += 1;
                    m.stats.late_max_ns = m.stats.late_max_ns.max(late);
                    m.stats.late_sum_ns = m.stats.late_sum_ns.saturating_add(late);
                    m.stats.last_sent_ns = Some(now_ns);
                }
                Err(error) => {
                    m.stats.errors += 1;
                    m.stats.last_error = Some(error);
                }
            }
            count += 1;
            if !one_shot {
                let period = m.period_ns;
                let mut next = due + period;
                if next <= now_ns {
                    // RB-007: skip whole missed periods instead of bursting.
                    let missed = (now_ns - next) / period + 1;
                    m.stats.missed += missed;
                    next += missed * period;
                }
                let generation = m.generation;
                self.heap.push(Reverse((next, idx, generation)));
            }
        }
        count
    }

    /// Enable/disable a message at runtime (RB-009).
    pub fn set_enabled(&mut self, idx: usize, enabled: bool, now_ns: u64) {
        let m = &mut self.msgs[idx];
        if m.enabled == enabled {
            return;
        }
        m.enabled = enabled;
        m.config.enabled = enabled;
        m.generation = m.generation.wrapping_add(1) % ONE_SHOT;
        if enabled && self.started {
            self.schedule(idx, now_ns);
        }
    }

    /// Change a period at runtime; the new grid starts now (RB-009).
    pub fn set_cycle(&mut self, idx: usize, cycle_ms: f64, now_ns: u64) -> Result<(), String> {
        if !cycle_ms.is_finite()
            || cycle_ms < 0.0
            || (cycle_ms > 0.0 && cycle_ms < config::MIN_CYCLE_MS)
        {
            return Err(format!("cycleMs must be 0 or >= {}", config::MIN_CYCLE_MS));
        }
        let m = &mut self.msgs[idx];
        m.period_ns = ms_to_ns(cycle_ms);
        m.config.cycle_ms = cycle_ms;
        m.generation = m.generation.wrapping_add(1) % ONE_SHOT;
        if self.started {
            self.schedule(idx, now_ns);
        }
        Ok(())
    }

    /// Replace the payload (udp, raw, someipEvent: payload; udpNm: user data;
    /// pduContainer: the PDU at `pdu`). Counter and freshness state carry over (RB-009).
    pub fn set_payload(
        &mut self,
        config: &RestbusConfig,
        idx: usize,
        pdu: Option<usize>,
        hex: &str,
    ) -> Result<(), String> {
        parse_hex(hex)?;
        let mut updated = self.msgs[idx].config.clone();
        match (&mut updated.kind, pdu) {
            (
                MessageKind::Raw { payload, .. }
                | MessageKind::Udp { payload }
                | MessageKind::SomeipEvent { payload, .. },
                None,
            ) => hex.clone_into(payload),
            (MessageKind::UdpNm { user_data, .. }, None) => hex.clone_into(user_data),
            (MessageKind::PduContainer { pdus }, Some(j)) => {
                let target = pdus
                    .get_mut(j)
                    .ok_or_else(|| format!("no PDU at index {j}"))?;
                hex.clone_into(&mut target.payload);
            }
            (MessageKind::PduContainer { .. }, None) => {
                return Err("pduContainer needs a PDU index".into())
            }
            (MessageKind::SomeipSdOffer { .. }, _) => {
                return Err("someipSdOffer has no editable payload".into())
            }
            (_, Some(_)) => return Err("only pduContainer messages take a PDU index".into()),
        }
        self.replace(config, idx, &updated)
    }

    /// Recompile one message from an edited config, carrying counter, session,
    /// E2E and freshness state, schedule and statistics (RB-009, RB-020).
    pub fn replace(
        &mut self,
        config: &RestbusConfig,
        idx: usize,
        updated: &MessageConfig,
    ) -> Result<(), String> {
        let mut probe = config.clone();
        probe.messages = vec![updated.clone()];
        let problems = config::validate(&probe);
        if let Some(p) = problems.first() {
            return Err(format!(
                "{}: {}",
                p.path.replacen("messages[0]", &updated.name, 1),
                p.message
            ));
        }
        let mut fresh = compile(config, updated)?;
        let old = &self.msgs[idx];
        for (new, prev) in fresh.dyns.iter_mut().zip(&old.dyns) {
            new.carry_state_from(prev);
        }
        fresh.enabled = old.enabled;
        fresh.period_ns = old.period_ns;
        fresh.config.cycle_ms = old.config.cycle_ms;
        fresh.config.enabled = old.enabled;
        fresh.generation = old.generation;
        fresh.ip_id = old.ip_id;
        fresh.stats = old.stats.clone();
        self.msgs[idx] = fresh;
        Ok(())
    }

    /// Set one signal; applies on the next send (RB-020).
    pub fn set_signal(
        &mut self,
        config: &RestbusConfig,
        idx: usize,
        pdu: Option<usize>,
        signal: &str,
        input: &SignalInput,
    ) -> Result<(), String> {
        let updated = with_signal(&self.msgs[idx].config, pdu, signal, input)?;
        self.replace(config, idx, &updated)
    }

    pub fn signals(&self, idx: usize) -> Vec<MessageSignals> {
        message_signals(&self.msgs[idx].config)
    }

    /// Add a message at runtime (RB-022); `config` must already contain it.
    /// Validates the whole config so names stay unique.
    pub fn add(&mut self, config: &RestbusConfig, now_ns: u64) -> Result<usize, Vec<Problem>> {
        let problems = config::validate(config);
        if !problems.is_empty() {
            return Err(problems);
        }
        let m = config.messages.last().ok_or_else(Vec::new)?;
        let msg = compile(config, m).map_err(|message| {
            vec![Problem {
                path: m.name.clone(),
                message,
            }]
        })?;
        self.msgs.push(msg);
        let idx = self.msgs.len() - 1;
        if self.started {
            let due = now_ns + self.msgs[idx].offset_ns;
            self.schedule(idx, due);
        }
        Ok(idx)
    }

    /// Queue one immediate send, independent of the cycle (RB-009).
    pub fn trigger(&mut self, idx: usize, now_ns: u64) {
        self.heap.push(Reverse((now_ns, idx as u32, ONE_SHOT)));
    }

    pub fn status(&self) -> Vec<MessageStatus> {
        self.msgs
            .iter()
            .map(|m| {
                #[allow(clippy::cast_precision_loss)]
                let late_mean_us = if m.stats.sent == 0 {
                    0.0
                } else {
                    m.stats.late_sum_ns as f64 / m.stats.sent as f64 / 1_000.0
                };
                #[allow(clippy::cast_precision_loss)]
                let late_max_us = m.stats.late_max_ns as f64 / 1_000.0;
                MessageStatus {
                    name: m.config.name.clone(),
                    node: m.config.node.clone(),
                    kind: m.config.kind.type_name(),
                    enabled: m.enabled,
                    cycle_ms: m.config.cycle_ms,
                    frame_len: m.frame.len(),
                    payload: m.payload_text(),
                    signals: signal_count(&m.config),
                    sent: m.stats.sent,
                    errors: m.stats.errors,
                    missed: m.stats.missed,
                    late_max_us,
                    late_mean_us,
                    last_error: m.stats.last_error.clone(),
                }
            })
            .collect()
    }

    /// The configs as currently edited (enabled, cycle, payloads).
    pub fn messages(&self) -> impl Iterator<Item = &MessageConfig> {
        self.msgs.iter().map(|m| &m.config)
    }
}
