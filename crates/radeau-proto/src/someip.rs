//! SOME/IP header codec (SRS_protocols.md §3, SP-001..003).
//!
//! Message ID = Service ID + Method ID (high bit set for events); Length
//! covers Request ID through end of payload; Request ID = Client ID +
//! Session ID. All multi-byte fields big-endian. Bounded, panic-free.

use crate::ParseError;

/// Fixed SOME/IP header length on the wire.
pub const HEADER_LEN: usize = 16;
/// Bytes the Length field itself covers before the payload (Request ID
/// through Return Code).
pub const LENGTH_COVERED_HEADER: u32 = 8;

/// Message-type codes (SRS_protocols.md §3).
/// SP-019: preserve the standard SOME/IP message-type byte values.
pub const MSG_REQUEST: u8 = 0x00;
pub const MSG_REQUEST_NO_RETURN: u8 = 0x01;
pub const MSG_NOTIFICATION: u8 = 0x02;
pub const MSG_RESPONSE: u8 = 0x80;
pub const MSG_ERROR: u8 = 0x81;

/// SOME/IP-SD fixed identity (classified by service/method, SRS §2).
pub const SD_SERVICE_ID: u16 = 0xFFFF;
pub const SD_METHOD_ID: u16 = 0x8100;

/// Parsed SOME/IP header, fields in wire order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SomeIpHeader {
    pub service_id: u16,
    pub method_id: u16,
    /// Covers Request ID through end of payload (validated against input).
    pub length: u32,
    pub client_id: u16,
    pub session_id: u16,
    pub protocol_version: u8,
    pub interface_version: u8,
    pub message_type: u8,
    pub return_code: u8,
}

impl SomeIpHeader {
    /// Payload length implied by the Length field.
    pub fn payload_len(&self) -> u32 {
        self.length.saturating_sub(LENGTH_COVERED_HEADER)
    }
}

/// Parse a SOME/IP message from a UDP payload. Returns the header and the
/// message payload slice. `Truncated` if the input ends before the header or
/// the payload extent; `Malformed` if Length is shorter than the covered
/// header fields.
pub fn parse(bytes: &[u8]) -> Result<(SomeIpHeader, &[u8]), ParseError> {
    parse_with(bytes, false)
}
/// CP-027: parses a message whose frame the capture cut to its snap length.
/// The 16-byte header must be complete; the payload is the bytes that were
/// captured, possibly fewer than Length claims.
pub fn parse_cut(bytes: &[u8]) -> Result<(SomeIpHeader, &[u8]), ParseError> {
    parse_with(bytes, true)
}
fn parse_with(bytes: &[u8], cut: bool) -> Result<(SomeIpHeader, &[u8]), ParseError> {
    if bytes.len() < HEADER_LEN {
        return Err(ParseError::Truncated);
    }
    let h = SomeIpHeader {
        service_id: u16::from_be_bytes([bytes[0], bytes[1]]),
        method_id: u16::from_be_bytes([bytes[2], bytes[3]]),
        length: u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        client_id: u16::from_be_bytes([bytes[8], bytes[9]]),
        session_id: u16::from_be_bytes([bytes[10], bytes[11]]),
        protocol_version: bytes[12],
        interface_version: bytes[13],
        message_type: bytes[14],
        return_code: bytes[15],
    };
    if h.length < LENGTH_COVERED_HEADER {
        return Err(ParseError::Malformed);
    }
    let payload_len = (h.length - LENGTH_COVERED_HEADER) as usize;
    let end = HEADER_LEN
        .checked_add(payload_len)
        .ok_or(ParseError::Malformed)?;
    if bytes.len() < end && !cut {
        return Err(ParseError::Truncated);
    }
    Ok((h, &bytes[HEADER_LEN..end.min(bytes.len())]))
}

/// Serialize header + payload. The header's `length` field is ignored and
/// recomputed from the payload, so callers can't emit an inconsistent frame.
pub fn build(h: &SomeIpHeader, payload: &[u8], out: &mut Vec<u8>) {
    let length = LENGTH_COVERED_HEADER + payload.len() as u32;
    out.extend_from_slice(&h.service_id.to_be_bytes());
    out.extend_from_slice(&h.method_id.to_be_bytes());
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(&h.client_id.to_be_bytes());
    out.extend_from_slice(&h.session_id.to_be_bytes());
    out.push(h.protocol_version);
    out.push(h.interface_version);
    out.push(h.message_type);
    out.push(h.return_code);
    out.extend_from_slice(payload);
}

