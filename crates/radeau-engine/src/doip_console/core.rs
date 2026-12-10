//! DG-049, DG-050, DG-054: the diagnostic console's pure core. Frames go in
//! (index, capture time, bytes on the wire); requests paired with their
//! answers and connection events come out. No locks, no I/O, no clock: the
//! only time is the capture's, so a file read whole and the same traffic
//! followed live give the same rows.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::IpAddr;

use radeau_proto::doip::{self, DoipPayload, DOIP_PORT, HEADER_LEN, MAX_PAYLOAD_LEN};
use radeau_proto::ethernet::EthernetFrame;
use radeau_proto::ipv4::Ipv4Packet;
use radeau_proto::ipv6::{walk_extensions, Ipv6Packet};
use radeau_proto::tcp::TcpSegment;
use radeau_proto::udp::UdpDatagram;
use serde::Serialize;

/// Bytes held per direction: the message in progress plus data that arrived
/// ahead of a hole (§16: 64 KiB window).
pub const WINDOW: usize = 64 * 1024 + HEADER_LEN;
/// Connections followed at once; the least recently used is dropped.
pub const MAX_CONNS: usize = 256;
/// Rows kept; the oldest go first and are counted (§16).
pub const MAX_ROWS: usize = 20_000;
/// Request bytes on the row; the messages keep more.
pub const ROW_HEX_BYTES: usize = 64;
/// Bytes of each message kept for the expanded row.
pub const MESSAGE_HEX_BYTES: usize = 4096;
/// The `noResponse` verdict without a database timing (§16).
pub const DEFAULT_P2_STAR_NS: u64 = 5_000_000_000;

const ETHERTYPE_IPV4: u16 = 0x0800;
const ETHERTYPE_IPV6: u16 = 0x86dd;
const PROTO_TCP: u8 = 6;
const PROTO_UDP: u8 = 17;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Positive,
    Negative,
    Pending,
    NoResponse,
    Superseded,
    Nack,
    /// Suppress-positive request answered by silence, as asked.
    Suppressed,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Positive => "positive",
            Outcome::Negative => "negative",
            Outcome::Pending => "pending",
            Outcome::NoResponse => "noResponse",
            Outcome::Superseded => "superseded",
            Outcome::Nack => "nack",
            Outcome::Suppressed => "suppressed",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    /// `request`, `ack`, `nack`, `pending`, `positive`, `negative`, or for an
    /// event row the DoIP payload type name in camel case.
    pub kind: &'static str,
    pub t_ns: u64,
    pub frame_idx: u64,
    /// Logical address the message came from, when it carries one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<u16>,
    pub hex: String,
    pub len: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub seq: u64,
    /// `request` or `event` (DG-054).
    pub kind: &'static str,
    pub t_ns: u64,
    /// The client side first, as `ip:port → ip:port`.
    pub conn: String,
    pub transport: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tester: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<u16>,
    pub functional: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sid: Option<u8>,
    pub request_hex: String,
    pub request_len: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nrc: Option<u8>,
    pub pendings: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<f64>,
    /// ECUs that answered (several for a functional request).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub responders: Vec<u16>,
    /// Event rows: what happened, in words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    /// Still waiting for an answer.
    pub open: bool,
    pub messages: Vec<Message>,
    /// Bumped with every change; `changedSince` reads it.
    pub rev: u64,
    #[serde(skip)]
    pub(crate) deadline_ns: u64,
    #[serde(skip)]
    pub(crate) suppress: bool,
    #[serde(skip)]
    pub(crate) acked: bool,
    #[serde(skip)]
    pub(crate) request_bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counters {
    pub frames: u64,
    pub doip_frames: u64,
    pub messages: u64,
    /// Holes in a TCP stream that were skipped (data never seen).
    pub gaps: u64,
    /// Times the parser looked for the next valid header.
    pub resyncs: u64,
    pub retransmitted_bytes: u64,
    pub evicted_conns: u64,
    pub dropped_rows: u64,
    /// Answers that matched no request (joined mid-conversation, or late).
    pub unmatched: u64,
}

