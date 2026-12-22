//! SP-033, SP-034: SOME/IP messages that span frames. Frames go in, in
//! capture order; whole messages come out at the frame that completed them:
//! - SOME/IP-TP segments (UDP, TP flag) through the bounded reassembler of
//!   `radeau_proto::someip` (1 MiB per message, 64 open, 2 s timeout);
//! - SOME/IP over TCP from each connection direction's reassembled byte
//!   stream (the DG-049 stream of [`crate::tcp_stream`]), several messages
//!   per segment or one over several, magic cookies skipped.
//!
//! Pure and bounded, no locks or clock: the Signals scan, the analysis, and
//! the Trace detail (which replays the frames of the 2 s before the one
//! shown) all get the same messages from the same frames.

use std::collections::HashMap;

use radeau_proto::someip::{self, SomeIpHeader, TpOutcome, TpReassembler};

use crate::dissect::{FrameDetail, FrameField, FrameLayer};
use crate::tcp_stream::{Direction, Endpoint, Framing, StreamCounters};

/// SOME/IP connections (directions) followed at once; the least recently
/// used is dropped.
pub const MAX_TCP_STREAMS: usize = 64;
/// How far back the Trace detail and an incremental Signals scan replay
/// frames to rebuild the state a frame continues: the TP timeout.
pub const LOOKBACK_S: f64 = 2.0;
/// Frames replayed at most for that.
pub const LOOKBACK_FRAMES: usize = 20_000;

/// SP-034: the whole length of a SOME/IP message at the start of `buf`, if
/// its header is believable: protocol version 1, a known (non-TP) message
/// type, a return code in range, a Length of at least the covered header
/// and at most 1 MiB of payload.
pub fn someip_message_len(buf: &[u8]) -> Option<usize> {
    if buf.len() < someip::HEADER_LEN {
        return None;
    }
    let length = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
    (buf[12] == 1
        && matches!(buf[14], 0x00 | 0x01 | 0x02 | 0x80 | 0x81)
        && buf[15] < 0x60
        && length >= someip::LENGTH_COVERED_HEADER as usize
        && length <= someip::TP_MAX_MESSAGE + someip::LENGTH_COVERED_HEADER as usize)
        .then_some(length + 8)
}

fn find_someip_header(buf: &[u8]) -> Option<usize> {
    (0..=buf.len().saturating_sub(someip::HEADER_LEN))
        .find(|&i| someip_message_len(&buf[i..]).is_some())
}

static SOMEIP_FRAMING: Framing = Framing {
    header_len: someip::HEADER_LEN,
    window: someip::TP_MAX_MESSAGE + someip::HEADER_LEN,
    message_len: someip_message_len,
    find_header: find_someip_header,
};

/// SP-034: where the first real message of a TCP segment starts, when the
/// segment starts on a message boundary: 0, or 16 after a leading magic
/// cookie. A segment that is only a cookie starts at 0 (the cookie).
pub fn tcp_first_message(payload: &[u8]) -> Option<usize> {
    someip_message_len(payload)?;
    let (h, _) = someip::parse_cut(payload).ok()?;
    if someip::is_magic_cookie(&h) && someip_message_len(&payload[someip::HEADER_LEN..]).is_some() {
        return Some(someip::HEADER_LEN);
    }
    Some(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct TpFlow {
    src: Endpoint,
    dst: Endpoint,
    service: u16,
    method: u16,
    client: u16,
}

/// How a message reached us.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Via {
    /// SOME/IP-TP: the frames of its segments, in offset order.
    Tp(Vec<u64>),
    /// TCP: the frame that carried its first byte.
    Tcp(u64),
}

/// A whole message: header (TP flag cleared, Length of the whole payload)
/// and payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub header: SomeIpHeader,
    pub payload: Vec<u8>,
    pub via: Via,
}

/// What a TP segment did in the reassembler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TpNote {
    /// Held; `first` is the frame of the message's earliest segment seen.
    Held {
        header: SomeIpHeader,
        first: Option<u64>,
    },
    Complete,
    Duplicate,
    Dropped(&'static str),
}

