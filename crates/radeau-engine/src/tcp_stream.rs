//! DG-049, SP-034: one direction of a TCP connection reassembled from the
//! segments a capture saw, cut into application messages by a [`Framing`].
//! Shared by the DoIP console (DoIP framing) and SOME/IP over TCP.
//!
//! Bounded: each direction holds at most the framing's window (the message
//! in progress plus data that arrived ahead of a hole). Holes the capture
//! will never fill (the peer acknowledged past them, the connection closed,
//! or the window filled) are skipped and counted; the parser then looks for
//! the next believable header.

use std::collections::{BTreeMap, VecDeque};
use std::net::IpAddr;

use radeau_proto::ethernet::EthernetFrame;
use radeau_proto::ipv4::Ipv4Packet;
use radeau_proto::ipv6::{walk_extensions, Ipv6Packet};
use radeau_proto::tcp::TcpSegment;
use radeau_proto::udp::UdpDatagram;
use serde::Serialize;

const ETHERTYPE_IPV4: u16 = 0x0800;
const ETHERTYPE_IPV6: u16 = 0x86dd;
const PROTO_TCP: u8 = 6;
const PROTO_UDP: u8 = 17;

/// How a byte stream is cut into messages.
pub struct Framing {
    /// Bytes needed to know a message's length.
    pub header_len: usize,
    /// Bytes held per direction (§16: DoIP's 64 KiB window).
    pub window: usize,
    /// The whole message's length from a header at the start of `buf`, or
    /// `None` when `buf` does not start with a header.
    pub message_len: fn(&[u8]) -> Option<usize>,
    /// First offset in `buf` that starts a believable header (stricter than
    /// `message_len`: used after a hole or when joining mid-stream).
    pub find_header: fn(&[u8]) -> Option<usize>,
}

/// Stream-level counters, the same for every framing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamCounters {
    pub messages: u64,
    /// Holes in a TCP stream that were skipped (data never seen).
    pub gaps: u64,
    /// Times the parser looked for the next valid header.
    pub resyncs: u64,
    pub retransmitted_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Endpoint {
    pub ip: IpAddr,
    pub port: u16,
}

pub fn fmt_endpoint(e: &Endpoint) -> String {
    match e.ip {
        IpAddr::V4(ip) => format!("{ip}:{}", e.port),
        IpAddr::V6(ip) => format!("[{ip}]:{}", e.port),
    }
}

/// A frame's index and capture time.
pub type Stamp = (u64, u64);

/// Sequence-space comparison: `a - b` as a signed distance.
fn seq_diff(a: u32, b: u32) -> i64 {
    i64::from(a.wrapping_sub(b) as i32)
}

/// One direction of a connection.
pub struct Direction {
    framing: &'static Framing,
    /// Sequence number of the next byte expected; `None` until known.
    pub next: Option<u32>,
    /// Contiguous bytes from the start of the message in progress.
    buf: Vec<u8>,
    /// Data that arrived ahead of a hole, by sequence number, with the
    /// frame that carried it.
    ahead: BTreeMap<u32, (Vec<u8>, Stamp)>,
    /// The frame that carried each run of `buf`: (end offset in `buf`,
    /// stamp). A message keeps the time it became whole in the capture even
    /// when a hole held it back (CP-042).
    stamps: VecDeque<(usize, Stamp)>,
    ahead_bytes: usize,
    /// Joined mid-stream or after a hole: look for a header first.
    resync: bool,
    /// The last segment was cut by the capture: once its whole messages
    /// are out, drop the rest and look for a header.
    hole_after: bool,
}

impl Direction {
    pub fn new(framing: &'static Framing) -> Self {
        Self {
            framing,
            next: None,
            buf: Vec::new(),
            ahead: BTreeMap::new(),
            stamps: VecDeque::new(),
            ahead_bytes: 0,
            resync: false,
            hole_after: false,
        }
    }

    /// A SYN (or a first segment known to start on a message boundary):
    /// the stream starts at `next`, nothing held.
    pub fn reset_at(&mut self, next: u32) {
        self.next = Some(next);
        self.buf.clear();
        self.stamps.clear();
        self.ahead.clear();
        self.ahead_bytes = 0;
        self.resync = false;
        self.hole_after = false;
    }

    /// Bytes of the message in progress, from its first byte (empty when
    /// the stream sits on a message boundary or looks for a header).
    pub fn pending(&self) -> &[u8] {
        if self.resync {
            &[]
        } else {
            &self.buf
        }
    }

    /// The frame that carried the first pending byte.
    pub fn pending_since(&self) -> Option<Stamp> {
        self.stamps.front().map(|&(_, s)| s)
    }