// ------------------------------------------------------------------ streams

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Endpoint {
    ip: IpAddr,
    port: u16,
}

fn fmt_endpoint(e: &Endpoint) -> String {
    match e.ip {
        IpAddr::V4(ip) => format!("{ip}:{}", e.port),
        IpAddr::V6(ip) => format!("[{ip}]:{}", e.port),
    }
}

/// A frame's index and capture time.
type Stamp = (u64, u64);

#[derive(Default)]
struct Direction {
    /// Sequence number of the next byte expected; `None` until known.
    next: Option<u32>,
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

struct Conn {
    client: Endpoint,
    server: Endpoint,
    label: String,
    /// [client → server, server → client]
    dirs: [Direction; 2],
    last_used: u64,
    /// The tester address the routing activation named.
    tester: Option<u16>,
}

/// Sequence-space comparison: `a - b` as a signed distance.
fn seq_diff(a: u32, b: u32) -> i64 {
    i64::from(a.wrapping_sub(b) as i32)
}

impl Direction {
    /// Places a segment's payload. `cut` is the number of payload bytes on
    /// the wire that the capture did not keep: a hole that never fills.
    fn accept(&mut self, seq: u32, data: &[u8], cut: usize, stamp: Stamp, c: &mut Counters) {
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
        if self.ahead_bytes + data.len() > WINDOW {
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

    fn hole(&mut self, c: &mut Counters) {
        c.gaps += 1;
        self.buf.clear();
        self.stamps.clear();
        self.resync = true;
    }

    /// CP-042 (DG-049): the peer acknowledged bytes past the hole, so they
    /// reached it and the capture lost them; no retransmission will fill the
    /// hole. Without this a single lost segment held every later message of
    /// the connection until 64 KiB had piled up, which a diagnostic session
    /// never reaches.
    fn acked_past_hole(&mut self, ack: u32, c: &mut Counters) -> bool {
        let Some(next) = self.next else { return false };
        if self.ahead.is_empty() || seq_diff(ack, next) <= 0 {
            return false;
        }
        self.skip_hole(c);
        true
    }

    /// Gives up on the hole before the earliest held segment.
    fn skip_hole(&mut self, c: &mut Counters) {
        let Some((&first, _)) = self.ahead.iter().next() else {
            return;
        };
        self.hole(c);
        self.next = Some(first);
        self.drain_ahead(c);
    }

    fn drain_ahead(&mut self, c: &mut Counters) {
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

    /// Whole messages from the front of the buffer.
    fn take_messages(&mut self, c: &mut Counters, out: &mut Vec<(Vec<u8>, Option<Stamp>)>) {
        let mut pos = 0usize;
        loop {
            let rest = &self.buf[pos..];
            if rest.len() < HEADER_LEN {
                break;
            }
            if self.resync {
                match find_header(rest) {
                    Some(i) => {
                        pos += i;
                        self.resync = false;
                        continue;
                    }
                    None => {
                        // Keep the last bytes: a header may straddle segments.
                        pos += rest.len() - (HEADER_LEN - 1);
                        break;
                    }
                }
            }
            match doip::parse_header_prefix(rest) {
                Ok(h) if doip::ty_code(h.payload_type) != 255 => {
                    let total = HEADER_LEN + h.payload_length as usize;
                    if rest.len() < total {
                        break;
                    }
                    let end = pos + total;
                    let stamp = self.completed_at(pos, end);
                    out.push((rest[..total].to_vec(), stamp));
                    c.messages += 1;
                    pos += total;
                }
                _ => {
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
        if self.buf.len() > WINDOW {
            // Cannot happen with a valid header (bounded length); belt and braces.
            self.hole(c);
        }
    }
}

/// First offset that starts a believable DoIP header: version and its
/// inverse, a known payload type, a length within bounds.
fn find_header(buf: &[u8]) -> Option<usize> {
    (0..=buf.len().saturating_sub(HEADER_LEN)).find(|&i| {
        doip::parse_header_prefix(&buf[i..]).is_ok_and(|h| {
            doip::ty_code(h.payload_type) != 255
                && (h.version == 0x02
                    || h.version == 0x03
                    || h.version == 0x01
                    || h.version == 0xff)
                && (h.payload_length as usize) <= MAX_PAYLOAD_LEN
        })
    })
}

// ------------------------------------------------------------------ frames

struct L4<'a> {
    src: Endpoint,
    dst: Endpoint,
    tcp: Option<TcpSegment<'a>>,
    payload: &'a [u8],
    /// Payload bytes on the wire that the capture did not keep.
    cut: usize,
}

/// TCP or UDP on port 13400 inside Ethernet / VLAN / IPv4 / IPv6.
fn l4(wire: &[u8]) -> Option<L4<'_>> {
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
            if seg.src_port != DOIP_PORT && seg.dst_port != DOIP_PORT {
                return None;
            }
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
            if udp.src_port != DOIP_PORT && udp.dst_port != DOIP_PORT {
                return None;
            }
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

/// Cheap test for the frame follower: does this frame belong to the console?
pub fn is_doip_frame(wire: &[u8]) -> bool {
    l4(wire).is_some()
}

// ------------------------------------------------------------------ console

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct OpenKey {
    conn: u64,
    tester: u16,
    target: u16,
    sid: u8,
}

pub struct Console {
    conns: HashMap<(Endpoint, Endpoint), u64>,
    conn_data: HashMap<u64, Conn>,
    next_conn: u64,
    tick: u64,
    rows: VecDeque<Row>,
    next_seq: u64,
    rev: u64,
    open: HashMap<OpenKey, u64>,
    pub counters: Counters,
    /// Capture time of the latest frame seen.
    pub last_t_ns: u64,
    /// P2* for a target address, from the database (DG-048), in ns.
    p2_star: Box<dyn Fn(u16) -> Option<u64> + Send>,
}

impl Default for Console {
    fn default() -> Self {
        Self::new(Box::new(|_| None))
    }
}

/// UDP DoIP gets one pseudo-connection per client/server pair.
const UDP_FLAG: u64 = 1 << 63;

impl Console {
    pub fn new(p2_star: Box<dyn Fn(u16) -> Option<u64> + Send>) -> Self {
        Self {
            conns: HashMap::new(),
            conn_data: HashMap::new(),
            next_conn: 1,
            tick: 0,
            rows: VecDeque::new(),
            next_seq: 1,
            rev: 0,
            open: HashMap::new(),
            counters: Counters::default(),
            last_t_ns: 0,
            p2_star,
        }
    }

    pub fn set_p2_star(&mut self, f: Box<dyn Fn(u16) -> Option<u64> + Send>) {
        self.p2_star = f;
    }

    pub fn rows(&self) -> &VecDeque<Row> {
        &self.rows
    }

    pub fn rev(&self) -> u64 {
        self.rev
    }

    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// One captured frame. `t_ns` is capture time since the session's first
    /// frame. Bytes the capture cut are found from the IP length.
    pub fn push_frame(&mut self, idx: u64, t_ns: u64, wire: &[u8]) {
        self.counters.frames += 1;
        self.last_t_ns = self.last_t_ns.max(t_ns);
        self.expire(t_ns);
        let Some(l4) = l4(wire) else {
            return;
        };
        self.counters.doip_frames += 1;
        match l4.tcp {
            Some(seg) => self.push_tcp(idx, t_ns, &l4, seg),
            None => self.push_udp(idx, t_ns, &l4),
        }
    }

    /// Capture time moved on (any frame, DoIP or not): requests whose wait
    /// ended are closed.
    pub fn advance(&mut self, t_ns: u64) {
        self.last_t_ns = self.last_t_ns.max(t_ns);
        self.expire(t_ns);
    }

    /// The source ended (a file read to its end): nothing more can answer.
    pub fn finish(&mut self) {
        self.expire(u64::MAX);
    }

    fn conn_id(&mut self, client: Endpoint, server: Endpoint, udp: bool) -> u64 {
        self.tick += 1;
        let key = (client, server);
        if let Some(&id) = self.conns.get(&key) {
            if let Some(c) = self.conn_data.get_mut(&id) {
                c.last_used = self.tick;
            }
            return id;
        }
        if self.conn_data.len() >= MAX_CONNS {
            if let Some((&old, _)) = self.conn_data.iter().min_by_key(|(_, c)| c.last_used) {
                self.close_conn(old, None);
                self.counters.evicted_conns += 1;
            }
        }
        let id = self.next_conn | if udp { UDP_FLAG } else { 0 };
        self.next_conn += 1;
        let label = format!("{} → {}", fmt_endpoint(&client), fmt_endpoint(&server));
        self.conns.insert(key, id);
        self.conn_data.insert(
            id,
            Conn {
                client,
                server,
                label,
                dirs: Default::default(),
                last_used: self.tick,
                tester: None,
            },
        );
        id
    }

    fn close_conn(&mut self, id: u64, ev: Option<(u64, u64, &'static str)>) {
        let Some(c) = self.conn_data.remove(&id) else {
            return;
        };
        self.conns.remove(&(c.client, c.server));
        if let Some((idx, t_ns, how)) = ev {
            self.event_row(
                t_ns,
                &c.label,
                "tcp",
                c.tester,
                None,
                format!("TCP connection closed ({how})"),
                Message {
                    kind: "tcpClose",
                    t_ns,
                    frame_idx: idx,
                    source: None,
                    hex: String::new(),
                    len: 0,
                },
            );
        }
    }

    fn push_tcp(&mut self, idx: u64, t_ns: u64, l4: &L4<'_>, seg: TcpSegment<'_>) {
        // The side on port 13400 is the DoIP entity; the other the tester.
        let to_server = l4.dst.port == DOIP_PORT;
        let (client, server) = if to_server {
            (l4.src, l4.dst)
        } else {
            (l4.dst, l4.src)
        };
        let id = self.conn_id(client, server, false);
        let dir = usize::from(!to_server);
        if seg.syn() {
            let c = self.conn_data.get_mut(&id).expect("conn");
            let d = &mut c.dirs[dir];
            d.next = Some(seg.seq.wrapping_add(1));
            d.buf.clear();
            d.stamps.clear();
            d.ahead.clear();
            d.ahead_bytes = 0;
            d.resync = false;
            if to_server && !seg.ack_flag() {
                let label = c.label.clone();
                self.event_row(
                    t_ns,
                    &label,
                    "tcp",
                    None,
                    None,
                    "TCP connection opened".into(),
                    Message {
                        kind: "tcpOpen",
                        t_ns,
                        frame_idx: idx,
                        source: None,
                        hex: String::new(),
                        len: 0,
                    },
                );
            }
            return;
        }
        let mut msgs = Vec::new();
        let mut peer_msgs = Vec::new();
        {
            let c = self.conn_data.get_mut(&id).expect("conn");
            // The peer's data waiting behind a hole this segment acknowledges past.
            let closing = seg.fin() || seg.rst();
            let peer = &mut c.dirs[1 - dir];
            let skipped = seg.ack_flag() && peer.acked_past_hole(seg.ack, &mut self.counters);
            if skipped || closing {
                if closing {
                    peer.skip_hole(&mut self.counters);
                }
                peer.take_messages(&mut self.counters, &mut peer_msgs);
            }
            let d = &mut c.dirs[dir];
            if !l4.payload.is_empty() || l4.cut > 0 {
                d.accept(seg.seq, l4.payload, l4.cut, (idx, t_ns), &mut self.counters);
                d.take_messages(&mut self.counters, &mut msgs);
            }
            if closing {
                // Nothing will fill a hole after the connection ends.
                d.skip_hole(&mut self.counters);
                d.take_messages(&mut self.counters, &mut msgs);
            }
        }
        for (m, stamp) in peer_msgs {
            let (i, t) = stamp.unwrap_or((idx, t_ns));
            self.message(id, !to_server, i, t, &m, "tcp");
        }
        for (m, stamp) in msgs {
            let (i, t) = stamp.unwrap_or((idx, t_ns));
            self.message(id, to_server, i, t, &m, "tcp");
        }
        if seg.rst() {
            self.close_conn(id, Some((idx, t_ns, "reset")));
        } else if seg.fin() {
            self.close_conn(
                id,
                Some((idx, t_ns, if to_server { "tester" } else { "entity" })),
            );
        }
    }

    fn push_udp(&mut self, idx: u64, t_ns: u64, l4: &L4<'_>) {
        let to_server = l4.dst.port == DOIP_PORT;
        let (client, server) = if to_server {
            (l4.src, l4.dst)
        } else {
            (l4.dst, l4.src)
        };
        let id = self.conn_id(client, server, true);
        let mut pos = 0;
        while let Ok((h, _)) = doip::parse_header(&l4.payload[pos..]) {
            let end = pos + HEADER_LEN + h.payload_length as usize;
            let m = l4.payload[pos..end].to_vec();
            self.counters.messages += 1;
            self.message(id, to_server, idx, t_ns, &m, "udp");
            pos = end;
        }
    }

    fn message(
        &mut self,
        conn: u64,
        to_server: bool,
        idx: u64,
        t_ns: u64,
        bytes: &[u8],
        transport: &'static str,
    ) {
        let Ok((h, body)) = doip::parse_header(bytes) else {
            return;
        };
        let Ok(payload) = doip::parse_payload(h, body) else {
            return;
        };
        let label = self
            .conn_data
            .get(&conn)
            .map(|c| c.label.clone())
            .unwrap_or_default();
        let tester_known = self.conn_data.get(&conn).and_then(|c| c.tester);
        let msg = |kind: &'static str, source: Option<u16>, data: &[u8]| Message {
            kind,
            t_ns,
            frame_idx: idx,
            source,
            hex: hex(data, MESSAGE_HEX_BYTES),
            len: data.len(),
        };
        match payload {
            DoipPayload::Diagnostic {
                source_address,
                target_address,
                uds,
            } => {
                if uds.is_empty() {
                    return;
                }
                // Tester side: towards port 13400 on TCP; on UDP the side
                // that is not 13400 sent it.
                if to_server {
                    self.request(
                        conn,
                        &label,
                        transport,
                        idx,
                        t_ns,
                        source_address,
                        target_address,
                        uds,
                    );
                } else {
                    self.response(
                        conn,
                        t_ns,
                        source_address,
                        target_address,
                        uds,
                        msg("", Some(source_address), uds),
                    );
                }
            }
            DoipPayload::DiagnosticAck {
                source_address,
                target_address,
                ..
            } => self.ack(
                conn,
                t_ns,
                source_address,
                target_address,
                None,
                msg("ack", Some(source_address), &body[4..]),
            ),
            DoipPayload::DiagnosticNack {
                source_address,
                target_address,
                code,
                ..
            } => self.ack(
                conn,
                t_ns,
                source_address,
                target_address,
                Some(code),
                msg("nack", Some(source_address), &body[4..]),
            ),
            other => {
                let (kind, text, tester, target, source) = describe_event(&other);
                if let (DoipPayload::RoutingActivationRequest { source_address, .. }, Some(c)) =
                    (&other, self.conn_data.get_mut(&conn))
                {
                    c.tester = Some(*source_address);
                }
                let tester = tester.or(tester_known);
                self.event_row(
                    t_ns,
                    &label,
                    transport,
                    tester,
                    target,
                    text,
                    msg(kind, source, bytes),
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn request(
        &mut self,
        conn: u64,
        label: &str,
        transport: &'static str,
        idx: u64,
        t_ns: u64,
        tester: u16,
        target: u16,
        uds: &[u8],
    ) {
        let sid = uds[0];
        let key = OpenKey {
            conn,
            tester,
            target,
            sid,
        };
        if let Some(seq) = self.open.remove(&key) {
            // Asked again before the last answer: the old one is over.
            if let Some(row) = self.row_mut(seq) {
                if row.responders.is_empty() || row.outcome == Some(Outcome::Pending) {
                    row.outcome = Some(Outcome::Superseded);
                }
                row.open = false;
            }
            self.touch(seq);
        }
        let p2_star = (self.p2_star)(target).unwrap_or(DEFAULT_P2_STAR_NS);
        let suppress = radeau_doip::names::suppresses_positive_response(uds);
        let seq = self.push_row(Row {
            seq: 0,
            kind: "request",
            t_ns,
            conn: label.to_string(),
            transport,
            tester: Some(tester),
            target: Some(target),
            functional: false,
            sid: Some(sid),
            request_hex: hex(uds, ROW_HEX_BYTES),
            request_len: uds.len(),
            outcome: Some(Outcome::Pending),
            nrc: None,
            pendings: 0,
            latency_ms: None,
            responders: Vec::new(),
            event: None,
            open: true,
            messages: vec![Message {
                kind: "request",
                t_ns,
                frame_idx: idx,
                source: Some(tester),
                hex: hex(uds, MESSAGE_HEX_BYTES),
                len: uds.len(),
            }],
            rev: 0,
            deadline_ns: t_ns.saturating_add(p2_star),
            suppress,
            acked: false,
            request_bytes: uds[..uds.len().min(ROW_HEX_BYTES)].to_vec(),
        });
        self.open.insert(key, seq);
    }

    /// The open request an answer from `ecu` to `tester` about `sid` belongs
    /// to: the physical one to that ECU first, else a request with another
    /// target (functional, or a gateway answering for its ECUs).
    fn find_open(
        &self,
        conn: u64,
        ecu: u16,
        tester: u16,
        sid: Option<u8>,
    ) -> Option<(OpenKey, u64)> {
        let mut best: Option<(OpenKey, u64)> = None;
        for (k, &seq) in &self.open {
            if k.conn != conn || k.tester != tester {
                continue;
            }
            if sid.is_some_and(|s| s != k.sid) {
                continue;
            }
            let exact = k.target == ecu;
            let better = match best {
                None => true,
                Some((bk, bseq)) => {
                    let b_exact = bk.target == ecu;
                    (exact && !b_exact) || (exact == b_exact && seq > bseq)
                }
            };
            if better {
                best = Some((*k, seq));
            }
        }
        best
    }

    fn ack(
        &mut self,
        conn: u64,
        t_ns: u64,
        ecu: u16,
        tester: u16,
        nack: Option<u8>,
        mut m: Message,
    ) {
        // An acknowledgement answers the newest request from that tester to
        // that address, whatever its service.
        let found = self
            .find_open(conn, ecu, tester, None)
            .filter(|(k, _)| k.target == ecu);
        let Some((key, seq)) = found else {
            self.counters.unmatched += 1;
            return;
        };
        m.kind = if nack.is_some() { "nack" } else { "ack" };
        let Some(row) = self.row_mut(seq) else { return };
        row.messages.push(m);
        if let Some(code) = nack {
            row.outcome = Some(Outcome::Nack);
            row.nrc = Some(code);
            row.open = false;
            row.latency_ms = Some(ms(t_ns.saturating_sub(row.t_ns)));
            self.open.remove(&key);
        } else {
            row.acked = true;
        }
        self.touch(seq);
    }

    fn response(
        &mut self,
        conn: u64,
        t_ns: u64,
        ecu: u16,
        tester: u16,
        uds: &[u8],
        mut m: Message,
    ) {
        let (sid, negative, nrc) = if uds[0] == 0x7f {
            if uds.len() < 3 {
                return;
            }
            (uds[1], true, Some(uds[2]))
        } else if uds[0] >= 0x40 {
            (uds[0] - 0x40, false, None)
        } else {
            self.counters.unmatched += 1;
            return;
        };
        let Some((key, seq)) = self.find_open(conn, ecu, tester, Some(sid)) else {
            self.counters.unmatched += 1;
            return;
        };
        let p2_star = (self.p2_star)(ecu).unwrap_or(DEFAULT_P2_STAR_NS);
        let mut close = false;
        {
            let Some(row) = self.row_mut(seq) else { return };
            if key.target != ecu {
                row.functional = true;
            }
            if !row.responders.contains(&ecu) {
                row.responders.push(ecu);
            }
            if nrc == Some(0x78) {
                m.kind = "pending";
                row.pendings += 1;
                row.deadline_ns = t_ns.saturating_add(p2_star);
                if row.outcome.is_none() || row.outcome == Some(Outcome::Pending) {
                    row.outcome = Some(Outcome::Pending);
                }
            } else {
                m.kind = if negative { "negative" } else { "positive" };
                let outcome = if negative {
                    Outcome::Negative
                } else {
                    Outcome::Positive
                };
                // A functional request keeps collecting until its deadline;
                // the first answer sets the latency, a positive one wins.
                if row.functional {
                    if row.latency_ms.is_none() {
                        row.latency_ms = Some(ms(t_ns.saturating_sub(row.t_ns)));
                    }
                    match row.outcome {
                        Some(Outcome::Positive) => {}
                        Some(Outcome::Negative) if negative => {}
                        _ => {
                            row.outcome = Some(outcome);
                            row.nrc = nrc;
                        }
                    }
                    // Wait the P2* window from the request for other ECUs.
                } else {
                    row.outcome = Some(outcome);
                    row.nrc = nrc;
                    row.latency_ms = Some(ms(t_ns.saturating_sub(row.t_ns)));
                    row.open = false;
                    close = true;
                }
            }
            row.messages.push(m);
        }
        if close {
            self.open.remove(&key);
        }
        self.touch(seq);
    }

    /// Closes requests whose wait ended before `t_ns`.
    fn expire(&mut self, t_ns: u64) {
        if self.open.is_empty() {
            return;
        }
        let mut due: Vec<(OpenKey, u64)> = Vec::new();
        for (k, &seq) in &self.open {
            match self.row(seq) {
                Some(r) if r.deadline_ns < t_ns => due.push((*k, seq)),
                None => due.push((*k, seq)),
                _ => {}
            }
        }
        for (k, seq) in due {
            self.open.remove(&k);
            if let Some(row) = self.row_mut(seq) {
                row.open = false;
                if row.responders.is_empty() || row.outcome == Some(Outcome::Pending) {
                    row.outcome = Some(if row.suppress && row.pendings == 0 {
                        Outcome::Suppressed
                    } else {
                        Outcome::NoResponse
                    });
                }
                self.touch(seq);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn event_row(
        &mut self,
        t_ns: u64,
        label: &str,
        transport: &'static str,
        tester: Option<u16>,
        target: Option<u16>,
        text: String,
        m: Message,
    ) {
        self.push_row(Row {
            seq: 0,
            kind: "event",
            t_ns,
            conn: label.to_string(),
            transport,
            tester,
            target,
            functional: false,
            sid: None,
            request_hex: String::new(),
            request_len: 0,
            outcome: None,
            nrc: None,
            pendings: 0,
            latency_ms: None,
            responders: Vec::new(),
            event: Some(text),
            open: false,
            messages: vec![m],
            rev: 0,
            deadline_ns: 0,
            suppress: false,
            acked: false,
            request_bytes: Vec::new(),
        });
    }

    fn push_row(&mut self, mut row: Row) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.rev += 1;
        row.seq = seq;
        row.rev = self.rev;
        self.rows.push_back(row);
        while self.rows.len() > MAX_ROWS {
            if let Some(old) = self.rows.pop_front() {
                self.counters.dropped_rows += 1;
                self.open.retain(|_, s| *s != old.seq);
            }
        }
        seq
    }

    fn touch(&mut self, seq: u64) {
        self.rev += 1;
        let rev = self.rev;
        if let Some(r) = self.row_mut(seq) {
            r.rev = rev;
        }
    }

    fn row(&self, seq: u64) -> Option<&Row> {
        let front = self.rows.front()?.seq;
        self.rows.get(seq.checked_sub(front)? as usize)
    }

    fn row_mut(&mut self, seq: u64) -> Option<&mut Row> {
        let front = self.rows.front()?.seq;
        self.rows.get_mut(seq.checked_sub(front)? as usize)
    }
}

fn ms(ns: u64) -> f64 {
    (ns as f64 / 1_000.0).round() / 1_000.0
}

pub fn hex(data: &[u8], cap: usize) -> String {
    let mut s = String::with_capacity(data.len().min(cap) * 3);
    for (i, b) in data.iter().take(cap).enumerate() {
        if i > 0 {
            s.push(' ');
        }
        s.push_str(&format!("{b:02X}"));
    }
    s
}

/// DG-054: what a non-diagnostic DoIP message says, for an event row.
/// Returns (kind, text, tester, target, source).
fn describe_event(
    p: &DoipPayload<'_>,
) -> (&'static str, String, Option<u16>, Option<u16>, Option<u16>) {
    use radeau_doip::names;
    match *p {
        DoipPayload::HeaderNack { code } => (
            "headerNack",
            format!("Generic header NACK 0x{code:02X} ({})", names::header_nack_name(code)),
            None,
            None,
            None,
        ),
        DoipPayload::VehicleIdRequest
        | DoipPayload::VehicleIdRequestEid { .. }
        | DoipPayload::VehicleIdRequestVin { .. } => (
            "vehicleIdRequest",
            "Vehicle identification request".into(),
            None,
            None,
            None,
        ),
        DoipPayload::VehicleAnnouncement {
            vin,
            logical_address,
            ..
        } => (
            "vehicleAnnouncement",
            format!(
                "Vehicle announcement 0x{logical_address:04X} VIN {}",
                String::from_utf8_lossy(&vin).trim_matches(char::from(0))
            ),
            None,
            Some(logical_address),
            Some(logical_address),
        ),
        DoipPayload::RoutingActivationRequest {
            source_address,
            activation_type,
            ..
        } => (
            "routingActivationRequest",
            format!("Routing activation request from 0x{source_address:04X}, type 0x{activation_type:02X}"),
            Some(source_address),
            None,
            Some(source_address),
        ),
        DoipPayload::RoutingActivationResponse {
            tester_address,
            entity_address,
            response_code,
            ..
        } => (
            "routingActivationResponse",
            format!(
                "Routing activation response 0x{response_code:02X} ({}) from 0x{entity_address:04X}",
                names::routing_code_name(response_code)
            ),
            Some(tester_address),
            Some(entity_address),
            Some(entity_address),
        ),
        DoipPayload::AliveCheckRequest => ("aliveCheckRequest", "Alive check request".into(), None, None, None),
        DoipPayload::AliveCheckResponse { source_address } => (
            "aliveCheckResponse",
            format!("Alive check response from 0x{source_address:04X}"),
            Some(source_address),
            None,
            Some(source_address),
        ),
        DoipPayload::EntityStatusRequest => ("entityStatusRequest", "Entity status request".into(), None, None, None),
        DoipPayload::EntityStatusResponse {
            node_type,
            max_open_sockets,
            open_sockets,
            ..
        } => (
            "entityStatusResponse",
            format!("Entity status: node type 0x{node_type:02X}, {open_sockets} of {max_open_sockets} sockets open"),
            None,
            None,
            None,
        ),
        DoipPayload::PowerModeRequest => ("powerModeRequest", "Diagnostic power mode request".into(), None, None, None),
        DoipPayload::PowerModeResponse { mode } => (
            "powerModeResponse",
            format!("Diagnostic power mode 0x{mode:02X}"),
            None,
            None,
            None,
        ),
        DoipPayload::Unknown { payload_type, .. } => (
            "unknown",
            format!("DoIP payload type 0x{payload_type:04X}"),
            None,
            None,
            None,
        ),
        // Diagnostic messages are rows of their own.
        DoipPayload::Diagnostic { .. }
        | DoipPayload::DiagnosticAck { .. }
        | DoipPayload::DiagnosticNack { .. } => ("diagnostic", String::new(), None, None, None),
    }
}