/// Everything one frame did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FrameEvents {
    /// Messages made whole by this frame.
    pub messages: Vec<Message>,
    pub tp: Vec<TpNote>,
    /// TCP: this segment carried bytes of a message begun in frame
    /// `.1` (header `.0`).
    pub continues: Option<(SomeIpHeader, u64)>,
    pub cookies: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    pub tp: someip::TpCounters,
    pub tcp: StreamCounters,
    pub cookies: u64,
    pub evicted_streams: u64,
}

struct TcpDir {
    dir: Direction,
    last_used: u64,
}

#[derive(Default)]
pub struct SomeIpStreams {
    tp: TpReassembler<TpFlow, u64>,
    /// First frame of each open reassembly (for the detail's "continues").
    tp_first: HashMap<(TpFlow, u16), u64>,
    tcp: HashMap<(Endpoint, Endpoint), TcpDir>,
    tick: u64,
    counters: Counters,
}

impl SomeIpStreams {
    pub fn counters(&self) -> Counters {
        Counters {
            tp: self.tp.counters,
            ..self.counters
        }
    }

    /// Cheap pre-filter on a classified frame: could it matter here?
    pub fn wants(frame: &crate::frame::GenFrame) -> bool {
        use crate::codes::{PROTO_SOMEIP, PROTO_TCP, SOMEIP_TY_FLAG_TCP, SOMEIP_TY_FLAG_TP};
        // CN-001: only Ethernet frames carry SOME/IP.
        frame.bus.is_ethernet()
            && ((frame.proto == PROTO_SOMEIP
                && frame.msg_type != crate::codes::SOMEIP_TY_OTHER
                && frame.msg_type & (SOMEIP_TY_FLAG_TP | SOMEIP_TY_FLAG_TCP) != 0)
                || frame.proto == PROTO_TCP)
    }

    /// One frame, `t_ns` its capture time.
    pub fn feed(&mut self, idx: u64, t_ns: u64, wire: &[u8]) -> FrameEvents {
        let mut ev = FrameEvents::default();
        self.tp.expire(t_ns);
        if self.tp_first.len() > self.tp.open() * 2 + someip::TP_MAX_OPEN {
            self.tp_first.clear();
        }
        let Some(l4) = crate::tcp_stream::l4(wire) else {
            return ev;
        };
        match l4.tcp {
            Some(seg) => self.feed_tcp(idx, t_ns, &l4, seg, &mut ev),
            None => self.feed_udp(idx, t_ns, &l4, &mut ev),
        }
        ev
    }

    fn feed_udp(
        &mut self,
        idx: u64,
        t_ns: u64,
        l4: &crate::tcp_stream::L4<'_>,
        ev: &mut FrameEvents,
    ) {
        let mut rest = l4.payload;
        while let Ok((h, payload)) = someip::parse(rest) {
            if h.protocol_version == 1 && someip::is_tp(h.message_type) {
                let flow = TpFlow {
                    src: l4.src,
                    dst: l4.dst,
                    service: h.service_id,
                    method: h.method_id,
                    client: h.client_id,
                };
                let key = (flow, h.session_id);
                match self.tp.push(&flow, &h, payload, t_ns, idx) {
                    TpOutcome::Pending => {
                        let first = *self.tp_first.entry(key).or_insert(idx);
                        ev.tp.push(TpNote::Held {
                            header: h,
                            first: (first != idx).then_some(first),
                        });
                    }
                    TpOutcome::Complete(m) => {
                        self.tp_first.remove(&key);
                        ev.tp.push(TpNote::Complete);
                        ev.messages.push(Message {
                            header: m.header,
                            payload: m.payload,
                            via: Via::Tp(m.tags),
                        });
                    }
                    TpOutcome::Duplicate => ev.tp.push(TpNote::Duplicate),
                    TpOutcome::Dropped(why) => {
                        self.tp_first.remove(&key);
                        ev.tp.push(TpNote::Dropped(why));
                    }
                }
            }
            let size = 8usize.saturating_add(h.length as usize);
            match rest.get(size..) {
                Some(next) if !next.is_empty() => rest = next,
                _ => break,
            }
        }
    }

