//! gPTP (IEEE 802.1AS) message codec — minimal v0.1.3 cut.
//!
//! gPTP rides directly on Ethernet (EtherType 0x88F7, multicast
//! 01:80:C2:00:00:0E). This cut decodes enough of the common PTP header for
//! classification and Trace display: message type, domain, sequence id,
//! correction, and the origin timestamp for Sync/FollowUp. Full offset/rate
//! math arrives with the PT- requirements (v0.4.2). Bounded, panic-free.
//!
//! CONTRACT (pinned): the signatures and types below are what the capture
//! reader and `ecu-netsim` compile against.

use crate::ParseError;

/// EtherType for gPTP frames.
pub const ETHERTYPE_GPTP: u16 = 0x88F7;
/// gPTP link-local multicast destination.
pub const GPTP_MULTICAST: [u8; 6] = [0x01, 0x80, 0xC2, 0x00, 0x00, 0x0E];

/// PTP message-type codes (low nibble of the first byte). PT-005.
pub const MSG_SYNC: u8 = 0x0;
pub const MSG_FOLLOW_UP: u8 = 0x8;
pub const MSG_PDELAY_REQ: u8 = 0x2;
pub const MSG_PDELAY_RESP: u8 = 0x3;
pub const MSG_ANNOUNCE: u8 = 0xB;
/// Pdelay_Resp_Follow_Up (two-step peer delay). PT-006.
pub const MSG_PDELAY_RESP_FOLLOW_UP: u8 = 0xA;

/// Common PTP header length on the wire.
pub const HEADER_LEN: usize = 34;

/// Minimal parsed gPTP message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GptpMessage {
    /// Low nibble of byte 0 (MSG_* above).
    pub msg_type: u8,
    pub domain: u8,
    pub sequence_id: u16,
    /// correctionField, nanoseconds (upper 48 bits of the 64-bit field).
    pub correction_ns: i64,
    /// originTimestamp / preciseOriginTimestamp in ns since epoch, for
    /// Sync / FollowUp bodies; None for header-only message types.
    pub origin_timestamp_ns: Option<u128>,
}

/// Parse a gPTP message from an Ethernet L2 payload (bytes after the 0x88F7
/// EtherType). `Truncated` for short input, `Malformed` for a bad transport
/// specific / version nibble.
pub fn parse(l2_payload: &[u8]) -> Result<GptpMessage, ParseError> {
    let header = l2_payload.get(..HEADER_LEN).ok_or(ParseError::Truncated)?;
    if header[0] >> 4 != 1 {
        return Err(ParseError::Malformed);
    }
    parse_any_transport(l2_payload)
}

/// Parse a PTP message regardless of the transportSpecific / majorSdoId
/// nibble: IEEE 1588 over UDP (ports 319/320) carries 0 where gPTP over
/// Ethernet carries 1. Only versionPTP == 2 is required.
pub fn parse_any_transport(l2_payload: &[u8]) -> Result<GptpMessage, ParseError> {
    let header = l2_payload.get(..HEADER_LEN).ok_or(ParseError::Truncated)?;
    if header[1] & 0x0f != 2 {
        return Err(ParseError::Malformed);
    }
    let msg_type = header[0] & 0x0f;
    let origin_timestamp_ns = if msg_type == MSG_SYNC || msg_type == MSG_FOLLOW_UP {
        let timestamp = l2_payload
            .get(HEADER_LEN..HEADER_LEN + 10)
            .ok_or(ParseError::Truncated)?;
        let seconds = u64::from_be_bytes([
            0,
            0,
            timestamp[0],
            timestamp[1],
            timestamp[2],
            timestamp[3],
            timestamp[4],
            timestamp[5],
        ]);
        let nanos = u32::from_be_bytes(timestamp[6..10].try_into().expect("exact slice"));
        Some(u128::from(seconds) * 1_000_000_000 + u128::from(nanos))
    } else {
        None
    };
    Ok(GptpMessage {
        msg_type,
        domain: header[4],
        sequence_id: u16::from_be_bytes([header[30], header[31]]),
        correction_ns: i64::from_be_bytes(header[8..16].try_into().expect("exact slice")) >> 16,
        origin_timestamp_ns,
    })
}