// ------------------------------------------------------------ SOME/IP-TP

/// SP-033: the TP flag in the message type (AUTOSAR SOME/IP-TP).
pub const TP_FLAG: u8 = 0x20;
/// The TP header after the 16-byte SOME/IP header: offset (upper 28 bits, in
/// 16-byte units), 3 reserved bits, More Segments flag (bit 0).
pub const TP_HEADER_LEN: usize = 4;
/// Largest reassembled message (SP-033).
pub const TP_MAX_MESSAGE: usize = 1 << 20;
/// Reassemblies held at once; the least recently used is dropped (SP-033).
pub const TP_MAX_OPEN: usize = 64;
/// A reassembly not complete this long after its first segment is dropped.
pub const TP_TIMEOUT_NS: u64 = 2_000_000_000;

/// SP-034: the magic cookie's identity (client → server uses method
/// 0x0000, server → client 0x8000); client 0xDEAD, session 0xBEEF.
pub const MAGIC_COOKIE_SERVICE: u16 = 0xFFFF;

/// True for a message type that carries the TP flag over a known base type.
pub fn is_tp(message_type: u8) -> bool {
    message_type & TP_FLAG != 0
        && matches!(
            message_type & !TP_FLAG,
            MSG_REQUEST | MSG_REQUEST_NO_RETURN | MSG_NOTIFICATION | MSG_RESPONSE | MSG_ERROR
        )
}

/// SP-034: a SOME/IP magic cookie (either direction).
pub fn is_magic_cookie(h: &SomeIpHeader) -> bool {
    h.service_id == MAGIC_COOKIE_SERVICE
        && matches!(h.method_id, 0x0000 | 0x8000)
        && h.length == LENGTH_COVERED_HEADER
        && h.client_id == 0xDEAD
        && h.session_id == 0xBEEF
}

/// Builds the magic cookie a client (`to_server`) or a server sends.
pub fn magic_cookie(to_server: bool, out: &mut Vec<u8>) {
    build(
        &SomeIpHeader {
            service_id: MAGIC_COOKIE_SERVICE,
            method_id: if to_server { 0x0000 } else { 0x8000 },
            length: 0,
            client_id: 0xDEAD,
            session_id: 0xBEEF,
            protocol_version: 1,
            interface_version: 1,
            message_type: if to_server {
                MSG_REQUEST_NO_RETURN
            } else {
                MSG_NOTIFICATION
            },
            return_code: 0,
        },
        &[],
        out,
    );
}

/// SP-020: the message type and the method id's high bit disagree: an event
/// (notification) whose method id lacks the high bit, or a request whose
/// method id has it. Such a message is flagged, never dropped.
pub fn type_mismatch(h: &SomeIpHeader) -> bool {
    let event_bit = h.method_id & 0x8000 != 0;
    match h.message_type & !TP_FLAG {
        MSG_NOTIFICATION => !event_bit,
        MSG_REQUEST | MSG_REQUEST_NO_RETURN => event_bit,
        _ => false,
    }
}

/// SP-033: the TP header of a segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TpHeader {
    /// Byte offset of this segment's data in the whole message (a multiple
    /// of 16).
    pub offset: u32,
    /// More Segments: another segment follows.
    pub more: bool,
}

/// Splits a TP segment's SOME/IP payload into its TP header and data.
pub fn parse_tp(payload: &[u8]) -> Result<(TpHeader, &[u8]), ParseError> {
    let Some(head) = payload.get(..TP_HEADER_LEN) else {
        return Err(ParseError::Truncated);
    };
    let word = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    Ok((
        TpHeader {
            offset: word & !0xF,
            more: word & 1 != 0,
        },
        &payload[TP_HEADER_LEN..],
    ))
}