    fn feed_tcp(
        &mut self,
        idx: u64,
        t_ns: u64,
        l4: &crate::tcp_stream::L4<'_>,
        seg: radeau_proto::tcp::TcpSegment<'_>,
        ev: &mut FrameEvents,
    ) {
        self.tick += 1;
        let key = (l4.src, l4.dst);
        let mut out = Vec::new();
        // The peer's data waiting behind a hole this segment acknowledges past.
        if seg.ack_flag() {
            if let Some(peer) = self.tcp.get_mut(&(l4.dst, l4.src)) {
                if peer.dir.acked_past_hole(seg.ack, &mut self.counters.tcp) {
                    peer.dir.take_messages(&mut self.counters.tcp, &mut out);
                }
            }
        }
        if seg.syn() {
            if let Some(d) = self.tcp.get_mut(&key) {
                d.dir.reset_at(seg.seq.wrapping_add(1));
            }
        } else if !self.tcp.contains_key(&key)
            && !l4.payload.is_empty()
            && tcp_first_message(l4.payload).is_some()
        {
            // Adopt the stream at a segment that starts on a message.
            if self.tcp.len() >= MAX_TCP_STREAMS {
                if let Some(old) = self
                    .tcp
                    .iter()
                    .min_by_key(|(_, d)| d.last_used)
                    .map(|(k, _)| *k)
                {
                    self.tcp.remove(&old);
                    self.counters.evicted_streams += 1;
                }
            }
            let mut dir = Direction::new(&SOMEIP_FRAMING);
            dir.reset_at(seg.seq);
            self.tcp.insert(
                key,
                TcpDir {
                    dir,
                    last_used: self.tick,
                },
            );
        }
        let closing = seg.fin() || seg.rst();
        if let Some(d) = self.tcp.get_mut(&key) {
            d.last_used = self.tick;
            if !seg.syn() && (!l4.payload.is_empty() || l4.cut > 0) {
                let pending = d.dir.pending();
                if pending.len() >= someip::HEADER_LEN {
                    if let (Ok((h, _)), Some((first, _))) =
                        (someip::parse_cut(pending), d.dir.pending_since())
                    {
                        ev.continues = Some((h, first));
                    }
                }
                d.dir.accept(
                    seg.seq,
                    l4.payload,
                    l4.cut,
                    (idx, t_ns),
                    &mut self.counters.tcp,
                );
                d.dir.take_messages(&mut self.counters.tcp, &mut out);
            }
            if closing {
                // Nothing will fill a hole after the connection ends.
                d.dir.skip_hole(&mut self.counters.tcp);
                d.dir.take_messages(&mut self.counters.tcp, &mut out);
                self.tcp.remove(&key);
            }
        }
        for m in out {
            let Ok((h, payload)) = someip::parse(&m.bytes) else {
                continue;
            };
            if someip::is_magic_cookie(&h) {
                self.counters.cookies += 1;
                ev.cookies += 1;
                continue;
            }
            ev.messages.push(Message {
                header: h,
                payload: payload.to_vec(),
                via: Via::Tcp(m.started.map_or(idx, |s| s.0)),
            });
        }
    }
}

/// Capture time in ns from a frame's session time.
pub fn t_ns(t_s: f64) -> u64 {
    (t_s.max(0.0) * 1e9).round() as u64
}

fn field(name: &str, value: String) -> FrameField {
    FrameField {
        name: name.into(),
        value,
        offset: 0,
        len: 0,
    }
}

fn message_name(h: &SomeIpHeader) -> String {
    format!(
        "0x{:04X}:0x{:04X} session 0x{:04X}",
        h.service_id, h.method_id, h.session_id
    )
}

fn frames_label(frames: &[u64]) -> String {
    match (frames.first(), frames.last()) {
        (Some(a), Some(b)) if a != b => format!("#{a}–#{b}"),
        (Some(a), _) => format!("#{a}"),
        _ => String::new(),
    }
}