    /// Places a segment's payload. `cut` is the number of payload bytes on
    /// the wire that the capture did not keep: a hole that never fills.
    pub fn accept(
        &mut self,
        seq: u32,
        data: &[u8],
        cut: usize,
        stamp: Stamp,
        c: &mut StreamCounters,
    ) {
        let next = match self.next {
            Some(n) => n,
            None => {
                // Joined mid-stream: start here and look for a header.
                self.resync = true;
                seq
            }
        };
        let total = data.len() + cut;
        let off = seq_diff(seq, next);
        if off <= 0 {
            let skip = (-off) as usize;
            if skip >= total {
                c.retransmitted_bytes += total as u64;
                self.next = Some(next);
                return;
            }
            c.retransmitted_bytes += skip as u64;
            if skip < data.len() {
                self.append(&data[skip..], stamp);
            }
            self.next = Some(seq.wrapping_add(total as u32));
            if cut > 0 {
                self.hole_after = true;
            }
            self.drain_ahead(c);
            return;
        }
        // Ahead of a hole: hold it within the window, else give up on the
        // hole and continue from the earliest data held.
        if self.ahead_bytes + data.len() > self.framing.window {
            if self.ahead.is_empty() {
                self.hole(c);
                self.next = Some(seq);
            } else {
                self.skip_hole(c);
            }
            self.accept(seq, data, cut, stamp, c);
            return;
        }
        self.next = Some(next);
        self.ahead_bytes += data.len();
        if let Some((p, _)) = self.ahead.insert(seq, (data.to_vec(), stamp)) {
            self.ahead_bytes -= p.len();
        }
    }

    fn append(&mut self, data: &[u8], stamp: Stamp) {
        self.buf.extend_from_slice(data);
        self.stamps.push_back((self.buf.len(), stamp));
    }

    /// The latest frame among those that carried bytes `start..end` of the
    /// buffer: when the message was whole in the capture.
    fn completed_at(&self, start: usize, end: usize) -> Option<Stamp> {
        let mut run_start = 0;
        let mut best: Option<Stamp> = None;
        for &(run_end, stamp) in &self.stamps {
            if run_end > start && run_start < end && best.is_none_or(|b| stamp.1 >= b.1) {
                best = Some(stamp);
            }
            run_start = run_end;
            if run_start >= end {
                break;
            }
        }
        best
    }

    /// The frame that carried byte `at` of the buffer.
    fn stamp_of(&self, at: usize) -> Option<Stamp> {
        self.stamps
            .iter()
            .find(|&&(run_end, _)| run_end > at)
            .map(|&(_, s)| s)
    }

    fn hole(&mut self, c: &mut StreamCounters) {
        c.gaps += 1;
        self.buf.clear();
        self.stamps.clear();
        self.resync = true;
    }

    /// CP-042 (DG-049): the peer acknowledged bytes past the hole, so they
    /// reached it and the capture lost them; no retransmission will fill the
    /// hole. Without this a single lost segment held every later message of
    /// the connection until the window had piled up.
    pub fn acked_past_hole(&mut self, ack: u32, c: &mut StreamCounters) -> bool {
        let Some(next) = self.next else { return false };
        if self.ahead.is_empty() || seq_diff(ack, next) <= 0 {
            return false;
        }
        self.skip_hole(c);
        true
    }

    /// Gives up on the hole before the earliest held segment.
    pub fn skip_hole(&mut self, c: &mut StreamCounters) {
        let Some((&first, _)) = self.ahead.iter().next() else {
            return;
        };
        self.hole(c);
        self.next = Some(first);
        self.drain_ahead(c);
    }

    fn drain_ahead(&mut self, c: &mut StreamCounters) {
        loop {
            let Some(next) = self.next else { return };
            let Some((&seq, _)) = self.ahead.iter().next() else {
                return;
            };
            let off = seq_diff(seq, next);
            if off > 0 {
                return;
            }
            let (data, stamp) = self.ahead.remove(&seq).expect("present");
            self.ahead_bytes -= data.len();
            let skip = (-off) as usize;
            if skip >= data.len() {
                c.retransmitted_bytes += data.len() as u64;
                continue;
            }
            c.retransmitted_bytes += skip as u64;
            self.append(&data[skip..], stamp);
            self.next = Some(next.wrapping_add((data.len() - skip) as u32));
        }
    }