/// Builds the segments of `payload` as whole SOME/IP-TP messages, each
/// carrying at most `max_data` bytes (rounded down to 16, at least 16). The
/// header's message type gets the TP flag; `length` is recomputed.
pub fn build_segments(h: &SomeIpHeader, payload: &[u8], max_data: usize) -> Vec<Vec<u8>> {
    let step = (max_data / 16).max(1) * 16;
    let tp = SomeIpHeader {
        message_type: h.message_type | TP_FLAG,
        ..*h
    };
    let mut out = Vec::new();
    let mut offset = 0usize;
    loop {
        let end = (offset + step).min(payload.len());
        let more = end < payload.len();
        let word = (offset as u32 & !0xF) | u32::from(more);
        let mut body = Vec::with_capacity(TP_HEADER_LEN + end - offset);
        body.extend_from_slice(&word.to_be_bytes());
        body.extend_from_slice(&payload[offset..end]);
        let mut wire = Vec::new();
        build(&tp, &body, &mut wire);
        out.push(wire);
        if !more {
            return out;
        }
        offset = end;
    }
}

/// Counted outcomes of TP reassembly (SP-033). Nothing counted here other
/// than `messages` is ever decoded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TpCounters {
    pub segments: u64,
    pub messages: u64,
    /// A segment seen twice with the same extent; the copy is ignored.
    pub duplicates: u64,
    /// A segment overlapping another of the message differently.
    pub overlaps: u64,
    /// A message left incomplete when the next one of the same flow began.
    pub gaps: u64,
    pub timeouts: u64,
    /// A message past the 1 MiB bound.
    pub oversize: u64,
    /// A segment that breaks the TP rules (a non-last length not a multiple
    /// of 16, an extent past the known end).
    pub malformed: u64,
    /// Reassemblies dropped to stay within the open bound.
    pub evicted: u64,
}

/// A reassembled message: the first segment's header with the TP flag
/// cleared and the Length of the whole payload; `tags` are the caller's
/// tags of the segments in offset order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TpMessage<T> {
    pub header: SomeIpHeader,
    pub payload: Vec<u8>,
    pub tags: Vec<T>,
}

/// What one segment did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TpOutcome<T> {
    /// Stored; the message is not whole yet.
    Pending,
    Complete(TpMessage<T>),
    Duplicate,
    /// The message was dropped: overlap, oversize or malformed.
    Dropped(&'static str),
}

struct TpEntry<T> {
    session: u16,
    header: SomeIpHeader,
    parts: std::collections::BTreeMap<u32, (Vec<u8>, T)>,
    bytes: usize,
    total: Option<usize>,
    first_ns: u64,
    last_used: u64,
}

/// SP-033: bounded SOME/IP-TP reassembly. `K` is the flow — addresses,
/// ports, service, method and client; the session is part of the entry, so
/// a flow has one message in flight and a new session ends the previous
/// one (counted as a gap when it was incomplete).
pub struct TpReassembler<K, T> {
    open: std::collections::HashMap<K, TpEntry<T>>,
    tick: u64,
    pub counters: TpCounters,
}

impl<K, T> Default for TpReassembler<K, T> {
    fn default() -> Self {
        Self {
            open: std::collections::HashMap::new(),
            tick: 0,
            counters: TpCounters::default(),
        }
    }
}

impl<K: std::hash::Hash + Eq + Clone, T: Clone> TpReassembler<K, T> {
    /// Reassemblies in progress.
    pub fn open(&self) -> usize {
        self.open.len()
    }

    /// Drops the reassemblies older than the timeout at capture time `now_ns`.
    pub fn expire(&mut self, now_ns: u64) {
        let before = self.open.len();
        self.open
            .retain(|_, e| now_ns.saturating_sub(e.first_ns) <= TP_TIMEOUT_NS);
        self.counters.timeouts += (before - self.open.len()) as u64;
    }

