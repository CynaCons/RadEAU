//! Automotive dissection beyond the generic stack: full SOME/IP header and
//! SOME/IP-SD entries/options (SP-026, SD-008), AUTOSAR UdpNm (SP-023), SoAd PDU
//! containers (SP-024), SecOC (SP-025), and gPTP message bodies with the IEEE
//! 802.1AS and AUTOSAR Time Synchronization TLVs (PT-009, PT-010).

use radeau_proto::someip;
use radeau_restbus::hints::{DecodeHints, SecocScope, SecocSplit};

use crate::dissect::{FrameField, FrameLayer};

fn field(name: &str, value: String, offset: usize, len: usize) -> FrameField {
    FrameField {
        name: name.into(),
        value,
        offset,
        len,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn be(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |acc, b| (acc << 8) | u64::from(*b))
}

// ------------------------------------------------------------------ SOME/IP

pub fn someip_message_type_name(t: u8) -> &'static str {
    match t {
        0x00 => "REQUEST",
        0x01 => "REQUEST_NO_RETURN",
        0x02 => "NOTIFICATION",
        0x20 => "TP_REQUEST",
        0x21 => "TP_REQUEST_NO_RETURN",
        0x22 => "TP_NOTIFICATION",
        0x80 => "RESPONSE",
        0x81 => "ERROR",
        0xA0 => "TP_RESPONSE",
        0xA1 => "TP_ERROR",
        _ => "unknown",
    }
}

pub fn someip_return_code_name(c: u8) -> &'static str {
    match c {
        0x00 => "E_OK",
        0x01 => "E_NOT_OK",
        0x02 => "E_UNKNOWN_SERVICE",
        0x03 => "E_UNKNOWN_METHOD",
        0x04 => "E_NOT_READY",
        0x05 => "E_NOT_REACHABLE",
        0x06 => "E_TIMEOUT",
        0x07 => "E_WRONG_PROTOCOL_VERSION",
        0x08 => "E_WRONG_INTERFACE_VERSION",
        0x09 => "E_MALFORMED_MESSAGE",
        0x0A => "E_WRONG_MESSAGE_TYPE",
        0x0B => "E_E2E_REPEATED",
        0x0C => "E_E2E_WRONG_SEQUENCE",
        0x0D => "E_E2E",
        0x0E => "E_E2E_NOT_AVAILABLE",
        0x0F => "E_E2E_NO_NEW_DATA",
        _ => "reserved",
    }
}

/// SP-026: every SOME/IP header field, named.
pub fn someip_fields(h: &someip::SomeIpHeader, offset: usize) -> Vec<FrameField> {
    vec![
        field("Service ID", format!("0x{:04X}", h.service_id), offset, 2),
        field(
            "Method ID",
            format!(
                "0x{:04X} ({})",
                h.method_id,
                if h.method_id & 0x8000 != 0 {
                    "event"
                } else {
                    "method"
                }
            ),
            offset + 2,
            2,
        ),
        field("Length", h.length.to_string(), offset + 4, 4),
        field("Client ID", format!("0x{:04X}", h.client_id), offset + 8, 2),
        field(
            "Session ID",
            format!("0x{:04X}", h.session_id),
            offset + 10,
            2,
        ),
        field(
            "Protocol version",
            h.protocol_version.to_string(),
            offset + 12,
            1,
        ),
        field(
            "Interface version",
            h.interface_version.to_string(),
            offset + 13,
            1,
        ),
        field(
            "Message type",
            format!(
                "0x{:02X} {}",
                h.message_type,
                someip_message_type_name(h.message_type)
            ),
            offset + 14,
            1,
        ),
        field(
            "Return code",
            format!(
                "0x{:02X} {}",
                h.return_code,
                someip_return_code_name(h.return_code)
            ),
            offset + 15,
            1,
        ),
    ]
}

// ------------------------------------------------------------------ SOME/IP-SD

fn sd_entry_name(t: u8, ttl: u32) -> &'static str {
    match (t, ttl) {
        (0x00, _) => "FindService",
        (0x01, 0) => "StopOfferService",
        (0x01, _) => "OfferService",
        (0x06, 0) => "StopSubscribeEventgroup",
        (0x06, _) => "SubscribeEventgroup",
        (0x07, 0) => "SubscribeEventgroupNack",
        (0x07, _) => "SubscribeEventgroupAck",
        _ => "Unknown entry",
    }
}