    /// Whole messages from the front of the buffer, each with the frame
    /// that completed it and the frame that carried its first byte.
    pub fn take_messages(&mut self, c: &mut StreamCounters, out: &mut Vec<StreamMessage>) {
        let header_len = self.framing.header_len;
        let mut pos = 0usize;
        loop {
            let rest = &self.buf[pos..];
            if rest.len() < header_len {
                break;
            }
            if self.resync {
                match (self.framing.find_header)(rest) {
                    Some(i) => {
                        pos += i;
                        self.resync = false;
                        continue;
                    }
                    None => {
                        // Keep the last bytes: a header may straddle segments.
                        pos += rest.len() - (header_len - 1);
                        break;
                    }
                }
            }
            match (self.framing.message_len)(rest) {
                Some(total) => {
                    if rest.len() < total {
                        break;
                    }
                    let end = pos + total;
                    out.push(StreamMessage {
                        bytes: rest[..total].to_vec(),
                        completed: self.completed_at(pos, end),
                        started: self.stamp_of(pos),
                    });
                    c.messages += 1;
                    pos += total;
                }
                None => {
                    c.resyncs += 1;
                    self.resync = true;
                    pos += 1;
                }
            }
        }
        self.buf.drain(..pos);
        while self.stamps.front().is_some_and(|(e, _)| *e <= pos) {
            self.stamps.pop_front();
        }
        for (e, _) in &mut self.stamps {
            *e -= pos;
        }
        if self.hole_after {
            self.hole_after = false;
            self.hole(c);
        }
        if self.buf.len() > self.framing.window {
            // Cannot happen with a valid header (bounded length); belt and braces.
            self.hole(c);
        }
    }
}

/// A whole message out of a stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamMessage {
    pub bytes: Vec<u8>,
    /// The frame whose bytes made the message whole.
    pub completed: Option<Stamp>,
    /// The frame that carried its first byte.
    pub started: Option<Stamp>,
}

/// A frame's transport layer: TCP or UDP inside Ethernet / VLAN / IPv4 /
/// IPv6 (the first IPv4 fragment only; no IPv6 fragments).
pub struct L4<'a> {
    pub src: Endpoint,
    pub dst: Endpoint,
    pub tcp: Option<TcpSegment<'a>>,
    pub payload: &'a [u8],
    /// Payload bytes on the wire that the capture did not keep.
    pub cut: usize,
}

pub fn l4(wire: &[u8]) -> Option<L4<'_>> {
    let eth = EthernetFrame::parse(wire).ok()?;
    let (src_ip, dst_ip, proto, body, declared): (IpAddr, IpAddr, u8, &[u8], usize) =
        match eth.ethertype {
            ETHERTYPE_IPV4 => {
                let ip = Ipv4Packet::parse_cut(eth.payload).ok()?;
                let ihl = usize::from(eth.payload[0] & 0x0f) * 4;
                let total = usize::from(u16::from_be_bytes([eth.payload[2], eth.payload[3]]));
                // A fragment other than the first carries no L4 header.
                let frag = u16::from_be_bytes([eth.payload[6], eth.payload[7]]) & 0x1fff;
                if frag != 0 {
                    return None;
                }
                (
                    IpAddr::from(ip.src),
                    IpAddr::from(ip.dst),
                    ip.protocol,
                    ip.payload,
                    total.saturating_sub(ihl),
                )
            }
            ETHERTYPE_IPV6 => {
                let ip = Ipv6Packet::parse_cut(eth.payload).ok()?;
                let walk = walk_extensions(ip.next_header, ip.payload).ok()?;
                if walk.headers.iter().any(|h| h.fragment.is_some()) {
                    return None;
                }
                (
                    IpAddr::from(ip.src),
                    IpAddr::from(ip.dst),
                    walk.final_next_header,
                    walk.payload,
                    usize::from(ip.payload_length).saturating_sub(walk.payload_offset),
                )
            }
            _ => return None,
        };
    let missing = declared.saturating_sub(body.len());
    match proto {
        PROTO_TCP => {
            let seg = TcpSegment::parse(body).ok()?;
            Some(L4 {
                src: Endpoint {
                    ip: src_ip,
                    port: seg.src_port,
                },
                dst: Endpoint {
                    ip: dst_ip,
                    port: seg.dst_port,
                },
                payload: seg.payload,
                tcp: Some(seg),
                cut: missing,
            })
        }
        PROTO_UDP => {
            let udp = UdpDatagram::parse_cut(body).ok()?;
            Some(L4 {
                src: Endpoint {
                    ip: src_ip,
                    port: udp.src_port,
                },
                dst: Endpoint {
                    ip: dst_ip,
                    port: udp.dst_port,
                },
                payload: udp.payload,
                tcp: None,
                cut: missing,
            })
        }
        _ => None,
    }
}