/// Serialize a gPTP message as an Ethernet L2 payload. PT-005.
pub fn build(msg: &GptpMessage, out: &mut Vec<u8>) {
    let has_timestamp = matches!(msg.msg_type, MSG_SYNC | MSG_FOLLOW_UP);
    out.push(0x10 | (msg.msg_type & 0x0f)); // 802.1AS transportSpecific = 1
    out.push(0x02); // PTP version 2
    out.extend_from_slice(&if has_timestamp { 44u16 } else { 34u16 }.to_be_bytes());
    out.push(msg.domain);
    out.push(0);
    out.extend_from_slice(&[0, 0]); // flagField
    out.extend_from_slice(&((msg.correction_ns.wrapping_shl(16)).to_be_bytes()));
    // Keep the pinned 34-byte common header's sequenceId at byte 30.
    out.extend_from_slice(&[0; 14]); // sourcePortIdentity / reserved extension
    out.extend_from_slice(&msg.sequence_id.to_be_bytes());
    out.push(0);
    out.push(0x7f);
    if has_timestamp {
        let ns = msg.origin_timestamp_ns.unwrap_or(0);
        let seconds = (ns / 1_000_000_000).min(0x0000_ffff_ffff_ffff) as u64;
        out.extend_from_slice(&seconds.to_be_bytes()[2..]);
        out.extend_from_slice(&((ns % 1_000_000_000) as u32).to_be_bytes());
    }
}

/// sourcePortIdentity / requestingPortIdentity: an EUI-64 clock identity
/// and a port number. PT-006.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct PortIdentity {
    pub clock_identity: [u8; 8],
    pub port_number: u16,
}

impl PortIdentity {
    /// The clock identity derived from a MAC address (EUI-48 → EUI-64 by
    /// inserting FF:FE, IEEE 1588 7.5.2.2.2).
    pub fn from_mac(mac: [u8; 6], port_number: u16) -> Self {
        Self {
            clock_identity: [mac[0], mac[1], mac[2], 0xff, 0xfe, mac[3], mac[4], mac[5]],
            port_number,
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.clock_identity);
        out.extend_from_slice(&self.port_number.to_be_bytes());
    }

    fn read(bytes: &[u8]) -> Self {
        Self {
            clock_identity: bytes[..8].try_into().expect("exact slice"),
            port_number: u16::from_be_bytes([bytes[8], bytes[9]]),
        }
    }
}

/// The Announce body fields (IEEE 1588 13.5). PT-006.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnnounceBody {
    pub current_utc_offset: i16,
    pub priority1: u8,
    pub clock_class: u8,
    pub clock_accuracy: u8,
    pub offset_scaled_log_variance: u16,
    pub priority2: u8,
    pub grandmaster_identity: [u8; 8],
    pub steps_removed: u16,
    pub time_source: u8,
}

/// The body of a full gPTP message, per message type. Timestamps are ns
/// since the PTP epoch (48-bit seconds + 32-bit nanoseconds on the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PtpBody {
    /// Two-step Sync: the originTimestamp is reserved (sent as given).
    Sync {
        origin_ns: u128,
    },
    /// Follow_Up with the 802.1AS Follow_Up information TLV.
    FollowUp {
        precise_origin_ns: u128,
        cumulative_scaled_rate_offset: i32,
    },
    PdelayReq,
    PdelayResp {
        request_receipt_ns: u128,
        requesting: PortIdentity,
    },
    PdelayRespFollowUp {
        response_origin_ns: u128,
        requesting: PortIdentity,
    },
    Announce(AnnounceBody),
}

impl PtpBody {
    pub fn msg_type(&self) -> u8 {
        match self {
            Self::Sync { .. } => MSG_SYNC,
            Self::FollowUp { .. } => MSG_FOLLOW_UP,
            Self::PdelayReq => MSG_PDELAY_REQ,
            Self::PdelayResp { .. } => MSG_PDELAY_RESP,
            Self::PdelayRespFollowUp { .. } => MSG_PDELAY_RESP_FOLLOW_UP,
            Self::Announce(_) => MSG_ANNOUNCE,
        }
    }
}

/// A full gPTP message: common header plus the typed body. PT-006.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtpMessage {
    pub domain: u8,
    pub sequence_id: u16,
    /// correctionField in whole ns.
    pub correction_ns: i64,
    pub source: PortIdentity,
    pub log_message_interval: i8,
    pub body: PtpBody,
}

/// Byte length of the 802.1AS Follow_Up information TLV (with its header).
pub const FOLLOW_UP_TLV_LEN: usize = 32;

fn write_timestamp(ns: u128, out: &mut Vec<u8>) {
    let seconds = (ns / 1_000_000_000).min(0x0000_ffff_ffff_ffff) as u64;
    out.extend_from_slice(&seconds.to_be_bytes()[2..]);
    out.extend_from_slice(&((ns % 1_000_000_000) as u32).to_be_bytes());
}

