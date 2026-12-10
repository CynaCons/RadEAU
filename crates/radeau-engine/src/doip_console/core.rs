//! DG-049, DG-050, DG-054: the diagnostic console's pure core. Frames go in
//! (index, capture time, bytes on the wire); requests paired with their
//! answers and connection events come out. No locks, no I/O, no clock: the
//! only time is the capture's, so a file read whole and the same traffic
//! followed live give the same rows.

use std::collections::{HashMap, VecDeque};

use radeau_proto::doip::{self, DoipPayload, DOIP_PORT, HEADER_LEN, MAX_PAYLOAD_LEN};
use radeau_proto::tcp::TcpSegment;
use serde::Serialize;

use crate::tcp_stream::{fmt_endpoint, Direction, Endpoint, Framing, StreamCounters, L4};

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
/// DG-056: block messages listed on a transfer row (the rest are counted).
pub const TRANSFER_MAX_MESSAGES: usize = 1024;
/// DG-056: bytes of each 0x36 message kept on a transfer row.
pub const BLOCK_HEX_BYTES: usize = 16;
/// DG-056: problems and exits listed on a transfer row past
/// [`TRANSFER_MAX_MESSAGES`] (the rest are counted).
pub const TRANSFER_MAX_EXTRA: usize = 256;
/// DG-056: counter repeats and skips listed (the rest are counted).
pub const TRANSFER_MAX_ISSUES: usize = 32;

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
    /// DG-056: a 0x34 / 0x35 request with its 0x36 blocks and 0x37 exit
    /// folded in: one row per transfer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer: Option<Transfer>,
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