    /// One segment: `h` its SOME/IP header (TP flag set), `payload` its
    /// SOME/IP payload (TP header first), seen at capture time `t_ns`.
    pub fn push(
        &mut self,
        flow: &K,
        h: &SomeIpHeader,
        payload: &[u8],
        t_ns: u64,
        tag: T,
    ) -> TpOutcome<T> {
        self.expire(t_ns);
        self.counters.segments += 1;
        self.tick += 1;
        let Ok((tp, data)) = parse_tp(payload) else {
            self.counters.malformed += 1;
            return TpOutcome::Dropped("malformed");
        };
        let start = tp.offset as usize;
        let end = start + data.len();
        if end > TP_MAX_MESSAGE {
            self.counters.oversize += 1;
            self.drop_session(flow, h.session_id);
            return TpOutcome::Dropped("oversize");
        }
        if tp.more && data.len() % 16 != 0 {
            self.counters.malformed += 1;
            self.drop_session(flow, h.session_id);
            return TpOutcome::Dropped("malformed");
        }
        if self
            .open
            .get(flow)
            .is_some_and(|e| e.session != h.session_id)
        {
            self.open.remove(flow);
            self.counters.gaps += 1;
        }
        if !self.open.contains_key(flow) && self.open.len() >= TP_MAX_OPEN {
            if let Some(old) = self
                .open
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone())
            {
                self.open.remove(&old);
                self.counters.evicted += 1;
            }
        }
        let tick = self.tick;
        let entry = self.open.entry(flow.clone()).or_insert_with(|| TpEntry {
            session: h.session_id,
            header: *h,
            parts: std::collections::BTreeMap::new(),
            bytes: 0,
            total: None,
            first_ns: t_ns,
            last_used: tick,
        });
        entry.last_used = tick;
        if let Some((old, _)) = entry.parts.get(&tp.offset) {
            if old.len() == data.len() {
                self.counters.duplicates += 1;
                return TpOutcome::Duplicate;
            }
        }
        let overlaps = entry
            .parts
            .range(..end as u32)
            .next_back()
            .is_some_and(|(&s, (d, _))| s as usize + d.len() > start);
        let past_end = entry.total.is_some_and(|t| end > t)
            || (!tp.more && entry.parts.range(end as u32..).next().is_some());
        if overlaps || past_end {
            if overlaps {
                self.counters.overlaps += 1;
            } else {
                self.counters.malformed += 1;
            }
            self.open.remove(flow);
            return TpOutcome::Dropped(if overlaps { "overlap" } else { "malformed" });
        }
        if !tp.more {
            entry.total = Some(end);
        }
        if start == 0 {
            entry.header = *h;
        }
        entry.bytes += data.len();
        entry.parts.insert(tp.offset, (data.to_vec(), tag));
        if entry.total != Some(entry.bytes) {
            return TpOutcome::Pending;
        }
        let entry = self.open.remove(flow).expect("present");
        let mut payload = Vec::with_capacity(entry.bytes);
        let mut tags = Vec::with_capacity(entry.parts.len());
        for (data, tag) in entry.parts.into_values() {
            payload.extend_from_slice(&data);
            tags.push(tag);
        }
        self.counters.messages += 1;
        TpOutcome::Complete(TpMessage {
            header: SomeIpHeader {
                message_type: entry.header.message_type & !TP_FLAG,
                length: LENGTH_COVERED_HEADER + payload.len() as u32,
                ..entry.header
            },
            payload,
            tags,
        })
    }

    fn drop_session(&mut self, flow: &K, session: u16) {
        if self.open.get(flow).is_some_and(|e| e.session == session) {
            self.open.remove(flow);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> SomeIpHeader {
        SomeIpHeader {
            service_id: 0x1101,
            method_id: 0x8001,
            length: 0, // recomputed by build
            client_id: 0x0001,
            session_id: 0x002A,
            protocol_version: 0x01,
            interface_version: 0x01,
            message_type: MSG_NOTIFICATION,
            return_code: 0x00,
        }
    }

    #[test]
    fn round_trip_sp_001() {
        // SP-001
        let payload = [0xDE, 0xAD, 0xBE, 0xEF, 0x42];
        let mut wire = Vec::new();
        build(&header(), &payload, &mut wire);
        assert_eq!(wire.len(), HEADER_LEN + payload.len());
        let (h, p) = parse(&wire).unwrap();
        assert_eq!(h.service_id, 0x1101);
        assert_eq!(h.method_id, 0x8001);
        assert_eq!(h.length, LENGTH_COVERED_HEADER + 5);
        assert_eq!(h.session_id, 0x002A);
        assert_eq!(h.message_type, MSG_NOTIFICATION);
        assert_eq!(p, payload);
    }

    #[test]
    fn known_vector_byte_exact_sp_001() {
        // SP-001
        // 0x1101:0x8001, len 8+2, client 1, session 2, ver 1/1, notif, E_OK
        let mut wire = Vec::new();
        build(
            &SomeIpHeader {
                session_id: 2,
                ..header()
            },
            &[0xAA, 0xBB],
            &mut wire,
        );
        assert_eq!(
            wire,
            [
                0x11, 0x01, 0x80, 0x01, 0x00, 0x00, 0x00, 0x0A, 0x00, 0x01, 0x00, 0x02, 0x01, 0x01,
                0x02, 0x00, 0xAA, 0xBB
            ]
        );
    }

    #[test]
    fn truncated_never_partial() {
        let mut wire = Vec::new();
        build(&header(), &[1, 2, 3, 4], &mut wire);
        for cut in 0..wire.len() {
            assert_eq!(parse(&wire[..cut]).unwrap_err(), ParseError::Truncated);
        }
    }

    #[test]
    fn cut_message_keeps_header_and_captured_payload_cp_027() {
        let mut wire = Vec::new();
        build(&header(), &[1, 2, 3, 4], &mut wire);
        for cut in HEADER_LEN..wire.len() {
            let (h, p) = parse_cut(&wire[..cut]).unwrap();
            assert_eq!((h.length, p), (12, &wire[HEADER_LEN..cut]));
        }
        assert_eq!(parse_cut(&wire[..15]).unwrap_err(), ParseError::Truncated);
    }

    #[test]
    fn malformed_length_rejected_sp_001() {
        // SP-001
        let mut wire = Vec::new();
        build(&header(), &[], &mut wire);
        wire[4..8].copy_from_slice(&3u32.to_be_bytes()); // < covered header
        assert_eq!(parse(&wire).unwrap_err(), ParseError::Malformed);
    }

    #[test]
    fn message_type_codes_sp_002() {
        // SP-019
        assert_eq!(MSG_REQUEST, 0x00);
        assert_eq!(MSG_REQUEST_NO_RETURN, 0x01);
        assert_eq!(MSG_NOTIFICATION, 0x02);
        assert_eq!(MSG_RESPONSE, 0x80);
        assert_eq!(MSG_ERROR, 0x81);
    }

    fn tp_event(session: u16, len: usize) -> (Vec<u8>, Vec<Vec<u8>>) {
        let payload: Vec<u8> = (0..len).map(|i| (i * 7 % 251) as u8).collect();
        let h = SomeIpHeader {
            session_id: session,
            ..header()
        };
        let segments = build_segments(&h, &payload, 1392);
        (payload, segments)
    }

    type Tp = TpReassembler<u8, usize>;

    fn feed(r: &mut Tp, wire: &[u8], t_ns: u64, tag: usize) -> TpOutcome<usize> {
        let (h, p) = parse(wire).unwrap();
        r.push(&0, &h, p, t_ns, tag)
    }

    #[test]
    fn tp_in_order_reassembles_sp_033() {
        // SP-033
        let (payload, segments) = tp_event(9, 5600);
        assert_eq!(segments.len(), 5);
        let mut r = Tp::default();
        let mut done = None;
        for (i, s) in segments.iter().enumerate() {
            let (h, p) = parse(s).unwrap();
            assert!(is_tp(h.message_type));
            let (tp, _) = parse_tp(p).unwrap();
            assert_eq!((tp.offset as usize, tp.more), (i * 1392, i < 4));
            match feed(&mut r, s, i as u64, i) {
                TpOutcome::Pending => assert!(i < 4),
                TpOutcome::Complete(m) => done = Some(m),
                other => panic!("{other:?}"),
            }
        }
        let m = done.unwrap();
        assert_eq!(m.payload, payload);
        assert_eq!(m.tags, vec![0, 1, 2, 3, 4]);
        assert_eq!(m.header.message_type, MSG_NOTIFICATION);
        assert_eq!(m.header.length as usize, 8 + 5600);
        assert_eq!(r.open(), 0);
        assert_eq!((r.counters.segments, r.counters.messages), (5, 1));
    }

    #[test]
    fn tp_out_of_order_and_duplicate_sp_033() {
        // SP-033
        let (payload, segments) = tp_event(3, 5600);
        let mut r = Tp::default();
        for (n, i) in [4usize, 0, 2, 2, 1].into_iter().enumerate() {
            let out = feed(&mut r, &segments[i], n as u64, i);
            if n == 3 {
                assert_eq!(out, TpOutcome::Duplicate);
            } else {
                assert_eq!(out, TpOutcome::Pending);
            }
        }
        let TpOutcome::Complete(m) = feed(&mut r, &segments[3], 9, 3) else {
            panic!("whole after the last hole fills");
        };
        assert_eq!(m.payload, payload);
        assert_eq!(m.tags, vec![0, 1, 2, 3, 4]);
        assert_eq!(r.counters.duplicates, 1);
    }

    #[test]
    fn tp_gap_is_counted_and_never_decoded_sp_033() {
        // SP-033
        let (_, first) = tp_event(1, 5600);
        let (next_payload, next) = tp_event(2, 3000);
        let mut r = Tp::default();
        for i in [0usize, 1, 3, 4] {
            assert_eq!(feed(&mut r, &first[i], 0, i), TpOutcome::Pending);
        }
        // The next message of the flow starts: the first one had a hole.
        let mut out = TpOutcome::Pending;
        for (i, s) in next.iter().enumerate() {
            out = feed(&mut r, s, 1, 10 + i);
        }
        let TpOutcome::Complete(m) = out else {
            panic!("the following message still reassembles")
        };
        assert_eq!(m.payload, next_payload);
        assert_eq!((r.counters.gaps, r.counters.messages), (1, 1));
    }

    #[test]
    fn tp_timeout_drops_after_two_seconds_sp_033() {
        // SP-033
        let (_, segments) = tp_event(5, 5600);
        let mut r = Tp::default();
        assert_eq!(feed(&mut r, &segments[0], 0, 0), TpOutcome::Pending);
        r.expire(TP_TIMEOUT_NS);
        assert_eq!(r.open(), 1, "exactly 2 s is still in time");
        r.expire(TP_TIMEOUT_NS + 1);
        assert_eq!((r.open(), r.counters.timeouts), (0, 1));
        // The late rest is a fresh, incomplete reassembly: nothing decodes.
        for (i, s) in segments.iter().enumerate().skip(1) {
            assert_eq!(feed(&mut r, s, TP_TIMEOUT_NS + 2, i), TpOutcome::Pending);
        }
        assert_eq!(r.counters.messages, 0);
    }

    #[test]
    fn tp_overlap_oversize_and_bounds_sp_033() {
        // SP-033
        let (_, segments) = tp_event(6, 5600);
        let mut r = Tp::default();
        assert_eq!(feed(&mut r, &segments[0], 0, 0), TpOutcome::Pending);
        // Same offset, different length: an overlap; the message is dropped.
        let (h, p) = parse(&segments[0]).unwrap();
        let shorter = &p[..p.len() - 16];
        assert_eq!(r.push(&0, &h, shorter, 0, 9), TpOutcome::Dropped("overlap"));
        assert_eq!((r.open(), r.counters.overlaps), (0, 1));
        // Past 1 MiB.
        let mut big = Vec::new();
        let word = (TP_MAX_MESSAGE as u32) | 1;
        big.extend_from_slice(&word.to_be_bytes());
        big.extend_from_slice(&[0; 16]);
        assert_eq!(r.push(&0, &h, &big, 0, 0), TpOutcome::Dropped("oversize"));
        // 64 open at most: the least recently used goes.
        let mut many = TpReassembler::<u16, ()>::default();
        for flow in 0..=TP_MAX_OPEN as u16 {
            many.push(&flow, &h, p, 0, ());
        }
        assert_eq!(many.open(), TP_MAX_OPEN);
        assert_eq!(many.counters.evicted, 1);
    }

    #[test]
    fn type_mismatch_and_magic_cookie_sp_020_sp_034() {
        // SP-020
        let notif = |method_id| SomeIpHeader {
            method_id,
            ..header()
        };
        assert!(!type_mismatch(&notif(0x8001)));
        assert!(type_mismatch(&notif(0x0001)));
        let req = |method_id| SomeIpHeader {
            method_id,
            message_type: MSG_REQUEST,
            ..header()
        };
        assert!(!type_mismatch(&req(0x0001)));
        assert!(type_mismatch(&req(0x8001)));
        assert!(!type_mismatch(&SomeIpHeader {
            message_type: MSG_RESPONSE,
            ..req(0x8001)
        }));
        // SP-034
        for to_server in [true, false] {
            let mut wire = Vec::new();
            magic_cookie(to_server, &mut wire);
            assert_eq!(wire.len(), HEADER_LEN);
            assert!(is_magic_cookie(&parse(&wire).unwrap().0));
        }
        assert!(!is_magic_cookie(&header()));
    }
}