fn read_timestamp(bytes: &[u8]) -> u128 {
    let seconds = u64::from_be_bytes([
        0, 0, bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5],
    ]);
    let nanos = u32::from_be_bytes(bytes[6..10].try_into().expect("exact slice"));
    u128::from(seconds) * 1_000_000_000 + u128::from(nanos)
}

/// Serializes a full gPTP message (802.1AS transportSpecific 1, version 2)
/// as an Ethernet L2 payload: twoStep flag on Sync and Pdelay_Resp,
/// ptpTimescale on Sync, Follow_Up and Announce, the controlField per type.
/// PT-005, PT-006.
pub fn build_message(msg: &PtpMessage, out: &mut Vec<u8>) {
    let start = out.len();
    let msg_type = msg.body.msg_type();
    out.push(0x10 | msg_type);
    out.push(0x02);
    out.extend_from_slice(&[0, 0]); // messageLength, patched below
    out.push(msg.domain);
    out.push(0);
    let two_step = matches!(msg.body, PtpBody::Sync { .. } | PtpBody::PdelayResp { .. });
    let timescale = matches!(
        msg.body,
        PtpBody::Sync { .. } | PtpBody::FollowUp { .. } | PtpBody::Announce(_)
    );
    out.push(if two_step { 0x02 } else { 0 });
    out.push(if timescale { 0x08 } else { 0 });
    out.extend_from_slice(&msg.correction_ns.wrapping_shl(16).to_be_bytes());
    out.extend_from_slice(&[0; 4]);
    msg.source.write(out);
    out.extend_from_slice(&msg.sequence_id.to_be_bytes());
    out.push(match msg.body {
        PtpBody::Sync { .. } => 0,
        PtpBody::FollowUp { .. } => 2,
        _ => 5,
    });
    out.push(msg.log_message_interval.cast_unsigned());
    match msg.body {
        PtpBody::Sync { origin_ns } => write_timestamp(origin_ns, out),
        PtpBody::FollowUp {
            precise_origin_ns,
            cumulative_scaled_rate_offset,
        } => {
            write_timestamp(precise_origin_ns, out);
            out.extend_from_slice(&0x0003u16.to_be_bytes()); // ORGANIZATION_EXTENSION
            out.extend_from_slice(&28u16.to_be_bytes());
            out.extend_from_slice(&[0x00, 0x80, 0xC2, 0x00, 0x00, 0x01]);
            out.extend_from_slice(&cumulative_scaled_rate_offset.to_be_bytes());
            out.extend_from_slice(&0u16.to_be_bytes()); // gmTimeBaseIndicator
            out.extend_from_slice(&[0; 12]); // lastGmPhaseChange
            out.extend_from_slice(&0i32.to_be_bytes()); // scaledLastGmFreqChange
        }
        PtpBody::PdelayReq => out.extend_from_slice(&[0; 20]),
        PtpBody::PdelayResp {
            request_receipt_ns: ts,
            requesting,
        }
        | PtpBody::PdelayRespFollowUp {
            response_origin_ns: ts,
            requesting,
        } => {
            write_timestamp(ts, out);
            requesting.write(out);
        }
        PtpBody::Announce(a) => {
            out.extend_from_slice(&[0; 10]); // originTimestamp (reserved)
            out.extend_from_slice(&a.current_utc_offset.to_be_bytes());
            out.push(0);
            out.push(a.priority1);
            out.push(a.clock_class);
            out.push(a.clock_accuracy);
            out.extend_from_slice(&a.offset_scaled_log_variance.to_be_bytes());
            out.push(a.priority2);
            out.extend_from_slice(&a.grandmaster_identity);
            out.extend_from_slice(&a.steps_removed.to_be_bytes());
            out.push(a.time_source);
        }
    }
    let len = (out.len() - start) as u16;
    out[start + 2..start + 4].copy_from_slice(&len.to_be_bytes());
}