/// SD-008: SD flags, every entry (service and eventgroup forms) with its option
/// references, and every option (endpoints, multicast, configuration, load balancing).
pub fn sd_layer(payload: &[u8], offset: usize) -> FrameLayer {
    let mut fields = Vec::new();
    let Some(prefix) = payload.get(..8) else {
        return FrameLayer {
            protocol: "SOME/IP-SD".into(),
            summary: "malformed: truncated".into(),
            fields,
        };
    };
    let flags = prefix[0];
    fields.push(field(
        "Flags",
        format!(
            "0x{flags:02X} (reboot {}, unicast {})",
            u8::from(flags & 0x80 != 0),
            u8::from(flags & 0x40 != 0)
        ),
        offset,
        1,
    ));
    let entries_len = be(&prefix[4..8]) as usize;
    let entries = payload.get(8..8 + entries_len).unwrap_or_default();
    let mut names = Vec::new();
    for (n, e) in entries.as_chunks::<16>().0.iter().enumerate() {
        let at = offset + 8 + n * 16;
        let ttl = be(&e[9..12]) as u32;
        let name = sd_entry_name(e[0], ttl);
        let runs = format!(
            "options #1 [{}+{}] #2 [{}+{}]",
            e[1],
            e[3] >> 4,
            e[2],
            e[3] & 0x0F
        );
        let tail = if e[0] >= 0x04 {
            let counter = e[13] & 0x0F;
            format!("eventgroup 0x{:04X} counter {counter}", be(&e[14..16]))
        } else {
            format!("minor {}", be(&e[12..16]))
        };
        names.push(name);
        fields.push(field(
            &format!("Entry {}", n + 1),
            format!(
                "{name} 0x{:04X}:0x{:04X} v{} TTL {ttl} {tail} · {runs}",
                be(&e[4..6]),
                be(&e[6..8]),
                e[8]
            ),
            at,
            16,
        ));
    }
    let opt_at = 8 + entries_len;
    let options_len = payload
        .get(opt_at..opt_at + 4)
        .map_or(0, |b| be(b) as usize);
    let options = payload
        .get(opt_at + 4..opt_at + 4 + options_len)
        .unwrap_or_default();
    let mut cursor = 0usize;
    let mut n = 0;
    while cursor + 3 <= options.len() {
        let len = be(&options[cursor..cursor + 2]) as usize;
        let kind = options[cursor + 2];
        let body = options
            .get(cursor + 4..cursor + 3 + len)
            .unwrap_or_default();
        let at = offset + opt_at + 4 + cursor;
        let proto = |p: u8| match p {
            0x06 => "TCP",
            0x11 => "UDP",
            _ => "L4?",
        };
        let value = match (kind, body.len()) {
            (0x04 | 0x14 | 0x24, 8) => format!(
                "{} {}.{}.{}.{} {} {}",
                match kind {
                    0x04 => "IPv4 endpoint",
                    0x14 => "IPv4 multicast",
                    _ => "IPv4 SD endpoint",
                },
                body[0],
                body[1],
                body[2],
                body[3],
                proto(body[5]),
                be(&body[6..8])
            ),
            (0x06 | 0x16 | 0x26, 20) => format!(
                "{} [{}] {} {}",
                match kind {
                    0x06 => "IPv6 endpoint",
                    0x16 => "IPv6 multicast",
                    _ => "IPv6 SD endpoint",
                },
                std::net::Ipv6Addr::from(<[u8; 16]>::try_from(&body[..16]).expect("16 bytes")),
                proto(body[17]),
                be(&body[18..20])
            ),
            (0x01, _) => {
                // Configuration option: length-prefixed "key=value" strings.
                let mut items = Vec::new();
                let mut i = 0;
                while i < body.len() && body[i] != 0 {
                    let l = usize::from(body[i]);
                    if let Some(s) = body.get(i + 1..i + 1 + l) {
                        items.push(String::from_utf8_lossy(s).into_owned());
                    }
                    i += 1 + l;
                }
                format!("Configuration {}", items.join("; "))
            }
            (0x02, 4) => format!(
                "Load balancing priority {} weight {}",
                be(&body[0..2]),
                be(&body[2..4])
            ),
            _ => format!("type 0x{kind:02X} · {}", hex(body)),
        };
        n += 1;
        fields.push(field(&format!("Option {}", n - 1), value, at, 3 + len));
        cursor += 3 + len;
    }
    let summary = if names.is_empty() {
        "no entries".to_string()
    } else {
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for name in names {
            match counts.iter_mut().find(|(n, _)| *n == name) {
                Some((_, c)) => *c += 1,
                None => counts.push((name, 1)),
            }
        }
        counts
            .iter()
            .map(|(n, c)| {
                if *c > 1 {
                    format!("{c}× {n}")
                } else {
                    (*n).to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    FrameLayer {
        protocol: "SOME/IP-SD".into(),
        summary,
        fields,
    }
}

// ------------------------------------------------------------------ SecOC

/// SP-025: a secured PDU split into authentic part, freshness and MAC, with the check.
pub fn secoc_layer(split: &SecocSplit, data_id: u16, offset: usize) -> FrameLayer {
    let verdict = match (split.key_known, split.verified_freshness) {
        (false, _) => "MAC not checked (no key)".to_string(),
        (true, Some(fv)) => format!("MAC verified · freshness {fv}"),
        (true, None) => "MAC FAILED".to_string(),
    };
    FrameLayer {
        protocol: "SecOC".into(),
        summary: verdict.clone(),
        fields: vec![
            field("Data ID", format!("0x{data_id:04X}"), offset, 0),
            field(
                "Authentic PDU",
                format!("{} bytes", split.authentic_len),
                offset,
                split.authentic_len,
            ),
            field(
                "Freshness (truncated)",
                split.truncated_freshness.to_string(),
                offset + split.authentic_len,
                split.freshness_len,
            ),
            field(
                "MAC (truncated)",
                format!("{} bytes", split.mac_len),
                offset + split.authentic_len + split.freshness_len,
                split.mac_len,
            ),
            field("Verification", verdict, offset, 0),
        ],
    }
}

fn try_secoc(
    layers: &mut Vec<FrameLayer>,
    hints: &DecodeHints,
    scope: SecocScope,
    bytes: &[u8],
    offset: usize,
) {
    if let Some(hint) = hints.secoc_for(scope) {
        if let Some(split) = hint.split_and_verify(bytes) {
            layers.push(secoc_layer(&split, hint.data_id, offset));
        }
    }
}

pub fn someip_secoc(
    layers: &mut Vec<FrameLayer>,
    hints: Option<&DecodeHints>,
    h: &someip::SomeIpHeader,
    payload: &[u8],
    offset: usize,
) {
    if let Some(hints) = hints {
        let scope = SecocScope::Someip {
            service: h.service_id,
            method: h.method_id,
        };
        try_secoc(layers, hints, scope, payload, offset);
    }
}

// ------------------------------------------------------------------ UDP-level PDUs

/// SP-023/SP-024/SP-025: UdpNm, SoAd PDU containers and SecOC on the ports a
/// loaded rest-bus config names. Returns true when it claimed the payload.
pub fn udp_autosar(
    layers: &mut Vec<FrameLayer>,
    hints: Option<&DecodeHints>,
    src: u16,
    dst: u16,
    payload: &[u8],
    offset: usize,
) -> bool {
    let Some(hints) = hints else { return false };
    if hints.is_nm_port(src, dst) {
        // SP-023, RB-021: the configured layout says where node id and CBV sit.
        let layout = hints.nm_layout(src, dst);
        let header = layout.header_len();
        if payload.len() >= header {
            let cbv = layout.cbv.map(|i| payload[i]);
            let bits = cbv.map_or_else(Vec::new, |cbv| {
                [
                    (0x01, "Repeat Message Request"),
                    (0x08, "NM Coordinator Sleep"),
                    (0x10, "Active Wakeup"),
                    (0x20, "Partial Network Learning"),
                    (0x40, "Partial Network Information"),
                ]
                .iter()
                .filter(|(b, _)| cbv & b != 0)
                .map(|(_, n)| *n)
                .collect::<Vec<_>>()
            });
            let flags = if bits.is_empty() {
                String::new()
            } else {
                format!(" ({})", bits.join(", "))
            };
            let mut summary = Vec::new();
            let mut fields = Vec::new();
            for (i, &byte) in payload.iter().enumerate().take(header) {
                if layout.nid == Some(i) {
                    summary.push(format!("node 0x{byte:02X}"));
                    fields.push(field(
                        "Source node ID",
                        format!("0x{byte:02X}"),
                        offset + i,
                        1,
                    ));
                } else if layout.cbv == Some(i) {
                    summary.push(format!("CBV 0x{byte:02X}{flags}"));
                    fields.push(field(
                        "Control bit vector",
                        format!(
                            "0x{byte:02X}{}",
                            if bits.is_empty() {
                                String::new()
                            } else {
                                format!(" {}", bits.join(", "))
                            }
                        ),
                        offset + i,
                        1,
                    ));
                }
            }
            if layout.nid.is_none() {
                summary.push("no node id".into());
            }
            fields.push(field(
                "User data",
                hex(&payload[header..]),
                offset + header,
                payload.len() - header,
            ));
            layers.push(FrameLayer {
                protocol: "UdpNm".into(),
                summary: summary.join(" · "),
                fields,
            });
            return true;
        }
    }
    if hints.is_pdu_port(src, dst) {
        if let Some(pdus) = radeau_restbus::parse_pdu_container(payload) {
            let count = pdus.len();
            for (n, pdu) in pdus.iter().enumerate() {
                let at = offset + pdu.offset;
                layers.push(FrameLayer {
                    protocol: if count == 1 {
                        "AUTOSAR PDU".into()
                    } else {
                        format!("AUTOSAR PDU ({}/{count})", n + 1)
                    },
                    summary: format!("ID 0x{:08X} · {} bytes", pdu.id, pdu.data.len()),
                    fields: vec![
                        field("PDU ID", format!("0x{:08X}", pdu.id), at, 4),
                        field("Length", pdu.data.len().to_string(), at + 4, 4),
                        field("Data", hex(pdu.data), at + 8, pdu.data.len()),
                    ],
                });
                try_secoc(layers, hints, SecocScope::Pdu(pdu.id), pdu.data, at + 8);
            }
            return true;
        }
    }
    if hints.secoc_for(SecocScope::UdpPort(dst)).is_some() {
        layers.push(FrameLayer {
            protocol: "PDU".into(),
            summary: format!("{} bytes", payload.len()),
            fields: vec![field("Data", hex(payload), offset, payload.len())],
        });
        try_secoc(layers, hints, SecocScope::UdpPort(dst), payload, offset);
        return true;
    }
    false
}

// ------------------------------------------------------------------ gPTP

fn timestamp(bytes: &[u8]) -> String {
    let seconds = be(&bytes[0..6]);
    let nanos = be(&bytes[6..10]);
    format!("{seconds}.{nanos:09} s")
}

fn port_identity(bytes: &[u8]) -> String {
    format!(
        "{}:{}",
        hex(&bytes[..8]).replace(' ', ""),
        be(&bytes[8..10])
    )
}

/// PT-009: the body fields of Announce, Pdelay_Req/Resp/RespFollowUp and Signaling.
pub fn gptp_body_fields(msg_type: u8, msg: &[u8], offset: usize) -> Vec<FrameField> {
    let mut fields = Vec::new();
    if let Some(log) = msg.get(33) {
        fields.push(field(
            "Log message interval",
            (*log as i8).to_string(),
            offset + 33,
            1,
        ));
    }
    match msg_type {
        0xB if msg.len() >= 64 => {
            fields.push(field(
                "Current UTC offset",
                be(&msg[44..46]).to_string(),
                offset + 44,
                2,
            ));
            fields.push(field("Priority 1", msg[47].to_string(), offset + 47, 1));
            fields.push(field("Clock class", msg[48].to_string(), offset + 48, 1));
            fields.push(field(
                "Clock accuracy",
                format!("0x{:02X}", msg[49]),
                offset + 49,
                1,
            ));
            fields.push(field(
                "Offset scaled log variance",
                be(&msg[50..52]).to_string(),
                offset + 50,
                2,
            ));
            fields.push(field("Priority 2", msg[52].to_string(), offset + 52, 1));
            fields.push(field(
                "Grandmaster identity",
                hex(&msg[53..61]).replace(' ', ":"),
                offset + 53,
                8,
            ));
            fields.push(field(
                "Steps removed",
                be(&msg[61..63]).to_string(),
                offset + 61,
                2,
            ));
            fields.push(field(
                "Time source",
                format!("0x{:02X}", msg[63]),
                offset + 63,
                1,
            ));
        }
        0x2 if msg.len() >= 44 => {
            fields.push(field(
                "Origin timestamp",
                timestamp(&msg[34..44]),
                offset + 34,
                10,
            ));
        }
        0x3 if msg.len() >= 54 => {
            fields.push(field(
                "Request receipt timestamp",
                timestamp(&msg[34..44]),
                offset + 34,
                10,
            ));
            fields.push(field(
                "Requesting port identity",
                port_identity(&msg[44..54]),
                offset + 44,
                10,
            ));
        }
        0xA if msg.len() >= 54 => {
            fields.push(field(
                "Response origin timestamp",
                timestamp(&msg[34..44]),
                offset + 34,
                10,
            ));
            fields.push(field(
                "Requesting port identity",
                port_identity(&msg[44..54]),
                offset + 44,
                10,
            ));
        }
        0xC if msg.len() >= 44 => {
            fields.push(field(
                "Target port identity",
                port_identity(&msg[34..44]),
                offset + 34,
                10,
            ));
        }
        _ => {}
    }
    fields
}

/// Where a message's TLVs start (after the fixed body), per IEEE 1588/802.1AS.
fn tlv_start(msg_type: u8) -> Option<usize> {
    match msg_type {
        0x8 => Some(44), // Follow_Up
        0xB => Some(64), // Announce
        0xC => Some(44), // Signaling
        _ => None,
    }
}

const OUI_IEEE_8021: u32 = 0x00_80C2;
pub const OUI_AUTOSAR: u32 = 0x1A_75FB;

/// PT-009/PT-010: TLVs after the message body — 802.1AS Follow_Up information,
/// path trace, message interval request, and the AUTOSAR Time Sync TLV.
pub fn gptp_tlv_layers(layers: &mut Vec<FrameLayer>, msg_type: u8, msg: &[u8], offset: usize) {
    let Some(mut at) = tlv_start(msg_type) else {
        return;
    };
    // messageLength bounds the TLV area when it is sane.
    let declared = msg.get(2..4).map_or(msg.len(), |b| be(b) as usize);
    // TR-029: a message cut short of its fixed body has no TLV area.
    let end = declared.max(at).min(msg.len());
    while at + 4 <= end {
        let tlv_type = be(&msg[at..at + 2]) as u16;
        let len = be(&msg[at + 2..at + 4]) as usize;
        let Some(value) = msg.get(at + 4..at + 4 + len) else {
            layers.push(FrameLayer {
                protocol: "gPTP TLV".into(),
                summary: format!("malformed: type 0x{tlv_type:04X} length {len} overruns"),
                fields: vec![],
            });
            return;
        };
        let base = offset + at;
        match tlv_type {
            0x0003 if value.len() >= 6 => {
                let oui = be(&value[0..3]) as u32;
                let subtype = be(&value[3..6]) as u32;
                if oui == OUI_IEEE_8021 && subtype == 1 && value.len() >= 28 {
                    let rate = be(&value[6..10]) as u32 as i32;
                    #[allow(clippy::cast_precision_loss)]
                    let ratio = 1.0 + f64::from(rate) / 2f64.powi(41);
                    layers.push(FrameLayer {
                        protocol: "802.1AS Follow_Up TLV".into(),
                        summary: format!(
                            "rate ratio {ratio:.9} · GM time base {}",
                            be(&value[10..12])
                        ),
                        fields: vec![
                            field(
                                "Cumulative scaled rate offset",
                                format!("{rate} (ratio {ratio:.12})"),
                                base + 10,
                                4,
                            ),
                            field(
                                "GM time base indicator",
                                be(&value[10..12]).to_string(),
                                base + 14,
                                2,
                            ),
                            field("Last GM phase change", hex(&value[12..24]), base + 16, 12),
                            field(
                                "Scaled last GM frequency change",
                                (be(&value[24..28]) as u32 as i32).to_string(),
                                base + 28,
                                4,
                            ),
                        ],
                    });
                } else if oui == OUI_AUTOSAR {
                    layers.push(autosar_tsync_layer(value, subtype, base));
                } else {
                    layers.push(FrameLayer {
                        protocol: "gPTP TLV".into(),
                        summary: format!(
                            "organization extension OUI {oui:06X} subtype {subtype:06X}"
                        ),
                        fields: vec![field(
                            "Data",
                            hex(&value[6..]),
                            base + 10,
                            len.saturating_sub(6),
                        )],
                    });
                }
            }
            0x0008 => {
                let hops = value
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|c| hex(c).replace(' ', ""))
                    .collect::<Vec<_>>();
                layers.push(FrameLayer {
                    protocol: "gPTP Path trace TLV".into(),
                    summary: format!("{} clock(s)", hops.len()),
                    fields: hops
                        .iter()
                        .enumerate()
                        .map(|(i, h)| {
                            field(&format!("Clock {}", i + 1), h.clone(), base + 4 + i * 8, 8)
                        })
                        .collect(),
                });
            }
            _ => layers.push(FrameLayer {
                protocol: "gPTP TLV".into(),
                summary: format!("type 0x{tlv_type:04X} · {len} bytes"),
                fields: vec![field("Data", hex(value), base + 4, len)],
            }),
        }
        at += 4 + len;
    }
}

/// PT-010: AUTOSAR Time Synchronization TLV and its sub-TLVs (PRS_TimeSyncProtocol).
fn autosar_tsync_layer(value: &[u8], subtype: u32, base: usize) -> FrameLayer {
    let mut fields = vec![
        field("Organization ID", "1A:75:FB (AUTOSAR)".into(), base + 4, 3),
        field(
            "Organization subtype",
            format!("0x{subtype:06X}"),
            base + 7,
            3,
        ),
    ];
    let mut names = Vec::new();
    let mut at = 6usize;
    while at + 2 <= value.len() {
        let kind = value[at];
        let len = usize::from(value[at + 1]);
        let Some(body) = value.get(at + 2..at + 2 + len) else {
            fields.push(field(
                "Sub-TLV",
                format!("type 0x{kind:02X} overruns"),
                base + 4 + at,
                2,
            ));
            break;
        };
        let off = base + 4 + at;
        let (name, detail) = autosar_sub_tlv(kind, body);
        names.push(name);
        fields.push(field(name, detail, off, 2 + len));
        at += 2 + len;
    }
    FrameLayer {
        protocol: "AUTOSAR TimeSync TLV".into(),
        summary: if names.is_empty() {
            "no sub-TLVs".into()
        } else {
            names.join(", ")
        },
        fields,
    }
}

fn status_text(status: u8) -> String {
    // Bit 0: SGW — 0 SyncToGTM, 1 SyncToSubDomain.
    format!(
        "0x{status:02X} ({})",
        if status & 0x01 != 0 {
            "SyncToSubDomain"
        } else {
            "SyncToGTM"
        }
    )
}

fn user_data_text(b: &[u8]) -> String {
    let n = usize::from(b[0]).min(3);
    format!("{n} byte(s): {}", hex(&b[1..1 + n]))
}

/// Sub-TLV types and layouts from AUTOSAR PRS_TimeSyncProtocol (R22-11) §4.3.1.4.
fn autosar_sub_tlv(kind: u8, b: &[u8]) -> (&'static str, String) {
    match (kind, b.len()) {
        (0x28, 3) => {
            let covered = [
                (0x01, "messageLength"),
                (0x02, "domainNumber"),
                (0x04, "correctionField"),
                (0x08, "sourcePortIdentity"),
                (0x10, "sequenceId"),
                (0x20, "preciseOriginTimestamp"),
            ]
            .iter()
            .filter(|(bit, _)| b[0] & bit != 0)
            .map(|(_, n)| *n)
            .collect::<Vec<_>>();
            (
                "Time Secured",
                format!(
                    "CRC_Time_Flags 0x{:02X} [{}] · CRC_Time_0 0x{:02X} · CRC_Time_1 0x{:02X}",
                    b[0],
                    covered.join(", "),
                    b[1],
                    b[2]
                ),
            )
        }
        (0x50, 2) => (
            "Status Secured",
            format!("{} · CRC_Status 0x{:02X}", status_text(b[0]), b[1]),
        ),
        (0x51, 2) => ("Status Not Secured", status_text(b[0])),
        (0x60, 5) => (
            "UserData Secured",
            format!("{} · CRC_UserData 0x{:02X}", user_data_text(&b[..4]), b[4]),
        ),
        (0x61, 5) => ("UserData Not Secured", user_data_text(&b[..4])),
        (0x44 | 0x34, 17) => {
            let text = format!(
                "domain {} · offset {}.{:09} s · {} · user data {}",
                b[0],
                be(&b[1..7]),
                be(&b[7..11]),
                status_text(b[11]),
                user_data_text(&b[12..16])
            );
            if kind == 0x44 {
                ("OFS Secured", format!("{text} · CRC_OFS 0x{:02X}", b[16]))
            } else {
                ("OFS Not Secured", text)
            }
        }
        (0x70, n) if n >= 2 => {
            let flags = [
                (0x01, "ICV with FV"),
                (0x02, "ICV generation failed"),
                (0x04, "ICV in multiple Sub-TLV"),
            ]
            .iter()
            .filter(|(bit, _)| b[0] & bit != 0)
            .map(|(_, n)| *n)
            .collect::<Vec<_>>();
            (
                "Time Authenticated",
                format!(
                    "ICV_Flags 0x{:02X} [{}] · sequence {} · {} bytes",
                    b[0],
                    flags.join(", "),
                    b[1],
                    n - 2
                ),
            )
        }
        _ => ("Sub-TLV", format!("type 0x{kind:02X} · {}", hex(b))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sd_layer_names_entries_and_options_sd_008() {
        // SD-008: offer + subscribe-ack with an IPv4 endpoint option.
        let mut p = vec![0xC0, 0, 0, 0, 0, 0, 0, 32];
        p.extend_from_slice(&[1, 0, 0, 0x10, 0x13, 0x01, 0, 1, 1, 0, 0, 3, 0, 0, 0, 0]);
        p.extend_from_slice(&[7, 0, 0, 0, 0x13, 0x01, 0, 1, 1, 0, 0, 3, 0, 0, 0, 5]);
        p.extend_from_slice(&[0, 0, 0, 12, 0, 9, 4, 0, 10, 0, 0, 1, 0, 0x11, 0x75, 0x35]);
        let layer = sd_layer(&p, 100);
        assert_eq!(layer.summary, "OfferService, SubscribeEventgroupAck");
        assert!(layer.fields[1]
            .value
            .contains("OfferService 0x1301:0x0001 v1 TTL 3"));
        assert!(layer.fields[2].value.contains("eventgroup 0x0005"));
        assert_eq!(layer.fields[3].value, "IPv4 endpoint 10.0.0.1 UDP 30005");
        assert_eq!(layer.fields[3].offset, 100 + 44);
    }

    #[test]
    fn someip_fields_name_type_and_return_code_sp_026() {
        // SP-026
        let h = someip::SomeIpHeader {
            service_id: 0x1234,
            method_id: 0x8001,
            length: 8,
            client_id: 0,
            session_id: 1,
            protocol_version: 1,
            interface_version: 2,
            message_type: 0x81,
            return_code: 0x03,
        };
        let f = someip_fields(&h, 42);
        assert_eq!(f[1].value, "0x8001 (event)");
        assert_eq!(f[7].value, "0x81 ERROR");
        assert_eq!(f[8].value, "0x03 E_UNKNOWN_METHOD");
        assert_eq!(f[8].offset, 57);
    }

    #[test]
    fn follow_up_information_tlv_pt_009() {
        // PT-009
        let mut msg = vec![0u8; 44];
        msg[0] = 0x18;
        msg[1] = 0x02;
        msg[2..4].copy_from_slice(&76u16.to_be_bytes());
        msg.extend_from_slice(&[0, 3, 0, 28, 0x00, 0x80, 0xC2, 0, 0, 1]);
        msg.extend_from_slice(&(1i32 << 21).to_be_bytes()); // rate offset
        msg.extend_from_slice(&[0, 7]);
        msg.extend_from_slice(&[0; 12]);
        msg.extend_from_slice(&[0; 4]);
        let mut layers = Vec::new();
        gptp_tlv_layers(&mut layers, 0x8, &msg, 14);
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].protocol, "802.1AS Follow_Up TLV");
        assert!(
            layers[0].summary.contains("rate ratio 1.000000954"),
            "{}",
            layers[0].summary
        );
        assert_eq!(layers[0].fields[1].value, "7");
        assert_eq!(layers[0].fields[0].offset, 14 + 44 + 10);
    }

    #[test]
    fn autosar_tsync_sub_tlvs_pt_010() {
        // PT-010: AUTOSAR TLV after the 802.1AS TLV, sub-TLVs per PRS_TimeSyncProtocol.
        let mut msg = vec![0u8; 44];
        msg[0] = 0x18;
        msg.extend_from_slice(&[0, 3, 0, 28, 0x00, 0x80, 0xC2, 0, 0, 1]);
        msg.extend_from_slice(&[0; 22]);
        let subs: &[u8] = &[
            0x28, 3, 0x21, 0xAA, 0xBB, // time secured: messageLength + preciseOriginTimestamp
            0x51, 2, 0x01, 0, // status not secured: SyncToSubDomain
            0x60, 5, 2, 0x11, 0x22, 0, 0x5A, // user data secured
            0x34, 17, 16, 0, 0, 0, 0, 0, 2, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, // OFS not secured
        ];
        msg.extend_from_slice(&[0, 3]);
        msg.extend_from_slice(&((6 + subs.len()) as u16).to_be_bytes());
        msg.extend_from_slice(&[0x1A, 0x75, 0xFB, 0x60, 0x56, 0x76]);
        msg.extend_from_slice(subs);
        let len = msg.len() as u16;
        msg[2..4].copy_from_slice(&len.to_be_bytes());
        let mut layers = Vec::new();
        gptp_tlv_layers(&mut layers, 0x8, &msg, 0);
        assert_eq!(layers.len(), 2);
        let a = &layers[1];
        assert_eq!(a.protocol, "AUTOSAR TimeSync TLV");
        assert_eq!(
            a.summary,
            "Time Secured, Status Not Secured, UserData Secured, OFS Not Secured"
        );
        assert!(a.fields[2]
            .value
            .contains("[messageLength, preciseOriginTimestamp]"));
        assert_eq!(a.fields[3].value, "0x01 (SyncToSubDomain)");
        assert!(a.fields[4].value.starts_with("2 byte(s): 11 22"));
        assert!(a.fields[5]
            .value
            .starts_with("domain 16 · offset 2.000000005 s"));
        assert_eq!(a.fields[2].offset, 76 + 10);
    }

    #[test]
    fn example_restbus_decodes_end_to_end_sp_023_sp_024_sp_025() {
        // SP-023, SP-024, SP-025, RB-010: every frame the example rest-bus sends
        // dissects fully with the hints its config publishes; SecOC verifies.
        let config = radeau_restbus::parse(radeau_restbus::EXAMPLE_CONFIG).unwrap();
        let hints = radeau_restbus::DecodeHints::from_config(&config);
        let mut engine = radeau_restbus::Engine::new(&config).unwrap();
        engine.start(0);
        let mut frames = Vec::new();
        for t in 0..=200u64 {
            engine.poll(t * 1_000_000, |f| {
                frames.push(f.to_vec());
                Ok(())
            });
        }
        let mut seen = std::collections::BTreeMap::new();
        for wire in &frames {
            let d = crate::dissect::dissect_with_hints(0, 0.0, wire, None, Some(&hints));
            for l in &d.layers {
                *seen.entry(l.protocol.clone()).or_insert(0) += 1;
                assert!(!l.summary.starts_with("malformed"), "{l:?}");
                if l.protocol == "SecOC" {
                    assert!(l.summary.starts_with("MAC verified"), "{l:?}");
                }
            }
        }
        for protocol in [
            "802.1Q",
            "UdpNm",
            "AUTOSAR PDU (1/2)",
            "AUTOSAR PDU (2/2)",
            "SecOC",
            "SOME/IP",
            "SOME/IP-SD",
            "UDP",
        ] {
            assert!(
                seen.contains_key(protocol),
                "{protocol} missing from {seen:?}"
            );
        }
        // Door status (20 ms, SecOC) + vehicle speed PDU (10 ms, SecOC) over 200 ms.
        assert_eq!(seen["SecOC"], 11 + 21);
        let nm = frames
            .iter()
            .map(|w| crate::dissect::dissect_with_hints(0, 0.0, w, None, Some(&hints)))
            .find(|d| {
                d.layers
                    .iter()
                    .any(|l| l.protocol == "UdpNm" && l.summary.contains("0x21"))
            })
            .unwrap();
        let nm = nm.layers.iter().find(|l| l.protocol == "UdpNm").unwrap();
        assert_eq!(nm.summary, "node 0x21 · CBV 0x10 (Active Wakeup)");
        // Without hints the same NM frame is just data.
        let plain = crate::dissect::dissect_with_hints(0, 0.0, &frames[0], None, None);
        assert!(plain
            .layers
            .iter()
            .all(|l| l.protocol != "UdpNm" && l.protocol != "SecOC"));
    }

    #[test]
    fn announce_body_fields_pt_009() {
        // PT-009
        let mut msg = vec![0u8; 64];
        msg[47] = 246;
        msg[48] = 248;
        msg[53..61].copy_from_slice(&[0, 0x1B, 0x19, 0xFF, 0xFE, 0, 0, 1]);
        let f = gptp_body_fields(0xB, &msg, 0);
        let gm = f.iter().find(|f| f.name == "Grandmaster identity").unwrap();
        assert_eq!(gm.value, "00:1B:19:FF:FE:00:00:01");
        assert_eq!(
            f.iter().find(|f| f.name == "Priority 1").unwrap().value,
            "246"
        );
    }

    #[test]
    fn udp_nm_decodes_configured_layout_sp_023_rb_021() {
        // SP-023, RB-021: CBV at byte 0 and no node id decode as configured.
        let config = radeau_restbus::parse(
            r#"{"version":1,"nodes":[{"name":"A","mac":"02:00:00:00:00:01","ip":"10.0.0.1"}],
               "messages":[{"name":"nm","node":"A","cycleMs":100,"dst":{"ip":"239.0.0.255","port":30600},
                 "type":"udpNm","nidPosition":"off","cbvPosition":"byte0","controlBitVector":"0x10","userData":"AB CD"}]}"#,
        )
        .unwrap();
        let hints = radeau_restbus::DecodeHints::from_config(&config);
        let mut engine = radeau_restbus::Engine::new(&config).unwrap();
        engine.start(0);
        let mut wire = Vec::new();
        engine.poll(0, |f| {
            wire = f.to_vec();
            Ok(())
        });
        let d = crate::dissect::dissect_with_hints(0, 0.0, &wire, None, Some(&hints));
        let nm = d.layers.iter().find(|l| l.protocol == "UdpNm").unwrap();
        assert_eq!(nm.summary, "CBV 0x10 (Active Wakeup) · no node id");
        assert!(
            nm.fields.iter().all(|f| f.name != "Source node ID"),
            "{nm:?}"
        );
        let user = nm.fields.iter().find(|f| f.name == "User data").unwrap();
        assert_eq!(user.value, "AB CD");
    }
}