/// SP-033, SP-034: adds to a frame's detail what it did to the messages in
/// flight: the reassembled message it completed (with its decoded signals),
/// or the message it continues. `prior` are the frames before it (the last
/// [`LOOKBACK_S`] is enough), oldest first, as (index, session time, bytes).
pub fn annotate<'a>(
    detail: &mut FrameDetail,
    prior: impl IntoIterator<Item = (u64, f64, &'a [u8])>,
    wire: &[u8],
    catalog: Option<&radeau_catalog::Catalog>,
) {
    let mut streams = SomeIpStreams::default();
    for (idx, t_s, bytes) in prior {
        streams.feed(idx, t_ns(t_s), bytes);
    }
    let ev = streams.feed(detail.idx, t_ns(detail.t_s), wire);
    for note in &ev.tp {
        let summary = match note {
            TpNote::Held {
                header,
                first: Some(first),
            } => format!(
                "continues message {} (from frame #{first})",
                message_name(header)
            ),
            TpNote::Held {
                header,
                first: None,
            } => format!("first segment of message {}", message_name(header)),
            TpNote::Complete => continue,
            TpNote::Duplicate => "duplicate segment · ignored".into(),
            TpNote::Dropped(why) => format!("message dropped ({why}) · not decoded"),
        };
        detail.layers.push(FrameLayer {
            protocol: "SOME/IP-TP reassembly".into(),
            summary,
            fields: Vec::new(),
        });
    }
    if let Some((h, first)) = ev.continues {
        let completes = ev
            .messages
            .iter()
            .any(|m| matches!(m.via, Via::Tcp(f) if f == first));
        detail.layers.push(FrameLayer {
            protocol: "SOME/IP over TCP".into(),
            summary: if completes {
                format!(
                    "completes message {} (from frame #{first})",
                    message_name(&h)
                )
            } else {
                format!(
                    "continues message {} (from frame #{first})",
                    message_name(&h)
                )
            },
            fields: Vec::new(),
        });
    }
    // A message is shown here when this frame completed it and it did not
    // lie whole inside this frame (that one the dissection already shows).
    let mut decoded_set = false;
    for m in &ev.messages {
        let (protocol, summary, mut fields) = match &m.via {
            Via::Tp(frames) => (
                "SOME/IP (reassembled from TP)",
                format!(
                    "{} · {} segments · {} bytes (frames {})",
                    message_name(&m.header),
                    frames.len(),
                    m.payload.len(),
                    frames_label(frames)
                ),
                vec![
                    field("Segments", frames.len().to_string()),
                    field(
                        "Frames",
                        frames
                            .iter()
                            .map(|f| format!("#{f}"))
                            .collect::<Vec<_>>()
                            .join(" "),
                    ),
                    field("Payload length", m.payload.len().to_string()),
                ],
            ),
            Via::Tcp(first) if *first != detail.idx => (
                "SOME/IP (reassembled over TCP)",
                format!(
                    "{} · {} bytes (frames #{first}–#{})",
                    message_name(&m.header),
                    m.payload.len(),
                    detail.idx
                ),
                vec![
                    field("First frame", format!("#{first}")),
                    field("Payload length", m.payload.len().to_string()),
                ],
            ),
            Via::Tcp(_) => continue,
        };
        let mut header = crate::dissect_auto::someip_fields(&m.header, 0);
        for f in &mut header {
            f.offset = 0;
            f.len = 0;
        }
        fields.extend(header);
        detail.layers.push(FrameLayer {
            protocol: protocol.into(),
            summary,
            fields,
        });
        if !decoded_set {
            if let Some(event) =
                catalog.and_then(|c| c.event(m.header.service_id, m.header.method_id))
            {
                detail.decoded = Some(radeau_catalog::decode(&event.signals, &m.payload));
                decoded_set = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codes::*;
    use crate::dissect::FrameRing;
    use crate::endpoints::EndpointTable;
    use radeau_proto::{
        ethernet::EthernetFrame, ipv4::Ipv4Packet, tcp::TcpSegment, udp::UdpDatagram,
    };

    const A: [u8; 4] = [10, 42, 0, 20];
    const B: [u8; 4] = [10, 42, 0, 14];

    fn eth(ip: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        EthernetFrame::build([2, 0, 0, 0, 0, 2], [2, 0, 0, 0, 0, 1], 0x0800, ip, &mut out);
        out
    }
    fn udp(payload: &[u8]) -> Vec<u8> {
        let mut u = Vec::new();
        UdpDatagram::build(A, B, 30501, 30501, payload, &mut u);
        let mut ip = Vec::new();
        Ipv4Packet::build(A, B, 17, 1, 64, 0, &u, &mut ip);
        eth(&ip)
    }
    fn tcp(seq: u32, flags: u16, payload: &[u8]) -> Vec<u8> {
        let mut t = Vec::new();
        TcpSegment::build(30510, 40510, seq, 1, flags, 4096, payload, &mut t);
        let mut ip = Vec::new();
        Ipv4Packet::build(A, B, 6, 1, 64, 0, &t, &mut ip);
        eth(&ip)
    }
    fn message(service: u16, method: u16, session: u16, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        someip::build(
            &SomeIpHeader {
                service_id: service,
                method_id: method,
                length: 0,
                client_id: 1,
                session_id: session,
                protocol_version: 1,
                interface_version: 1,
                message_type: someip::MSG_NOTIFICATION,
                return_code: 0,
            },
            payload,
            &mut out,
        );
        out
    }
    fn classify(wire: &[u8], idx: u64) -> crate::frame::GenFrame {
        crate::classify::classify_captured(
            wire,
            wire.len() as u32,
            idx,
            idx as f64 * 0.01,
            DIR_RX,
            &mut EndpointTable::default(),
        )
    }
    fn catalog() -> radeau_catalog::Catalog {
        radeau_catalog::from_arxml(include_str!("../../../catalog/sensor-fusion.arxml"))
            .unwrap()
            .0
    }
    /// A PointCloud payload with known signal values.
    fn cloud_payload() -> Vec<u8> {
        let mut p: Vec<u8> = (0..5600).map(|i| (i % 251) as u8).collect();
        p[0..2].copy_from_slice(&321u16.to_be_bytes());
        p[2..6].copy_from_slice(&12_345u32.to_be_bytes());
        p[6..8].copy_from_slice(&4_200u16.to_be_bytes());
        p
    }
    fn cloud_segments(session: u16) -> Vec<Vec<u8>> {
        let h = someip::parse(&message(0x1103, 0x8002, session, &[]))
            .unwrap()
            .0;
        someip::build_segments(&h, &cloud_payload(), 1392)
            .iter()
            .map(|s| udp(s))
            .collect()
    }

    #[test]
    fn tp_segments_classify_with_offset_and_more_sp_033() {
        // SP-033
        let frames = cloud_segments(7);
        assert_eq!(frames.len(), 5);
        for (i, wire) in frames.iter().enumerate() {
            let f = classify(wire, i as u64);
            assert_eq!(f.proto, PROTO_SOMEIP);
            assert_eq!((f.svc, f.method, f.session), (0x1103, 0x8002, 7));
            assert_eq!(someip_base_ty(f.msg_type), SOMEIP_TY_NOTIFICATION);
            assert_ne!(f.msg_type & SOMEIP_TY_FLAG_TP, 0);
            assert_eq!(f.msg_type & SOMEIP_TY_FLAG_MORE != 0, i < 4);
            let row = crate::rows::frame_row(&f, None);
            let more = if i < 4 { "more" } else { "last" };
            assert_eq!(
                row.r#type,
                format!("Notification · TP @{} {more}", i * 1392)
            );
        }
    }

    #[test]
    fn five_segment_event_decodes_like_the_unsegmented_one_sp_033() {
        // SP-033
        let catalog = catalog();
        let event = catalog.event(0x1103, 0x8002).unwrap();
        let whole = radeau_catalog::decode(&event.signals, &cloud_payload());
        let mut ring = FrameRing::default();
        // Out of order on the wire: 0 2 1 4 3.
        let frames = cloud_segments(9);
        for (n, i) in [0usize, 2, 1, 4, 3].into_iter().enumerate() {
            let wire = frames[i].clone();
            ring.push(classify(&wire, n as u64), wire);
        }
        let last = ring.detail(4, Some(&catalog)).unwrap();
        let layer = last
            .layers
            .iter()
            .find(|l| l.protocol == "SOME/IP (reassembled from TP)")
            .expect("the completing segment carries the message");
        assert!(
            layer
                .summary
                .contains("5 segments · 5600 bytes (frames #0–#3)"),
            "{}",
            layer.summary
        );
        let decoded = last.decoded.unwrap();
        assert_eq!(
            decoded.iter().map(|d| d.scaled).collect::<Vec<_>>(),
            whole.iter().map(|d| d.scaled).collect::<Vec<_>>()
        );
        assert_eq!(decoded[1].scaled, 12_345.0);
        let middle = ring.detail(2, Some(&catalog)).unwrap();
        let tp = middle
            .layers
            .iter()
            .find(|l| l.protocol == "SOME/IP-TP")
            .unwrap();
        assert_eq!(
            tp.summary,
            "offset 1392 · more segments follow · 1392 bytes"
        );
        let note = middle
            .layers
            .iter()
            .find(|l| l.protocol == "SOME/IP-TP reassembly")
            .unwrap();
        assert_eq!(
            note.summary,
            "continues message 0x1103:0x8002 session 0x0009 (from frame #0)"
        );
        assert!(
            middle.decoded.is_none(),
            "a segment never decodes on its own"
        );

        // Signals: one row, at the completing frame, with the same values.
        let query = crate::signals::SignalQuery {
            keys: vec![crate::signals::SignalKey {
                service: 0x1103,
                event: 0x8002,
                signal: "PointCount".into(),
            }],
            after: None,
            generation: None,
        };
        let batch = crate::signals::scan(&ring, &query, Some(&catalog));
        assert_eq!(batch.values[0], vec![Some(12_345.0)]);
        assert_eq!(batch.t, vec![0.04]);
        // An incremental call whose cursor sits mid-message rebuilds it.
        let batch = crate::signals::scan(
            &ring,
            &crate::signals::SignalQuery {
                after: Some(2),
                generation: Some(ring.generation()),
                ..query
            },
            Some(&catalog),
        );
        assert_eq!(batch.values[0], vec![Some(12_345.0)]);
    }

    #[test]
    fn tp_gap_and_timeout_never_decode_sp_033() {
        // SP-033
        let mut s = SomeIpStreams::default();
        let first = cloud_segments(1);
        for (i, wire) in first.iter().enumerate().filter(|(i, _)| *i != 2) {
            assert!(s.feed(i as u64, 0, wire).messages.is_empty());
        }
        // Timeout: the rest of a message 2 s after its first segment.
        let late = cloud_segments(2);
        s.feed(10, 1_000_000_000, &late[0]);
        assert_eq!(s.counters().tp.gaps, 1);
        for (i, wire) in late.iter().enumerate().skip(1) {
            assert!(s
                .feed(11 + i as u64, 3_100_000_000, wire)
                .messages
                .is_empty());
        }
        assert_eq!(s.counters().tp.timeouts, 1);
        assert_eq!(s.counters().tp.messages, 0);
    }

    #[test]
    fn two_messages_in_one_tcp_segment_sp_034() {
        // SP-034
        let catalog = catalog();
        let mut seg = Vec::new();
        let mut p1 = vec![0u8; 600];
        p1[0..2].copy_from_slice(&11u16.to_be_bytes());
        let mut p2 = vec![0u8; 600];
        p2[0..2].copy_from_slice(&12u16.to_be_bytes());
        seg.extend(message(0x1202, 0x8001, 1, &p1));
        seg.extend(message(0x1202, 0x8001, 2, &p2));
        let wire = tcp(1000, 0x18, &seg);
        let f = classify(&wire, 0);
        assert_eq!(f.proto, PROTO_SOMEIP);
        assert_eq!((f.svc, f.method, f.session), (0x1202, 0x8001, 1));
        assert_eq!(f.msg_type, SOMEIP_TY_NOTIFICATION | SOMEIP_TY_FLAG_TCP);
        let ev = SomeIpStreams::default().feed(0, 0, &wire);
        assert_eq!(ev.messages.len(), 2);
        assert_eq!(ev.messages[1].header.session_id, 2);
        let d = crate::dissect::dissect_captured(0, 0.0, &wire, wire.len(), Some(&catalog));
        assert!(d.layers.iter().any(|l| l.protocol == "SOME/IP"));
        assert!(d.layers.iter().any(|l| l.protocol == "SOME/IP (2)"));
        assert_eq!(d.decoded.unwrap()[0].scaled, 11.0);
        // Both decode into the plot.
        let mut ring = FrameRing::default();
        ring.push(f, wire);
        let batch = crate::signals::scan(
            &ring,
            &crate::signals::SignalQuery {
                keys: vec![crate::signals::SignalKey {
                    service: 0x1202,
                    event: 0x8001,
                    signal: "SegmentId".into(),
                }],
                after: None,
                generation: None,
            },
            Some(&catalog),
        );
        assert_eq!(batch.values[0], vec![Some(11.0), Some(12.0)]);
    }

    #[test]
    fn one_message_over_three_segments_with_retransmission_and_cookie_sp_034() {
        // SP-034
        let catalog = catalog();
        let mut payload = vec![0u8; 3500];
        payload[0..2].copy_from_slice(&777u16.to_be_bytes());
        let mut stream = Vec::new();
        someip::magic_cookie(false, &mut stream);
        stream.extend(message(0x1202, 0x8002, 5, &payload));
        let chunks: Vec<&[u8]> = stream.chunks(1460).collect();
        assert_eq!(chunks.len(), 3);
        let mut seq = 5000u32;
        let mut frames = Vec::new();
        for c in &chunks {
            frames.push(tcp(seq, 0x18, c));
            seq += c.len() as u32;
        }
        // The second segment retransmitted.
        frames.insert(2, frames[1].clone());
        let mut ring = FrameRing::default();
        for (i, wire) in frames.iter().enumerate() {
            ring.push(classify(wire, i as u64), wire.clone());
        }
        // The first starts on a message (after the cookie); the others stay TCP.
        let first = classify(&frames[0], 0);
        assert_eq!(
            (first.proto, first.svc, first.method),
            (PROTO_SOMEIP, 0x1202, 0x8002)
        );
        assert_eq!(first.payload_off as usize, 14 + 20 + 20 + 16);
        assert_eq!(classify(&frames[1], 1).proto, PROTO_TCP);
        let d0 = ring.detail(0, Some(&catalog)).unwrap();
        assert!(d0
            .layers
            .iter()
            .any(|l| l.protocol == "SOME/IP magic cookie"));
        let some = d0.layers.iter().find(|l| l.protocol == "SOME/IP").unwrap();
        assert!(
            some.summary
                .ends_with("1444 of 3516 bytes here, continues in the next segment"),
            "{}",
            some.summary
        );
        let d1 = ring.detail(1, Some(&catalog)).unwrap();
        let note = d1
            .layers
            .iter()
            .find(|l| l.protocol == "SOME/IP over TCP")
            .unwrap();
        assert_eq!(
            note.summary,
            "continues message 0x1202:0x8002 session 0x0005 (from frame #0)"
        );
        let d3 = ring.detail(3, Some(&catalog)).unwrap();
        let whole = d3
            .layers
            .iter()
            .find(|l| l.protocol == "SOME/IP (reassembled over TCP)")
            .unwrap();
        assert!(
            whole.summary.contains("3500 bytes (frames #0–#3)"),
            "{}",
            whole.summary
        );
        assert_eq!(d3.decoded.unwrap()[0].scaled, 777.0);
        let mut s = SomeIpStreams::default();
        let mut got = Vec::new();
        for (i, wire) in frames.iter().enumerate() {
            got.extend(s.feed(i as u64, i as u64, wire).messages);
        }
        assert_eq!(got.len(), 1, "the retransmission adds nothing");
        assert_eq!(got[0].via, Via::Tcp(0));
        assert_eq!(got[0].payload, payload);
        let c = s.counters();
        assert_eq!((c.cookies, c.tcp.retransmitted_bytes), (1, 1460));
    }

    #[test]
    fn mismatched_type_is_flagged_not_dropped_sp_020() {
        // SP-020
        let wire = udp(&message(0x1201, 0x0003, 4, &[0; 8]));
        let f = classify(&wire, 0);
        assert_eq!(f.proto, PROTO_SOMEIP);
        assert_eq!(f.msg_type, SOMEIP_TY_NOTIFICATION | SOMEIP_TY_FLAG_MISMATCH);
        let row = crate::rows::frame_row(&f, None);
        assert_eq!(row.r#type, "Notification · ⚑ type/method-id mismatch");
        let d = crate::dissect::dissect_captured(0, 0.0, &wire, wire.len(), None);
        let layer = d.layers.iter().find(|l| l.protocol == "SOME/IP").unwrap();
        assert!(layer.summary.ends_with("⚑ type/method-id mismatch"));
        assert!(layer.fields.iter().any(|f| f.name == "⚑ Mismatch"));
        // A consistent one carries no flag.
        let ok = classify(&udp(&message(0x1201, 0x8001, 4, &[0; 8])), 1);
        assert_eq!(ok.msg_type, SOMEIP_TY_NOTIFICATION);
    }
}