/// Parses a full gPTP message (any transportSpecific, version 2). Bodies
/// shorter than their type requires are `Truncated`; message types without
/// a typed body here (Delay_Req/Resp, Signaling, Management) are
/// `Malformed`. PT-006.
pub fn parse_message(l2_payload: &[u8]) -> Result<PtpMessage, ParseError> {
    let header = l2_payload.get(..HEADER_LEN).ok_or(ParseError::Truncated)?;
    if header[1] & 0x0f != 2 {
        return Err(ParseError::Malformed);
    }
    let msg_type = header[0] & 0x0f;
    let need = match msg_type {
        MSG_SYNC | MSG_FOLLOW_UP => 44,
        MSG_PDELAY_REQ | MSG_PDELAY_RESP | MSG_PDELAY_RESP_FOLLOW_UP => 54,
        MSG_ANNOUNCE => 64,
        _ => return Err(ParseError::Malformed),
    };
    let body = l2_payload
        .get(HEADER_LEN..need)
        .ok_or(ParseError::Truncated)?;
    let body = match msg_type {
        MSG_SYNC => PtpBody::Sync {
            origin_ns: read_timestamp(body),
        },
        MSG_FOLLOW_UP => {
            // The 802.1AS Follow_Up information TLV, when present.
            let tlv = l2_payload.get(44..44 + FOLLOW_UP_TLV_LEN);
            let rate = tlv
                .filter(|t| t[0..2] == [0, 3] && t[4..10] == [0x00, 0x80, 0xC2, 0x00, 0x00, 0x01])
                .map_or(0, |t| {
                    i32::from_be_bytes(t[10..14].try_into().expect("exact"))
                });
            PtpBody::FollowUp {
                precise_origin_ns: read_timestamp(body),
                cumulative_scaled_rate_offset: rate,
            }
        }
        MSG_PDELAY_REQ => PtpBody::PdelayReq,
        MSG_PDELAY_RESP => PtpBody::PdelayResp {
            request_receipt_ns: read_timestamp(body),
            requesting: PortIdentity::read(&body[10..20]),
        },
        MSG_PDELAY_RESP_FOLLOW_UP => PtpBody::PdelayRespFollowUp {
            response_origin_ns: read_timestamp(body),
            requesting: PortIdentity::read(&body[10..20]),
        },
        _ => PtpBody::Announce(AnnounceBody {
            current_utc_offset: i16::from_be_bytes([body[10], body[11]]),
            priority1: body[13],
            clock_class: body[14],
            clock_accuracy: body[15],
            offset_scaled_log_variance: u16::from_be_bytes([body[16], body[17]]),
            priority2: body[18],
            grandmaster_identity: body[19..27].try_into().expect("exact slice"),
            steps_removed: u16::from_be_bytes([body[27], body[28]]),
            time_source: body[29],
        }),
    };
    Ok(PtpMessage {
        domain: header[4],
        sequence_id: u16::from_be_bytes([header[30], header[31]]),
        correction_ns: i64::from_be_bytes(header[8..16].try_into().expect("exact slice")) >> 16,
        source: PortIdentity::read(&header[20..30]),
        log_message_interval: header[33].cast_signed(),
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> GptpMessage {
        GptpMessage {
            msg_type: MSG_SYNC,
            domain: 0,
            sequence_id: 0x1234,
            correction_ns: -2,
            origin_timestamp_ns: Some(5_000_000_007),
        }
    }
    #[test]
    fn known_vector_byte_exact_pt_001() {
        // PT-005
        let mut wire = Vec::new();
        build(&sample(), &mut wire);
        assert_eq!(&wire[..4], &[0x10, 2, 0, 44]);
        assert_eq!(&wire[8..16], &(-2i64 << 16).to_be_bytes());
        assert_eq!(&wire[30..32], &[0x12, 0x34]);
        assert_eq!(&wire[34..], &[0, 0, 0, 0, 0, 5, 0, 0, 0, 7]);
    }
    #[test]
    fn round_trip_pt_001() {
        // PT-005
        let mut wire = Vec::new();
        build(&sample(), &mut wire);
        assert_eq!(parse(&wire).unwrap(), sample());
    }
    #[test]
    fn header_only_message_types_round_trip_pt_001() {
        // PT-005
        for msg_type in [MSG_PDELAY_REQ, MSG_PDELAY_RESP, MSG_ANNOUNCE] {
            let msg = GptpMessage {
                msg_type,
                domain: 0,
                sequence_id: u16::from(msg_type),
                correction_ns: 17,
                origin_timestamp_ns: None,
            };
            let mut wire = Vec::new();
            build(&msg, &mut wire);
            assert_eq!(wire.len(), HEADER_LEN);
            assert_eq!(parse(&wire).unwrap(), msg);
        }
    }
    #[test]
    fn every_short_prefix_is_truncated() {
        let mut wire = Vec::new();
        build(&sample(), &mut wire);
        for n in 0..wire.len() {
            assert_eq!(parse(&wire[..n]).unwrap_err(), ParseError::Truncated);
        }
    }
    #[test]
    fn malformed_version_rejected() {
        let mut wire = Vec::new();
        build(&sample(), &mut wire);
        wire[1] = 3;
        assert_eq!(parse(&wire).unwrap_err(), ParseError::Malformed);
    }

    fn full(body: PtpBody) -> PtpMessage {
        PtpMessage {
            domain: 0,
            sequence_id: 0x0102,
            correction_ns: 150,
            source: PortIdentity::from_mac([2, 0x52, 0x41, 0x44, 0, 3], 1),
            log_message_interval: 0,
            body,
        }
    }

    #[test]
    fn full_messages_round_trip_with_their_lengths_pt_006() {
        // PT-006: every body the simulator emits survives build → parse.
        let requesting = PortIdentity::from_mac([2, 0x52, 0x41, 0x44, 0xff, 1], 3);
        let cases = [
            (PtpBody::Sync { origin_ns: 0 }, 44),
            (
                PtpBody::FollowUp {
                    precise_origin_ns: 12_000_000_123,
                    cumulative_scaled_rate_offset: -42,
                },
                76,
            ),
            (PtpBody::PdelayReq, 54),
            (
                PtpBody::PdelayResp {
                    request_receipt_ns: 1_000_000_500,
                    requesting,
                },
                54,
            ),
            (
                PtpBody::PdelayRespFollowUp {
                    response_origin_ns: 1_000_100_500,
                    requesting,
                },
                54,
            ),
            (
                PtpBody::Announce(AnnounceBody {
                    current_utc_offset: 37,
                    priority1: 246,
                    clock_class: 248,
                    clock_accuracy: 0xFE,
                    offset_scaled_log_variance: 0x4100,
                    priority2: 248,
                    grandmaster_identity: [2, 0x52, 0x41, 0xff, 0xfe, 0x44, 0, 5],
                    steps_removed: 0,
                    time_source: 0xA0,
                }),
                64,
            ),
        ];
        for (body, len) in cases {
            let msg = full(body);
            let mut wire = Vec::new();
            build_message(&msg, &mut wire);
            assert_eq!(wire.len(), len, "{body:?}");
            assert_eq!(u16::from_be_bytes([wire[2], wire[3]]) as usize, len);
            assert_eq!(parse_message(&wire).unwrap(), msg);
            // The pinned minimal parser still reads the common header.
            let minimal = parse(&wire).unwrap();
            assert_eq!(minimal.msg_type, body.msg_type());
            assert_eq!(minimal.correction_ns, 150);
            // The fixed body is required; the Follow_Up TLV is optional.
            let body_end = if len == 76 { 44 } else { len };
            for n in 0..body_end {
                assert_eq!(
                    parse_message(&wire[..n]).unwrap_err(),
                    ParseError::Truncated
                );
            }
        }
    }

    #[test]
    fn pdelay_resp_follow_up_vector_is_byte_exact_pt_006() {
        // PT-006: checked-in vector — two-step flags, controlField 5,
        // logMessageInterval 0x7F, correction in 2^-16 ns, timestamp and the
        // requesting port identity.
        let mut msg = full(PtpBody::PdelayRespFollowUp {
            response_origin_ns: 5_000_000_007,
            requesting: PortIdentity::from_mac([2, 0x52, 0x41, 0x44, 0xff, 1], 3),
        });
        msg.log_message_interval = 0x7f;
        let mut wire = Vec::new();
        build_message(&msg, &mut wire);
        let expected: [u8; 54] = [
            0x1A, 0x02, 0x00, 0x36, 0x00, 0x00, 0x00,
            0x00, // type, version, length, domain, flags
            0x00, 0x00, 0x00, 0x00, 0x00, 0x96, 0x00, 0x00, // correction 150 ns << 16
            0x00, 0x00, 0x00, 0x00, // reserved
            0x02, 0x52, 0x41, 0xFF, 0xFE, 0x44, 0x00, 0x03, 0x00, 0x01, // source port
            0x01, 0x02, 0x05, 0x7F, // sequence, control, log interval
            0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x07, // t3
            0x02, 0x52, 0x41, 0xFF, 0xFE, 0x44, 0xFF, 0x01, 0x00, 0x03, // requesting port
        ];
        assert_eq!(wire, expected);
    }

    #[test]
    fn sync_and_announce_flags_pt_006() {
        let mut wire = Vec::new();
        build_message(&full(PtpBody::Sync { origin_ns: 0 }), &mut wire);
        assert_eq!(&wire[6..8], &[0x02, 0x08]); // twoStep, ptpTimescale
        assert_eq!(wire[32], 0); // controlField Sync
        let mut wire = Vec::new();
        build_message(&full(PtpBody::PdelayReq), &mut wire);
        assert_eq!(&wire[6..8], &[0, 0]);
        assert_eq!(wire[32], 5);
        let mut signaling = [0u8; HEADER_LEN];
        signaling[0] = 0x1C;
        signaling[1] = 2;
        assert_eq!(
            parse_message(&signaling).unwrap_err(),
            ParseError::Malformed
        );
    }
}