/// DG-056: one RequestDownload / RequestUpload and what followed it.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Transfer {
    /// `download` (0x34) or `upload` (0x35).
    pub direction: &'static str,
    /// `requested` (no answer yet), `active`, `complete` (0x77 received),
    /// `aborted` (an NRC or a NACK), `incomplete` (the connection or the
    /// file ended first, or another transfer started).
    pub state: &'static str,
    pub data_format: Option<u8>,
    pub address_bytes: Option<u8>,
    pub size_bytes: Option<u8>,
    pub memory_address: Option<u64>,
    /// Bytes announced by the request.
    pub memory_size: Option<u64>,
    /// From the positive 0x74 / 0x75 (includes SID and counter).
    pub max_block_length: Option<u64>,
    /// TransferData requests seen (a repeat counts).
    pub blocks: u64,
    /// Data bytes moved, a repeated block counted once.
    pub bytes: u64,
    pub first_counter: Option<u8>,
    pub last_counter: Option<u8>,
    /// Times the counter went 0xFF → 0x00.
    pub wraps: u32,
    pub repeats: u32,
    pub skips: u32,
    /// The first counter problems: block number (from 1), expected, seen.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub counter_issues: Vec<CounterIssue>,
    /// `bytes == memorySize` once complete; `None` while running or when no
    /// size was announced.
    pub size_matches: Option<bool>,
    /// From the request to the latest answer (to 0x77 once complete).
    pub duration_ms: Option<f64>,
    pub bytes_per_second: Option<f64>,
    /// The service whose NRC or NACK aborted it (the code is the row's `nrc`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub abort_sid: Option<u8>,
    /// Block messages over [`TRANSFER_MAX_MESSAGES`], not listed.
    pub messages_not_listed: u64,
    #[serde(skip)]
    awaiting_ack: bool,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CounterIssue {
    pub block: u64,
    /// `repeat` (the previous counter again: a retransmission) or `skip`.
    pub kind: &'static str,
    pub expected: u8,
    pub seen: u8,
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counters {
    pub frames: u64,
    pub doip_frames: u64,
    /// Messages, gaps, resyncs, retransmitted bytes (DG-049).
    #[serde(flatten)]
    pub stream: StreamCounters,
    pub evicted_conns: u64,
    pub dropped_rows: u64,
    /// Answers that matched no request (joined mid-conversation, or late).
    pub unmatched: u64,
}

// ------------------------------------------------------------------ streams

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

/// DoIP framing: the generic header's payload length (§16).
fn doip_message_len(buf: &[u8]) -> Option<usize> {
    match doip::parse_header_prefix(buf) {
        Ok(h) if doip::ty_code(h.payload_type) != 255 => {
            Some(HEADER_LEN + h.payload_length as usize)
        }
        _ => None,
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

static DOIP_FRAMING: Framing = Framing {
    header_len: HEADER_LEN,
    window: WINDOW,
    message_len: doip_message_len,
    find_header,
};

// ------------------------------------------------------------------ frames

/// TCP or UDP on port 13400 inside Ethernet / VLAN / IPv4 / IPv6.
fn l4(wire: &[u8]) -> Option<L4<'_>> {
    crate::tcp_stream::l4(wire).filter(|l| l.src.port == DOIP_PORT || l.dst.port == DOIP_PORT)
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
    /// DG-056: the transfer row per (connection, tester, ECU).
    transfers: HashMap<(u64, u16, u16), u64>,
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
            transfers: HashMap::new(),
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
        let all: Vec<(u64, u16, u16)> = self.transfers.keys().copied().collect();
        for k in all {
            self.end_transfer(k, "incomplete");
        }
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
                dirs: [Direction::new(&DOIP_FRAMING), Direction::new(&DOIP_FRAMING)],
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
        let ended: Vec<(u64, u16, u16)> = self
            .transfers
            .keys()
            .filter(|k| k.0 == id)
            .copied()
            .collect();
        for k in ended {
            self.end_transfer(k, "incomplete");
        }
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
            c.dirs[dir].reset_at(seg.seq.wrapping_add(1));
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
            let skipped =
                seg.ack_flag() && peer.acked_past_hole(seg.ack, &mut self.counters.stream);
            if skipped || closing {
                if closing {
                    peer.skip_hole(&mut self.counters.stream);
                }
                peer.take_messages(&mut self.counters.stream, &mut peer_msgs);
            }
            let d = &mut c.dirs[dir];
            if !l4.payload.is_empty() || l4.cut > 0 {
                d.accept(
                    seg.seq,
                    l4.payload,
                    l4.cut,
                    (idx, t_ns),
                    &mut self.counters.stream,
                );
                d.take_messages(&mut self.counters.stream, &mut msgs);
            }
            if closing {
                // Nothing will fill a hole after the connection ends.
                d.skip_hole(&mut self.counters.stream);
                d.take_messages(&mut self.counters.stream, &mut msgs);
            }
        }
        for m in peer_msgs {
            let (i, t) = m.completed.unwrap_or((idx, t_ns));
            self.message(id, !to_server, i, t, &m.bytes, "tcp");
        }
        for m in msgs {
            let (i, t) = m.completed.unwrap_or((idx, t_ns));
            self.message(id, to_server, i, t, &m.bytes, "tcp");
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
            self.counters.stream.messages += 1;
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
        if matches!(sid, 0x36 | 0x37) && self.transfers.contains_key(&(conn, tester, target)) {
            self.transfer_request(conn, tester, target, idx, t_ns, uds);
            return;
        }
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
            transfer: None,
            rev: 0,
            deadline_ns: t_ns.saturating_add(p2_star),
            suppress,
            acked: false,
            request_bytes: uds[..uds.len().min(ROW_HEX_BYTES)].to_vec(),
        });
        self.open.insert(key, seq);
        if matches!(sid, 0x34 | 0x35) {
            let tkey = (conn, tester, target);
            if self.transfers.contains_key(&tkey) {
                self.end_transfer(tkey, "incomplete");
            }
            let parsed = crate::uds_decode::transfer_request(uds);
            if let Some(row) = self.row_mut(seq) {
                row.transfer = Some(Transfer {
                    direction: if sid == 0x34 { "download" } else { "upload" },
                    state: "requested",
                    data_format: uds.get(1).copied(),
                    address_bytes: parsed.map(|p| p.1),
                    size_bytes: parsed.map(|p| p.2),
                    memory_address: parsed.map(|p| p.3),
                    memory_size: parsed.map(|p| p.4),
                    max_block_length: None,
                    blocks: 0,
                    bytes: 0,
                    first_counter: None,
                    last_counter: None,
                    wraps: 0,
                    repeats: 0,
                    skips: 0,
                    counter_issues: Vec::new(),
                    size_matches: None,
                    duration_ms: None,
                    bytes_per_second: None,
                    abort_sid: None,
                    messages_not_listed: 0,
                    awaiting_ack: false,
                });
            }
            self.transfers.insert(tkey, seq);
        }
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
        if let Some(&seq) = self.transfers.get(&(conn, tester, ecu)) {
            let waiting = self
                .row(seq)
                .and_then(|r| r.transfer.as_ref())
                .is_some_and(|t| t.awaiting_ack);
            if waiting {
                if let Some(t) = self.row_mut(seq).and_then(|r| r.transfer.as_mut()) {
                    t.awaiting_ack = false;
                }
                if let Some(code) = nack {
                    m.kind = "nack";
                    self.transfer_message(seq, m);
                    self.abort_transfer((conn, tester, ecu), None, Outcome::Nack, code);
                }
                return;
            }
        }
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
        if matches!(sid, 0x36 | 0x37) && self.transfers.contains_key(&(conn, tester, ecu)) {
            self.transfer_response(conn, tester, ecu, t_ns, uds, nrc, m);
            return;
        }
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
        if matches!(sid, 0x34 | 0x35) && nrc != Some(0x78) {
            let tkey = (conn, tester, ecu);
            if self.transfers.get(&tkey) == Some(&seq) {
                if let Some(n) = nrc {
                    // Refused: the transfer never started.
                    self.abort_transfer(tkey, None, Outcome::Negative, n);
                } else if let Some(row) = self.row_mut(seq) {
                    row.open = true;
                    if let Some(t) = row.transfer.as_mut() {
                        t.state = "active";
                        t.max_block_length = crate::uds_decode::max_block_length(uds);
                    }
                }
            }
        }
        self.touch(seq);
    }

    // -------------------------------------------------------------- DG-056

    /// A row message on a transfer row, within the listing cap.
    fn transfer_message(&mut self, seq: u64, m: Message) {
        if let Some(row) = self.row_mut(seq) {
            // Problems and the exit are always listed; blocks up to the cap.
            let block = m.kind == "request" || m.kind == "positive";
            let exit = m.hex.starts_with("37") || m.hex.starts_with("77");
            // Problems and exits are listed past the block cap, but within a
            // hard one: an ECU answering 0x78 forever must not grow the row.
            let listed = row.messages.len();
            if listed < TRANSFER_MAX_MESSAGES
                || ((!block || exit) && listed < TRANSFER_MAX_MESSAGES + TRANSFER_MAX_EXTRA)
            {
                row.messages.push(m);
            } else if let Some(t) = row.transfer.as_mut() {
                t.messages_not_listed += 1;
            }
        }
        self.touch(seq);
    }

    fn transfer_request(
        &mut self,
        conn: u64,
        tester: u16,
        target: u16,
        idx: u64,
        t_ns: u64,
        uds: &[u8],
    ) {
        let Some(&seq) = self.transfers.get(&(conn, tester, target)) else {
            return;
        };
        let cap = if uds[0] == 0x36 {
            BLOCK_HEX_BYTES
        } else {
            MESSAGE_HEX_BYTES
        };
        let m = Message {
            kind: "request",
            t_ns,
            frame_idx: idx,
            source: Some(tester),
            hex: hex(uds, cap),
            len: uds.len(),
        };
        if let Some(t) = self.row_mut(seq).and_then(|r| r.transfer.as_mut()) {
            t.awaiting_ack = true;
            if uds[0] == 0x36 {
                if let Some(&c) = uds.get(1) {
                    t.blocks += 1;
                    let expected = t.last_counter.map_or(0x01, |l| l.wrapping_add(1));
                    let mut count_bytes = true;
                    if t.first_counter.is_none() {
                        t.first_counter = Some(c);
                    } else if c != expected {
                        let kind = if Some(c) == t.last_counter {
                            t.repeats += 1;
                            count_bytes = false;
                            "repeat"
                        } else {
                            t.skips += 1;
                            "skip"
                        };
                        if t.counter_issues.len() < TRANSFER_MAX_ISSUES {
                            t.counter_issues.push(CounterIssue {
                                block: t.blocks,
                                kind,
                                expected,
                                seen: c,
                            });
                        }
                    }
                    if t.last_counter == Some(0xFF) && c == 0x00 {
                        t.wraps += 1;
                    }
                    t.last_counter = Some(c);
                    if count_bytes && t.direction == "download" {
                        t.bytes += (uds.len() - 2) as u64;
                    }
                }
            }
        }
        self.transfer_message(seq, m);
    }

    #[allow(clippy::too_many_arguments)]
    fn transfer_response(
        &mut self,
        conn: u64,
        tester: u16,
        ecu: u16,
        t_ns: u64,
        uds: &[u8],
        nrc: Option<u8>,
        mut m: Message,
    ) {
        let tkey = (conn, tester, ecu);
        let Some(&seq) = self.transfers.get(&tkey) else {
            return;
        };
        let sid = if uds[0] == 0x7f {
            uds[1]
        } else {
            uds[0] - 0x40
        };
        if sid == 0x36 && m.hex.len() > BLOCK_HEX_BYTES * 3 {
            m.hex = hex(uds, BLOCK_HEX_BYTES);
        }
        match nrc {
            Some(0x78) => {
                m.kind = "pending";
                if let Some(row) = self.row_mut(seq) {
                    row.pendings += 1;
                }
                self.transfer_message(seq, m);
            }
            Some(n) => {
                m.kind = "negative";
                self.transfer_message(seq, m);
                self.abort_transfer(tkey, Some(sid), Outcome::Negative, n);
            }
            None => {
                m.kind = "positive";
                if let Some(row) = self.row_mut(seq) {
                    let t0 = row.t_ns;
                    if let Some(t) = row.transfer.as_mut() {
                        if sid == 0x36 && t.direction == "upload" && uds.len() > 2 {
                            t.bytes += (uds.len() - 2) as u64;
                        }
                        let dur = t_ns.saturating_sub(t0);
                        t.duration_ms = Some(ms(dur));
                        t.bytes_per_second = (dur > 0)
                            .then(|| (t.bytes as f64 / (dur as f64 / 1e9) * 10.0).round() / 10.0);
                    }
                }
                self.transfer_message(seq, m);
                if sid == 0x37 {
                    self.end_transfer(tkey, "complete");
                }
            }
        }
    }

    fn abort_transfer(&mut self, tkey: (u64, u16, u16), sid: Option<u8>, how: Outcome, code: u8) {
        if let Some(&seq) = self.transfers.get(&tkey) {
            if let Some(row) = self.row_mut(seq) {
                row.outcome = Some(how);
                row.nrc = Some(code);
                if let Some(t) = row.transfer.as_mut() {
                    t.abort_sid = sid.or(row.sid);
                }
            }
        }
        self.end_transfer(tkey, "aborted");
    }

    /// The transfer is over: its row closes in `state`.
    fn end_transfer(&mut self, tkey: (u64, u16, u16), state: &'static str) {
        let Some(seq) = self.transfers.remove(&tkey) else {
            return;
        };
        if let Some(row) = self.row_mut(seq) {
            row.open = false;
            if let Some(t) = row.transfer.as_mut() {
                t.state = state;
                t.awaiting_ack = false;
                if state == "complete" {
                    t.size_matches = t.memory_size.map(|s| s == t.bytes);
                }
            }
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
            transfer: None,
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
                self.transfers.retain(|_, s| *s != old.seq);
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
