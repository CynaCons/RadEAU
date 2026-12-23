//! Cold-path raw-frame retention and protocol dissection.  The reader only
//! takes the ring lock long enough to append one already-built wire frame.

use std::collections::VecDeque;

use crate::host::State;
use radeau_proto::{
    arp, avtp, can, dhcp, dns, doip, eapol, ethernet, gptp, http, icmp, icmpv6, igmp, ipv4, ipv6,
    lldp, macsec, ntp, sctp, snmp, someip, ssdp, ssh, tcp, tftp, tls, udp, ParseError,
};
use serde::Serialize;

use crate::frame::{Bus, BusKind, GenFrame};

/// Maximum retained frames; byte capacity is enforced independently.
/// CN-004: 60 s of two half-loaded 500 kbit/s CAN buses is about 240,000
/// frames. Ethernet frames reach the byte limit first.
pub const FRAME_RING_CAP: usize = 262_144;
/// Maximum retained raw-wire bytes (96 MiB).
pub const FRAME_RING_BYTES: usize = 96 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameField {
    pub name: String,
    pub value: String,
    pub offset: usize,
    pub len: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameLayer {
    pub protocol: String,
    pub summary: String,
    pub fields: Vec<FrameField>,
}

/// On-demand detail sent to the UI. `bytes` is unseparated uppercase hex.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameDetail {
    pub idx: u64,
    #[serde(rename = "tS")]
    pub t_s: f64,
    /// Captured bytes: the length of `bytes`.
    pub wire_len: usize,
    /// CP-026: length on the wire; above `wire_len` when the capture cut the
    /// frame.
    pub orig_len: usize,
    pub payload_offset: usize,
    pub layers: Vec<FrameLayer>,
    pub bytes: String,
    pub decoded: Option<Vec<radeau_catalog::DecodedSignal>>,
}

#[derive(Debug, Clone)]
pub(crate) struct BufferedFrame {
    pub(crate) idx: u64,
    pub(crate) t_s: f64,
    pub(crate) frame: GenFrame,
    pub(crate) wire: Vec<u8>,
}

/// Session-local FIFO. Frames are assigned continuous indexes by both readers,
/// so the greatest seen index distinguishes an evicted frame from an unknown one
/// without retaining unbounded metadata.
#[derive(Debug)]
pub struct FrameRing {
    frames: VecDeque<BufferedFrame>,
    total_bytes: usize,
    greatest_seen: Option<u64>,
    frame_cap: usize,
    byte_cap: usize,
    pub(crate) session_epoch_ns: Option<u64>,
    /// Absolute timestamp (ns since the Unix epoch, on the source's clock)
    /// of the first frame, i.e. of `t_s = 0` (DG-034, DG-035).
    pub(crate) axis_zero_ns: Option<u64>,
    /// Bumped on every clear: a reader holding frame indexes from an earlier
    /// session sees the change and starts over instead of skipping frames
    /// whose indexes restarted below its cursor.
    generation: u64,
    /// Bumped by [`FrameRing::clear`] only (a new session or a replay
    /// seek), not by AU-023's clear: the DoIP console keeps its rows across
    /// the latter (DG-051).
    session: u64,
}

impl Default for FrameRing {
    fn default() -> Self {
        Self::with_limits(FRAME_RING_CAP, FRAME_RING_BYTES)
    }
}

impl FrameRing {
    fn with_limits(frame_cap: usize, byte_cap: usize) -> Self {
        Self {
            frames: VecDeque::new(),
            total_bytes: 0,
            greatest_seen: None,
            frame_cap,
            byte_cap,
            session_epoch_ns: None,
            axis_zero_ns: None,
            generation: 0,
            session: 0,
        }
    }
    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.session = self.session.wrapping_add(1);
        self.frames.clear();
        self.total_bytes = 0;
        self.greatest_seen = None;
        self.session_epoch_ns = None;
        self.axis_zero_ns = None;
    }

    /// The newest retained frame: its number and time on the trace axis, ns.
    pub(crate) fn last_position(&self) -> Option<(u64, u64)> {
        let frame = &self.frames.back()?.frame;
        Some((frame.idx, (frame.t_s * 1e9).round().max(0.0) as u64))
    }

    /// AU-023: drops the frames but keeps the session's time axis, so frames
    /// captured after the clear keep their place on it.
    pub fn clear_frames(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.frames.clear();
        self.total_bytes = 0;
    }

    pub(crate) fn set_session_epoch_ns(&mut self, epoch: Option<u64>) {
        self.session_epoch_ns = epoch;
    }

    pub(crate) fn snapshot_chunk(&self, offset: usize, count: usize) -> Vec<BufferedFrame> {
        self.frames
            .iter()
            .skip(offset)
            .take(count)
            .cloned()
            .collect()
    }

    pub(crate) fn snapshot_all(&self) -> Vec<BufferedFrame> {
        self.frames.iter().cloned().collect()
    }

    pub(crate) fn len(&self) -> usize {
        self.frames.len()
    }

    /// Index of the newest retained frame (AU-030: a subscription starts there).
    pub(crate) fn last_idx(&self) -> Option<u64> {
        self.frames.back().map(|f| f.idx)
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn session(&self) -> u64 {
        self.session
    }

    /// Visits up to `limit` retained frames with an index greater than
    /// `after` (all retained frames when `None`), oldest first. Returns the
    /// index of the last frame visited. Starts by position — indexes are
    /// contiguous — so a cursor near the head costs nothing to find.
    pub(crate) fn visit_after(
        &self,
        after: Option<u64>,
        limit: usize,
        mut f: impl FnMut(&BufferedFrame),
    ) -> Option<u64> {
        let front = self.frames.front()?.idx;
        let start = match after {
            None => 0,
            Some(a) if a < front => 0,
            Some(a) => {
                let pos = (a - front).saturating_add(1) as usize;
                // Fall back to a search if the contiguity assumption breaks.
                if self
                    .frames
                    .get(pos.wrapping_sub(1))
                    .is_some_and(|fr| fr.idx == a)
                {
                    pos
                } else {
                    self.frames.partition_point(|fr| fr.idx <= a)
                }
            }
        };
        let mut last = None;
        for frame in self.frames.iter().skip(start).take(limit) {
            f(frame);
            last = Some(frame.idx);
        }
        last
    }

    /// Session time of retained frame `idx`.
    pub(crate) fn frame_t_s(&self, idx: u64) -> Option<f64> {
        let front = self.frames.front()?.idx;
        let pos = idx.checked_sub(front)? as usize;
        self.frames
            .get(pos)
            .filter(|f| f.idx == idx)
            .or_else(|| self.frames.iter().find(|f| f.idx == idx))
            .map(|f| f.t_s)
    }

    /// SP-033, SP-034: the retained frames before `idx` that a SOME/IP
    /// message completed at `idx` can span (the last
    /// [`crate::someip_stream::LOOKBACK_S`], bounded), oldest first. Only
    /// the frames that can matter (TP segments, TCP) are returned.
    pub(crate) fn lookback(&self, idx: u64, t_s: f64) -> Vec<&BufferedFrame> {
        let Some(front) = self.frames.front() else {
            return Vec::new();
        };
        let end = idx
            .checked_sub(front.idx)
            .map(|p| p as usize)
            .filter(|&p| self.frames.get(p).is_some_and(|f| f.idx == idx))
            .unwrap_or_else(|| self.frames.partition_point(|f| f.idx < idx));
        let from = t_s - crate::someip_stream::LOOKBACK_S;
        let mut out: Vec<&BufferedFrame> = self
            .frames
            .range(..end)
            .rev()
            .take(crate::someip_stream::LOOKBACK_FRAMES)
            .take_while(|f| f.t_s >= from)
            .filter(|f| crate::someip_stream::SomeIpStreams::wants(&f.frame))
            .collect();
        out.reverse();
        out
    }

    /// Appends a full frame and evicts oldest frames for either hard bound.
    pub fn push(&mut self, frame: GenFrame, wire: Vec<u8>) {
        self.greatest_seen = Some(
            self.greatest_seen
                .map_or(frame.idx, |seen| seen.max(frame.idx)),
        );
        self.total_bytes = self.total_bytes.saturating_add(wire.len());
        self.frames.push_back(BufferedFrame {
            idx: frame.idx,
            t_s: frame.t_s,
            frame,
            wire,
        });
        while self.frames.len() > self.frame_cap || self.total_bytes > self.byte_cap {
            if let Some(evicted) = self.frames.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.wire.len());
            } else {
                break;
            }
        }
    }

    fn decode_retained(
        &self,
        frame: &BufferedFrame,
        catalog: Option<&radeau_catalog::Catalog>,
    ) -> FrameDetail {
        let mut detail = dissect_bus(
            frame.frame.bus,
            frame.idx,
            frame.t_s,
            &frame.wire,
            frame.frame.wire_len as usize,
            catalog,
        );
        if crate::someip_stream::SomeIpStreams::wants(&frame.frame) {
            // SP-033, SP-034: what this frame does to the messages in
            // flight needs the frames before it.
            let prior = self.lookback(frame.idx, frame.t_s);
            crate::someip_stream::annotate(
                &mut detail,
                prior.iter().map(|f| (f.idx, f.t_s, f.wire.as_slice())),
                &frame.wire,
                catalog,
            );
        }
        detail
    }

    pub fn detail(
        &self,
        idx: u64,
        catalog: Option<&radeau_catalog::Catalog>,
    ) -> Result<FrameDetail, String> {
        // Indexes are assigned monotonically and every frame is retained, so
        // a frame's position is its distance from the oldest one — O(1)
        // instead of a scan under the lock the reader shares.
        let by_position = self.frames.front().and_then(|front| {
            let pos = idx.checked_sub(front.idx)? as usize;
            self.frames.get(pos).filter(|frame| frame.idx == idx)
        });
        let found = by_position.or_else(|| self.frames.iter().find(|frame| frame.idx == idx));
        if let Some(frame) = found {
            // PT-012: a decoder fault costs this frame its decode, never
            // the buffer it is in.
            let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.decode_retained(frame, catalog)
            }));
            return Ok(decoded.unwrap_or_else(|_| undecodable(frame)));
        }
        match self.greatest_seen {
            Some(seen) if idx <= seen => Err("frame no longer buffered".into()),
            _ => Err("unknown frame".into()),
        }
    }
}

/// PT-012: what a frame shows when its decoder failed: its bytes.
fn undecodable(frame: &BufferedFrame) -> FrameDetail {
    let layer = FrameLayer {
        protocol: "Not decoded".into(),
        summary: "the decoder failed on this frame; its bytes are below".into(),
        fields: Vec::new(),
    };
    detail(frame.idx, frame.t_s, &frame.wire, 0, vec![layer])
}

fn field(name: &str, value: String, offset: usize, len: usize) -> FrameField {
    FrameField {
        name: name.into(),
        value,
        offset,
        len,
    }
}

fn mac(value: &[u8]) -> String {
    value
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn ip(value: &[u8]) -> String {
    format!("{}.{}.{}.{}", value[0], value[1], value[2], value[3])
}

fn malformed(name: &str, error: ParseError) -> FrameLayer {
    let reason = match error {
        ParseError::Truncated => "truncated",
        ParseError::Malformed => "invalid",
    };
    FrameLayer {
        protocol: name.into(),
        summary: format!("malformed: {reason}"),
        fields: Vec::new(),
    }
}

/// Dissects only successful codec layers. A codec error becomes the final
/// layer; malformed input is therefore still inspectable and never an IPC err.
#[cfg(test)]
pub fn dissect(idx: u64, t_s: f64, wire: &[u8]) -> FrameDetail {
    dissect_with_catalog(idx, t_s, wire, None)
}
#[cfg(test)]
pub fn dissect_with_catalog(
    idx: u64,
    t_s: f64,
    wire: &[u8],
    catalog: Option<&radeau_catalog::Catalog>,
) -> FrameDetail {
    dissect_captured(idx, t_s, wire, wire.len(), catalog)
}

/// CN-001: detail of a frame of any bus. A frame of another bus than
/// Ethernet is one layer: the CAN header fields (CN-013), or LIN bytes.
pub fn dissect_bus(
    bus: Bus,
    idx: u64,
    t_s: f64,
    wire: &[u8],
    orig_len: usize,
    catalog: Option<&radeau_catalog::Catalog>,
) -> FrameDetail {
    if bus.is_ethernet() {
        return dissect_captured(idx, t_s, wire, orig_len, catalog);
    }
    let mut layers = Vec::new();
    let mut payload_offset = 0;
    let mut decoded = None;
    match (bus.kind, can::parse(wire)) {
        (BusKind::Can, Ok(frame)) => {
            payload_offset = can::HEADER_LEN;
            let mut layer = can_layer(bus, &frame);
            // CN-013: the database's name and signals.
            let id = frame.id | if frame.extended { 1 << 31 } else { 0 };
            let known = catalog
                .filter(|_| !frame.error && !frame.remote)
                .and_then(|c| c.message(bus.channel, id));
            if let Some((db, message)) = known {
                layer.summary = format!("{} · {}", message.name, layer.summary);
                layer.fields.push(field(
                    "Message",
                    format!("{} ({})", message.name, db.name),
                    0,
                    4,
                ));
                decoded = Some(radeau_catalog::decode(&message.signals, frame.data));
            }
            layers.push(layer);
        }
        (BusKind::Can, Err(error)) => layers.push(malformed("CAN", error)),
        _ => layers.push(FrameLayer {
            protocol: "LIN".into(),
            summary: format!("channel {} · {} bytes", bus.channel, wire.len()),
            fields: Vec::new(),
        }),
    }
    FrameDetail {
        idx,
        t_s,
        wire_len: wire.len(),
        orig_len: wire.len(),
        payload_offset,
        layers,
        bytes: wire.iter().map(|b| format!("{b:02X}")).collect(),
        decoded,
    }
}

/// CN-013: the header fields and data of a CAN frame.
fn can_layer(bus: Bus, frame: &can::CanFrame) -> FrameLayer {
    let id = if frame.extended {
        format!("0x{:08X} (29-bit)", frame.id)
    } else {
        format!("0x{:03X} (11-bit)", frame.id)
    };
    let kind = if frame.error {
        "Error"
    } else if frame.remote {
        "Remote"
    } else {
        "Data"
    };
    let protocol = if frame.fd { "CAN FD" } else { "CAN" };
    let mut fields = vec![
        field("Channel", bus.channel.to_string(), 0, 0),
        field("Identifier", id.clone(), 0, 4),
        field("Type", kind.into(), 0, 1),
        field("Length", frame.len.to_string(), 4, 1),
    ];
    if frame.fd {
        let yes = |set: bool| if set { "yes" } else { "no" }.to_string();
        fields.push(field("Bit rate switch", yes(frame.brs), 5, 1));
        fields.push(field("Error state indicator", yes(frame.esi), 5, 1));
    }
    if !frame.data.is_empty() {
        let data: Vec<String> = frame.data.iter().map(|b| format!("{b:02X}")).collect();
        fields.push(field(
            "Data",
            data.join(" "),
            can::HEADER_LEN,
            frame.data.len(),
        ));
    }
    FrameLayer {
        protocol: protocol.into(),
        summary: format!("{kind} · {id} · {} bytes", frame.len),
        fields,
    }
}

/// Dissects the captured bytes `wire` of a frame `orig_len` bytes long on
/// the wire (CP-027): a frame cut by the capture is decoded from the bytes it
/// has, and its detail starts with a Frame layer saying how many were
/// captured (TR-021).
pub fn dissect_captured(
    idx: u64,
    t_s: f64,
    wire: &[u8],
    orig_len: usize,
    catalog: Option<&radeau_catalog::Catalog>,
) -> FrameDetail {
    let hints = crate::restbus::decode_hints();
    dissect_cut(idx, t_s, wire, orig_len, catalog, hints.as_deref())
}

/// Dissection with explicit rest-bus decode hints (UdpNm, PDU containers, SecOC).
#[cfg(test)]
pub fn dissect_with_hints(
    idx: u64,
    t_s: f64,
    wire: &[u8],
    catalog: Option<&radeau_catalog::Catalog>,
    hints: Option<&radeau_restbus::DecodeHints>,
) -> FrameDetail {
    dissect_cut(idx, t_s, wire, wire.len(), catalog, hints)
}

/// TR-021: `n of m bytes captured`, the summary of a cut frame's first layer.
pub fn captured_summary(captured: usize, orig_len: usize) -> String {
    format!("{captured} of {orig_len} bytes captured")
}

fn dissect_cut(
    idx: u64,
    t_s: f64,
    wire: &[u8],
    orig_len: usize,
    catalog: Option<&radeau_catalog::Catalog>,
    hints: Option<&radeau_restbus::DecodeHints>,
) -> FrameDetail {
    let orig_len = orig_len.max(wire.len());
    let cut = orig_len > wire.len();
    let mut detail = dissect_layers(idx, t_s, wire, cut, catalog, hints);
    detail.orig_len = orig_len;
    if cut {
        detail.layers.insert(
            0,
            FrameLayer {
                protocol: "Frame".into(),
                summary: captured_summary(wire.len(), orig_len),
                fields: vec![
                    field("Length on the wire", orig_len.to_string(), 0, 0),
                    field("Captured length", wire.len().to_string(), 0, 0),
                    field(
                        "Not captured",
                        format!("{} bytes", orig_len - wire.len()),
                        wire.len(),
                        0,
                    ),
                ],
            },
        );
    }
    detail
}

fn dissect_layers(
    idx: u64,
    t_s: f64,
    wire: &[u8],
    cut: bool,
    catalog: Option<&radeau_catalog::Catalog>,
    hints: Option<&radeau_restbus::DecodeHints>,
) -> FrameDetail {
    let mut layers = Vec::new();
    let mut payload_offset = wire.len();
    let eth = match ethernet::EthernetFrame::parse(wire) {
        Ok(value) => value,
        Err(error) => {
            layers.push(malformed("Ethernet II", error));
            return detail(idx, t_s, wire, payload_offset, layers);
        }
    };
    let mut type_offset = 12usize;
    layers.push(FrameLayer {
        protocol: "Ethernet II".into(),
        summary: format!(
            "{} → {} · EtherType 0x{:04X}",
            mac(&eth.src),
            mac(&eth.dst),
            eth.ethertype
        ),
        fields: vec![
            field("Destination", mac(&eth.dst), 0, 6),
            field("Source", mac(&eth.src), 6, 6),
            field("EtherType", format!("0x{:04X}", eth.ethertype), 12, 2),
        ],
    });
    let mut cursor = 14usize;
    let mut tag_no = 0;
    let mut outer_type = u16::from_be_bytes([wire[12], wire[13]]);
    while matches!(
        outer_type,
        ethernet::ETHERTYPE_VLAN | ethernet::ETHERTYPE_QINQ
    ) && cursor + 4 <= wire.len()
    {
        let tci = u16::from_be_bytes([wire[cursor], wire[cursor + 1]]);
        let inner = u16::from_be_bytes([wire[cursor + 2], wire[cursor + 3]]);
        tag_no += 1;
        layers.push(FrameLayer {
            protocol: "802.1Q".into(),
            summary: format!("VLAN {} · PCP {}", tci & 0x0fff, tci >> 13),
            fields: vec![
                field("PCP", (tci >> 13).to_string(), cursor, 2),
                field("DEI", ((tci >> 12) & 1).to_string(), cursor, 2),
                field("VID", (tci & 0x0fff).to_string(), cursor, 2),
                field("Inner EtherType", format!("0x{inner:04X}"), cursor + 2, 2),
            ],
        });
        type_offset = cursor + 2;
        cursor += 4;
        outer_type = inner;
        if tag_no == 2 {
            break;
        }
    }
    layers[0].fields[2].offset = type_offset;
    let l3_offset = eth.header_len;
    if eth.ethertype == ethernet::ETHERTYPE_GPTP {
        return dissect_gptp(idx, t_s, wire, eth.payload, l3_offset, layers);
    }
    if eth.ethertype == ethernet::ETHERTYPE_ARP {
        match arp::ArpPacket::parse(eth.payload) {
            Ok(p) => layers.push(FrameLayer {
                protocol: "ARP".into(),
                summary: format!(
                    "{} → {} · opcode {}",
                    ip(&p.sender_ip),
                    ip(&p.target_ip),
                    p.opcode
                ),
                fields: vec![
                    field("Opcode", p.opcode.to_string(), l3_offset + 6, 2),
                    field("Sender MAC", mac(&p.sender_mac), l3_offset + 8, 6),
                    field("Sender IP", ip(&p.sender_ip), l3_offset + 14, 4),
                    field("Target MAC", mac(&p.target_mac), l3_offset + 18, 6),
                    field("Target IP", ip(&p.target_ip), l3_offset + 24, 4),
                ],
            }),
            Err(e) => layers.push(malformed("ARP", e)),
        }
        return detail(idx, t_s, wire, l3_offset, layers);
    }
    if matches!(
        eth.ethertype,
        lldp::ETHERTYPE | avtp::ETHERTYPE | macsec::ETHERTYPE | eapol::ETHERTYPE
    ) {
        add_l2_standard(&mut layers, eth.ethertype, eth.payload, l3_offset, cut);
        return detail(idx, t_s, wire, l3_offset, layers);
    }
    if eth.ethertype == ethernet::ETHERTYPE_IPV6 {
        let parsed = if cut {
            ipv6::Ipv6Packet::parse_cut(eth.payload)
        } else {
            ipv6::Ipv6Packet::parse(eth.payload)
        };
        match parsed {
            Ok(p) => {
                let src = std::net::Ipv6Addr::from(p.src).to_string();
                let dst = std::net::Ipv6Addr::from(p.dst).to_string();
                layers.push(FrameLayer {
                    protocol: "IPv6".into(),
                    summary: format!("{src} → {dst} · next header {}", p.next_header),
                    fields: vec![
                        field("Source", src, l3_offset + 8, 16),
                        field("Destination", dst, l3_offset + 24, 16),
                        field("Next header", p.next_header.to_string(), l3_offset + 6, 1),
                        field("Hop limit", p.hop_limit.to_string(), l3_offset + 7, 1),
                    ],
                });
                payload_offset = l3_offset + ipv6::HEADER_LEN;
                match ipv6::walk_extensions(p.next_header, p.payload) {
                    Ok(walk) => {
                        for ext in &walk.headers {
                            add_ipv6_ext(&mut layers, ext, p.payload, payload_offset);
                        }
                        let l4 = payload_offset + walk.payload_offset;
                        if walk
                            .headers
                            .iter()
                            .any(|h| h.fragment.is_some_and(|f| f.offset > 0))
                        {
                            payload_offset = l4;
                        } else {
                            payload_offset = dissect_ip_transport(
                                hints,
                                &mut layers,
                                walk.final_next_header,
                                walk.payload,
                                l4,
                                cut,
                            );
                        }
                    }
                    Err(e) => layers.push(malformed("IPv6 extension header", e)),
                }
            }
            Err(e) => layers.push(malformed("IPv6", e)),
        }
        return detail(idx, t_s, wire, payload_offset, layers);
    }
    if eth.ethertype != ethernet::ETHERTYPE_IPV4 {
        return detail(idx, t_s, wire, l3_offset, layers);
    }
    let ip_parsed = if cut {
        ipv4::Ipv4Packet::parse_cut(eth.payload)
    } else {
        ipv4::Ipv4Packet::parse(eth.payload)
    };
    let ip_packet = match ip_parsed {
        Ok(value) => value,
        Err(error) => {
            layers.push(malformed("IPv4", error));
            return detail(idx, t_s, wire, payload_offset, layers);
        }
    };
    let ihl = ((eth.payload[0] & 0x0f) as usize) * 4;
    layers.push(FrameLayer {
        protocol: "IPv4".into(),
        summary: format!(
            "{} → {} · protocol {}",
            ip(&ip_packet.src),
            ip(&ip_packet.dst),
            ip_packet.protocol
        ),
        fields: vec![
            field("Source", ip(&ip_packet.src), l3_offset + 12, 4),
            field("Destination", ip(&ip_packet.dst), l3_offset + 16, 4),
            field("TTL", ip_packet.ttl.to_string(), l3_offset + 8, 1),
            field("Protocol", ip_packet.protocol.to_string(), l3_offset + 9, 1),
        ],
    });
    let l4_offset = l3_offset + ihl;
    if ip_packet.protocol == ipv4::PROTOCOL_TCP {
        let mut decoded = None;
        match tcp::TcpSegment::parse(ip_packet.payload) {
            Ok(s) => {
                let names = [
                    (0x100, "NS"),
                    (0x80, "CWR"),
                    (0x40, "ECE"),
                    (0x20, "URG"),
                    (0x10, "ACK"),
                    (8, "PSH"),
                    (4, "RST"),
                    (2, "SYN"),
                    (1, "FIN"),
                ]
                .into_iter()
                .filter_map(|(b, n)| (s.flags & b != 0).then_some(n))
                .collect::<Vec<_>>()
                .join(" ");
                layers.push(FrameLayer {
                    protocol: "TCP".into(),
                    summary: format!("{} → {} · {names}", s.src_port, s.dst_port),
                    fields: vec![
                        field("Source port", s.src_port.to_string(), l4_offset, 2),
                        field("Destination port", s.dst_port.to_string(), l4_offset + 2, 2),
                        field("Sequence", s.seq.to_string(), l4_offset + 4, 4),
                        field("Acknowledgment", s.ack.to_string(), l4_offset + 8, 4),
                        field("Flags", names, l4_offset + 12, 2),
                        field("Window", s.window.to_string(), l4_offset + 14, 2),
                        field(
                            "Payload length",
                            // CP-027: the declared length, also when cut.
                            usize::from(u16::from_be_bytes([eth.payload[2], eth.payload[3]]))
                                .saturating_sub(ihl + s.data_offset as usize * 4)
                                .to_string(),
                            l4_offset + s.data_offset as usize * 4,
                            0,
                        ),
                    ],
                });
                payload_offset = l4_offset + s.data_offset as usize * 4;
                if s.src_port == doip::DOIP_PORT || s.dst_port == doip::DOIP_PORT {
                    payload_offset = dissect_doip_tcp(&mut layers, s.payload, payload_offset);
                } else if !s.payload.is_empty()
                    && !add_tcp_application(
                        &mut layers,
                        s.src_port,
                        s.dst_port,
                        s.payload,
                        payload_offset,
                    )
                {
                    match dissect_someip_tcp(&mut layers, s.payload, payload_offset, catalog) {
                        Some(found) => decoded = found,
                        None => data_layer(&mut layers, s.payload.len()),
                    }
                }
            }
            Err(e) => layers.push(malformed("TCP", e)),
        }
        return detail_with_decoded(idx, t_s, wire, payload_offset, layers, decoded);
    }
    if ip_packet.protocol == ipv4::PROTOCOL_ICMP {
        add_icmp(&mut layers, ip_packet.payload, l4_offset, "ICMP");
        return detail(
            idx,
            t_s,
            wire,
            (l4_offset + icmp::HEADER_LEN).min(wire.len()),
            layers,
        );
    }
    if ip_packet.protocol == 2 {
        add_igmp(&mut layers, ip_packet.payload, l4_offset);
        return detail(idx, t_s, wire, l4_offset, layers);
    }
    if ip_packet.protocol == 132 {
        add_sctp(&mut layers, ip_packet.payload, l4_offset);
        return detail(
            idx,
            t_s,
            wire,
            l4_offset + sctp::HEADER_LEN.min(ip_packet.payload.len()),
            layers,
        );
    }
    if ip_packet.protocol != ipv4::PROTOCOL_UDP {
        return detail(idx, t_s, wire, l4_offset, layers);
    }
    let udp_offset = l4_offset;
    let datagram = match crate::classify::parse_udp(ip_packet.payload, cut) {
        Ok(value) => value,
        Err(error) => {
            layers.push(malformed("UDP", error));
            return detail(idx, t_s, wire, payload_offset, layers);
        }
    };
    layers.push(FrameLayer {
        protocol: "UDP".into(),
        summary: format!(
            "{} → {} · length {}",
            datagram.src_port,
            datagram.dst_port,
            udp_length(ip_packet.payload)
        ),
        fields: vec![
            field("Source port", datagram.src_port.to_string(), udp_offset, 2),
            field(
                "Destination port",
                datagram.dst_port.to_string(),
                udp_offset + 2,
                2,
            ),
            field(
                "Length",
                udp_length(ip_packet.payload).to_string(),
                udp_offset + 4,
                2,
            ),
        ],
    });
    let someip_offset = udp_offset + udp::HEADER_LEN;
    if datagram.src_port == doip::DOIP_PORT || datagram.dst_port == doip::DOIP_PORT {
        match doip::parse_header(datagram.payload) {
            Ok((header, body)) => {
                payload_offset = someip_offset + doip::HEADER_LEN;
                add_doip_message(&mut layers, header, body, someip_offset, 1);
            }
            Err(ParseError::Malformed)
                if datagram.payload.len() >= 2 && datagram.payload[1] != !datagram.payload[0] =>
            {
                layers.push(FrameLayer {
                    protocol: "DoIP".into(),
                    summary: "malformed: inverse version mismatch".into(),
                    fields: vec![
                        doip_field(
                            "Version",
                            format!("0x{:02X}", datagram.payload[0]),
                            someip_offset,
                            1,
                        ),
                        doip_field(
                            "Inverse version",
                            format!("0x{:02X}", datagram.payload[1]),
                            someip_offset + 1,
                            1,
                        ),
                    ],
                });
            }
            Err(ParseError::Truncated) => {
                if let Ok(header) = doip::parse_header_prefix(datagram.payload) {
                    add_partial_doip(&mut layers, header, someip_offset, "body truncated");
                    payload_offset = someip_offset + doip::HEADER_LEN;
                } else {
                    layers.push(malformed("DoIP", ParseError::Truncated));
                }
            }
            Err(ParseError::Malformed) if datagram.payload.len() >= doip::HEADER_LEN => {
                let header = doip::DoipHeader {
                    version: datagram.payload[0],
                    inverse_version: datagram.payload[1],
                    payload_type: u16::from_be_bytes([datagram.payload[2], datagram.payload[3]]),
                    payload_length: u32::from_be_bytes(
                        datagram.payload[4..8].try_into().expect("fixed header"),
                    ),
                };
                add_partial_doip(&mut layers, header, someip_offset, "body truncated");
                payload_offset = someip_offset + doip::HEADER_LEN;
            }
            Err(error) => layers.push(malformed("DoIP", error)),
        }
        return detail(idx, t_s, wire, payload_offset, layers);
    }
    if crate::dissect_auto::udp_autosar(
        &mut layers,
        hints,
        datagram.src_port,
        datagram.dst_port,
        datagram.payload,
        someip_offset,
    ) {
        return detail(idx, t_s, wire, someip_offset, layers);
    }
    if !crate::classify::someip_plausible_cut(datagram.payload, cut) {
        if add_udp_application(
            &mut layers,
            datagram.src_port,
            datagram.dst_port,
            datagram.payload,
            someip_offset,
        ) {
            return detail(idx, t_s, wire, someip_offset, layers);
        }
        layers.push(FrameLayer {
            protocol: "Data".into(),
            summary: format!("{} bytes", datagram.payload.len()),
            fields: vec![],
        });
        return detail(idx, t_s, wire, someip_offset, layers);
    }
    let (header, payload) = someip::parse_cut(datagram.payload).expect("plausibility checked");
    payload_offset = someip_offset + someip::HEADER_LEN;
    add_someip_layer(&mut layers, &header, someip_offset, 1);
    let whole = someip_body(&mut layers, hints, &header, payload, payload_offset);
    // SP-033: a TP segment's signals decode from the reassembled message.
    let decoded = catalog
        .filter(|_| whole)
        .and_then(|c| c.event(header.service_id, header.method_id))
        .map(|event| radeau_catalog::decode(&event.signals, payload));
    let first_len = 8usize.saturating_add(header.length as usize);
    let mut remaining = datagram.payload.get(first_len..).unwrap_or_default();
    let mut offset = someip_offset + first_len;
    let mut number = 2;
    while crate::classify::someip_plausible_cut(remaining, cut) {
        let (next, _) = someip::parse_cut(remaining).expect("plausibility checked");
        add_someip_layer(&mut layers, &next, offset, number);
        let size = 8usize.saturating_add(next.length as usize);
        remaining = remaining.get(size..).unwrap_or_default();
        offset += size;
        number += 1;
    }
    detail_with_decoded(idx, t_s, wire, payload_offset, layers, decoded)
}

const HEX_DIGITS: &[u8; 16] = b"0123456789ABCDEF";

fn push_hex_byte(out: &mut String, byte: u8) {
    out.push(char::from(HEX_DIGITS[usize::from(byte >> 4)]));
    out.push(char::from(HEX_DIGITS[usize::from(byte & 0x0f)]));
}

/// Space-separated uppercase hex, one allocation.
fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for (i, &byte) in bytes.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        push_hex_byte(&mut out, byte);
    }
    out
}

/// Unseparated uppercase hex (the `FrameDetail::bytes` wire form), one allocation.
fn hex_compact(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        push_hex_byte(&mut out, byte);
    }
    out
}

fn doip_field(name: &str, value: impl Into<String>, offset: usize, len: usize) -> FrameField {
    field(name, value.into(), offset, len)
}

fn doip_header_fields(header: doip::DoipHeader, offset: usize) -> Vec<FrameField> {
    vec![
        doip_field("Version", format!("0x{:02X}", header.version), offset, 1),
        doip_field(
            "Inverse version",
            format!("0x{:02X}", header.inverse_version),
            offset + 1,
            1,
        ),
        doip_field(
            "Payload type",
            format!(
                "0x{:04X} · {}",
                header.payload_type,
                doip::type_name(header.payload_type)
            ),
            offset + 2,
            2,
        ),
        doip_field(
            "Payload length",
            header.payload_length.to_string(),
            offset + 4,
            4,
        ),
    ]
}

fn add_partial_doip(
    layers: &mut Vec<FrameLayer>,
    header: doip::DoipHeader,
    offset: usize,
    summary: &str,
) {
    layers.push(FrameLayer {
        protocol: "DoIP".into(),
        summary: summary.into(),
        fields: doip_header_fields(header, offset),
    });
}

fn add_doip_message(
    layers: &mut Vec<FrameLayer>,
    header: doip::DoipHeader,
    body: &[u8],
    offset: usize,
    number: usize,
) {
    let body_offset = offset + doip::HEADER_LEN;
    let mut fields = doip_header_fields(header, offset);
    match doip::parse_payload(header, body) {
        Ok(payload) => {
            add_doip_payload_fields(&mut fields, &payload, body, body_offset, body.len())
        }
        Err(error) => fields.push(doip_field(
            "Payload",
            format!(
                "malformed: {}",
                if error == ParseError::Truncated {
                    "truncated"
                } else {
                    "invalid"
                }
            ),
            body_offset,
            body.len(),
        )),
    }
    layers.push(FrameLayer {
        protocol: if number == 1 {
            "DoIP".into()
        } else {
            format!("DoIP ({number})")
        },
        summary: format!(
            "{} · {} bytes",
            doip::type_name(header.payload_type),
            header.payload_length
        ),
        fields,
    });
    if let Ok(doip::DoipPayload::Diagnostic {
        uds,
        source_address,
        target_address,
    }) = doip::parse_payload(header, body)
    {
        // The ECU is the answer's source and the request's target.
        let response = uds.first().is_some_and(|&s| s == 0x7f || s & 0x40 != 0);
        let ecu = if response {
            source_address
        } else {
            target_address
        };
        add_uds_layer(layers, uds, body_offset + 4, Some(ecu));
    }
}

fn add_doip_payload_fields(
    fields: &mut Vec<FrameField>,
    payload: &doip::DoipPayload<'_>,
    body: &[u8],
    o: usize,
    body_len: usize,
) {
    use doip::DoipPayload::*;
    let addr = |v| format!("0x{v:04X}");
    match payload {
        HeaderNack { code } => fields.push(doip_field("NACK code", format!("0x{code:02X}"), o, 1)),
        VehicleIdRequest | AliveCheckRequest | EntityStatusRequest | PowerModeRequest => {}
        VehicleIdRequestEid { eid } => fields.push(doip_field("EID", hex(eid), o, 6)),
        VehicleIdRequestVin { vin } => {
            fields.push(doip_field("VIN", String::from_utf8_lossy(vin), o, 17))
        }
        VehicleAnnouncement {
            vin,
            logical_address,
            eid,
            gid,
            further_action,
            sync_status,
        } => {
            fields.extend([
                doip_field("VIN", String::from_utf8_lossy(vin), o, 17),
                doip_field("Logical address", addr(*logical_address), o + 17, 2),
                doip_field("EID", hex(eid), o + 19, 6),
                doip_field("GID", hex(gid), o + 25, 6),
                doip_field(
                    "Further action",
                    format!("0x{further_action:02X}"),
                    o + 31,
                    1,
                ),
            ]);
            if let Some(status) = sync_status {
                fields.push(doip_field(
                    "VIN/GID sync status",
                    format!("0x{status:02X}"),
                    o + 32,
                    1,
                ));
            }
        }
        RoutingActivationRequest {
            source_address,
            activation_type,
            oem,
        } => {
            fields.extend([
                doip_field("Source address", addr(*source_address), o, 2),
                doip_field(
                    "Activation type",
                    format!("0x{activation_type:02X}"),
                    o + 2,
                    1,
                ),
                doip_field(
                    "Reserved",
                    format!(
                        "0x{:08X}",
                        u32::from_be_bytes(body[3..7].try_into().expect("validated payload"))
                    ),
                    o + 3,
                    4,
                ),
            ]);
            if let Some(value) = oem {
                fields.push(doip_field("OEM", format!("0x{value:08X}"), o + 7, 4));
            }
        }
        RoutingActivationResponse {
            tester_address,
            entity_address,
            response_code,
            oem,
        } => {
            fields.extend([
                doip_field("Tester address", addr(*tester_address), o, 2),
                doip_field("Entity address", addr(*entity_address), o + 2, 2),
                doip_field("Response code", format!("0x{response_code:02X}"), o + 4, 1),
                doip_field(
                    "Reserved",
                    format!(
                        "0x{:08X}",
                        u32::from_be_bytes(body[5..9].try_into().expect("validated payload"))
                    ),
                    o + 5,
                    4,
                ),
            ]);
            if let Some(value) = oem {
                fields.push(doip_field("OEM", format!("0x{value:08X}"), o + 9, 4));
            }
        }
        AliveCheckResponse { source_address } => {
            fields.push(doip_field("Source address", addr(*source_address), o, 2))
        }
        EntityStatusResponse {
            node_type,
            max_open_sockets,
            open_sockets,
            max_data_size,
        } => {
            fields.extend([
                doip_field("Node type", format!("0x{node_type:02X}"), o, 1),
                doip_field(
                    "Maximum open sockets",
                    max_open_sockets.to_string(),
                    o + 1,
                    1,
                ),
                doip_field("Open sockets", open_sockets.to_string(), o + 2, 1),
            ]);
            if let Some(value) = max_data_size {
                fields.push(doip_field("Maximum data size", value.to_string(), o + 3, 4));
            }
        }
        PowerModeResponse { mode } => {
            fields.push(doip_field("Power mode", format!("0x{mode:02X}"), o, 1))
        }
        Diagnostic {
            source_address,
            target_address,
            uds,
        } => fields.extend([
            doip_field("Source address", addr(*source_address), o, 2),
            doip_field("Target address", addr(*target_address), o + 2, 2),
            doip_field("UDS", hex(uds), o + 4, uds.len()),
        ]),
        DiagnosticAck {
            source_address,
            target_address,
            code,
            previous,
        }
        | DiagnosticNack {
            source_address,
            target_address,
            code,
            previous,
        } => fields.extend([
            doip_field("Source address", addr(*source_address), o, 2),
            doip_field("Target address", addr(*target_address), o + 2, 2),
            doip_field("Code", format!("0x{code:02X}"), o + 4, 1),
            doip_field("Previous message", hex(previous), o + 5, previous.len()),
        ]),
        Unknown { body, .. } => fields.push(doip_field("Payload", hex(body), o, body_len)),
    }
}

/// DG-055, DG-057: the UDS layer, decoded with the loaded diagnostic
/// database when there is one (`ecu`: the ECU's address on the message).
fn add_uds_layer(layers: &mut Vec<FrameLayer>, uds: &[u8], offset: usize, ecu: Option<u16>) {
    let db = crate::uds_decode::active_db();
    let d = crate::uds_decode::decode(
        uds,
        &crate::uds_decode::Ctx {
            db: db.as_deref(),
            ecu,
            request: None,
        },
    );
    let summary = if d.detail.is_empty() {
        d.summary
    } else {
        format!("{} · {}", d.summary, d.detail)
    };
    layers.push(FrameLayer {
        protocol: "UDS".into(),
        summary,
        fields: d
            .fields
            .into_iter()
            .map(|f| doip_field(&f.name, f.value, offset + f.offset, f.len))
            .collect(),
    });
}

fn dissect_doip_tcp(layers: &mut Vec<FrameLayer>, payload: &[u8], offset: usize) -> usize {
    let mut remaining = payload;
    let mut current = offset;
    let mut number = 1;
    let mut parsed_any = false;
    while !remaining.is_empty() {
        match doip::parse_header_prefix(remaining) {
            Ok(header) if doip::ty_code(header.payload_type) != 255 => {
                let message_len = doip::HEADER_LEN + header.payload_length as usize;
                if remaining.len() < message_len {
                    add_partial_doip(layers, header, current, "continues in next segment");
                    parsed_any = true;
                    break;
                }
                let body = &remaining[doip::HEADER_LEN..message_len];
                add_doip_message(layers, header, body, current, number);
                parsed_any = true;
                remaining = &remaining[message_len..];
                current += message_len;
                number += 1;
            }
            Err(ParseError::Truncated) if parsed_any => {
                layers.push(FrameLayer {
                    protocol: "DoIP".into(),
                    summary: "continues in next segment".into(),
                    fields: vec![],
                });
                break;
            }
            _ => {
                layers.push(FrameLayer {
                    protocol: "TCP payload (mid-stream)".into(),
                    summary: format!("TCP payload (mid-stream) · {} bytes", remaining.len()),
                    fields: vec![],
                });
                break;
            }
        }
    }
    if parsed_any {
        offset + doip::HEADER_LEN
    } else {
        offset
    }
}

fn add_someip_layer(
    layers: &mut Vec<FrameLayer>,
    h: &someip::SomeIpHeader,
    offset: usize,
    number: usize,
) {
    layers.push(FrameLayer {
        protocol: if number == 1 {
            "SOME/IP".into()
        } else {
            format!("SOME/IP ({number})")
        },
        summary: format!(
            "0x{:04X}:0x{:04X} · session 0x{:04X}{}",
            h.service_id,
            h.method_id,
            h.session_id,
            if someip::type_mismatch(h) {
                " · ⚑ type/method-id mismatch"
            } else {
                ""
            }
        ),
        fields: {
            let mut fields = crate::dissect_auto::someip_fields(h, offset);
            // SP-020: flagged, never dropped.
            if someip::type_mismatch(h) {
                fields.push(field(
                    "⚑ Mismatch",
                    if h.method_id & 0x8000 == 0 {
                        "event type, but the method id lacks the event bit (0x8000)".into()
                    } else {
                        "request type, but the method id has the event bit (0x8000)".into()
                    },
                    offset + 2,
                    2,
                ));
            }
            fields
        },
    });
}

/// The layers after a SOME/IP header: SD, a TP segment's header (SP-033),
/// or SecOC. False when the payload is a TP segment, not the whole message.
fn someip_body(
    layers: &mut Vec<FrameLayer>,
    hints: Option<&radeau_restbus::DecodeHints>,
    h: &someip::SomeIpHeader,
    payload: &[u8],
    offset: usize,
) -> bool {
    if h.service_id == someip::SD_SERVICE_ID && h.method_id == someip::SD_METHOD_ID {
        layers.push(crate::dissect_auto::sd_layer(payload, offset));
        return true;
    }
    if someip::is_tp(h.message_type) {
        match someip::parse_tp(payload) {
            Ok((tp, data)) => layers.push(FrameLayer {
                protocol: "SOME/IP-TP".into(),
                summary: format!(
                    "offset {} · {} · {} bytes",
                    tp.offset,
                    if tp.more {
                        "more segments follow"
                    } else {
                        "last segment"
                    },
                    data.len()
                ),
                fields: vec![
                    field(
                        "Offset",
                        format!("{} ({} × 16)", tp.offset, tp.offset / 16),
                        offset,
                        4,
                    ),
                    field(
                        "More segments",
                        if tp.more { "1" } else { "0" }.into(),
                        offset + 3,
                        1,
                    ),
                    field(
                        "Segment data",
                        format!("{} bytes", data.len()),
                        offset + someip::TP_HEADER_LEN,
                        data.len(),
                    ),
                ],
            }),
            Err(e) => layers.push(malformed("SOME/IP-TP", e)),
        }
        return false;
    }
    crate::dissect_auto::someip_secoc(layers, hints, h, payload, offset);
    true
}

/// SP-034: the SOME/IP messages of a TCP segment that starts on a message
/// boundary: magic cookies named, a message that goes on in the next
/// segment marked. `None` when the segment does not start on a message.
/// The decoded signals are the first whole message's.
fn dissect_someip_tcp(
    layers: &mut Vec<FrameLayer>,
    payload: &[u8],
    offset: usize,
    catalog: Option<&radeau_catalog::Catalog>,
) -> Option<Option<Vec<radeau_catalog::DecodedSignal>>> {
    crate::someip_stream::tcp_first_message(payload)?;
    let mut decoded = None;
    let mut pos = 0usize;
    let mut number = 1;
    while let Some(total) = crate::someip_stream::someip_message_len(&payload[pos..]) {
        let (h, p) = someip::parse_cut(&payload[pos..]).expect("framing checked the header");
        if someip::is_magic_cookie(&h) {
            layers.push(FrameLayer {
                protocol: "SOME/IP magic cookie".into(),
                summary: format!(
                    "{} · skipped",
                    if h.method_id == 0 {
                        "client → server"
                    } else {
                        "server → client"
                    }
                ),
                fields: crate::dissect_auto::someip_fields(&h, offset + pos),
            });
        } else {
            add_someip_layer(layers, &h, offset + pos, number);
            number += 1;
            if pos + total > payload.len() {
                let last = layers.last_mut().expect("just pushed");
                last.summary.push_str(&format!(
                    " · {} of {} bytes here, continues in the next segment",
                    payload.len() - pos,
                    total
                ));
                break;
            }
            if decoded.is_none() {
                decoded = catalog
                    .and_then(|c| c.event(h.service_id, h.method_id))
                    .map(|event| radeau_catalog::decode(&event.signals, p));
            }
        }
        pos += total;
        if pos >= payload.len() {
            break;
        }
    }
    if pos < payload.len() && crate::someip_stream::someip_message_len(&payload[pos..]).is_none() {
        data_layer(layers, payload.len() - pos);
    }
    Some(decoded)
}
fn add_icmp(layers: &mut Vec<FrameLayer>, bytes: &[u8], offset: usize, name: &str) {
    match icmp::IcmpPacket::parse(bytes) {
        Ok(p) => layers.push(FrameLayer {
            protocol: name.into(),
            summary: format!("type {} · code {}", p.icmp_type, p.code),
            fields: vec![
                field("Type", p.icmp_type.to_string(), offset, 1),
                field("Code", p.code.to_string(), offset + 1, 1),
            ],
        }),
        Err(e) => layers.push(malformed(name, e)),
    }
}

fn data_layer(layers: &mut Vec<FrameLayer>, len: usize) {
    layers.push(FrameLayer {
        protocol: "Data".into(),
        summary: format!("{len} bytes"),
        fields: vec![],
    });
}

fn add_ipv6_ext(layers: &mut Vec<FrameLayer>, ext: &ipv6::Ipv6Ext, bytes: &[u8], base: usize) {
    let title = match ext.kind {
        0 => "IPv6 Hop-by-Hop Options",
        43 => "IPv6 Routing",
        44 => "IPv6 Fragment",
        60 => "IPv6 Destination Options",
        51 => "IPv6 AH",
        50 => "IPv6 ESP",
        _ => "IPv6 Extension",
    };
    let mut fields = vec![field(
        "Next header",
        bytes.get(ext.offset).copied().unwrap_or(0).to_string(),
        base + ext.offset,
        1,
    )];
    let summary = if let Some(f) = ext.fragment {
        fields.push(field(
            "Fragment offset",
            f.offset.to_string(),
            base + ext.offset + 2,
            2,
        ));
        fields.push(field(
            "More fragments",
            f.more.to_string(),
            base + ext.offset + 2,
            2,
        ));
        fields.push(field(
            "Identification",
            format!("0x{:08X}", f.id),
            base + ext.offset + 4,
            4,
        ));
        format!("offset {} · more {}", f.offset, f.more)
    } else {
        format!("{} bytes", ext.len)
    };
    layers.push(FrameLayer {
        protocol: title.into(),
        summary,
        fields,
    });
}

/// The UDP Length field as declared (the datagram may be cut by the capture);
/// `bytes` starts at the UDP header, which a parsed datagram guarantees.
fn udp_length(bytes: &[u8]) -> usize {
    usize::from(u16::from_be_bytes([bytes[4], bytes[5]]))
}

#[allow(clippy::too_many_arguments)]
fn dissect_ip_transport(
    hints: Option<&radeau_restbus::DecodeHints>,
    layers: &mut Vec<FrameLayer>,
    protocol: u8,
    bytes: &[u8],
    offset: usize,
    cut: bool,
) -> usize {
    // SP-015: IPv6 and IPv4 transport dissection converge here after extension/header parsing.
    match protocol {
        58 => {
            add_icmpv6(layers, bytes, offset);
            offset + icmpv6::HEADER_LEN.min(bytes.len())
        }
        2 => {
            add_igmp(layers, bytes, offset);
            offset
        }
        132 => {
            add_sctp(layers, bytes, offset);
            offset + sctp::HEADER_LEN.min(bytes.len())
        }
        51 => {
            let fields = if bytes.len() >= 2 {
                vec![
                    field(
                        "Next header",
                        ipv6::next_header_name(bytes[0]).into(),
                        offset,
                        1,
                    ),
                    field("Payload length", bytes[1].to_string(), offset + 1, 1),
                ]
            } else {
                vec![]
            };
            layers.push(FrameLayer {
                protocol: "IPv6 Authentication Header".into(),
                summary: format!("AH · {} bytes", bytes.len()),
                fields,
            });
            offset
        }
        50 => {
            layers.push(FrameLayer {
                protocol: "IPv6 ESP".into(),
                summary: format!("encrypted · {} bytes", bytes.len()),
                fields: vec![],
            });
            offset
        }
        17 => match crate::classify::parse_udp(bytes, cut) {
            Ok(u) => {
                layers.push(FrameLayer {
                    protocol: "UDP".into(),
                    summary: format!(
                        "{} → {} · length {}",
                        u.src_port,
                        u.dst_port,
                        udp_length(bytes)
                    ),
                    fields: vec![
                        field("Source port", u.src_port.to_string(), offset, 2),
                        field("Destination port", u.dst_port.to_string(), offset + 2, 2),
                        field("Length", udp_length(bytes).to_string(), offset + 4, 2),
                    ],
                });
                let app = offset + udp::HEADER_LEN;
                if u.src_port == doip::DOIP_PORT || u.dst_port == doip::DOIP_PORT {
                    if let Ok((h, b)) = doip::parse_header(u.payload) {
                        add_doip_message(layers, h, b, app, 1);
                        return app + doip::HEADER_LEN;
                    }
                }
                if crate::dissect_auto::udp_autosar(
                    layers, hints, u.src_port, u.dst_port, u.payload, app,
                ) {
                    return app;
                }
                if crate::classify::someip_plausible_cut(u.payload, cut) {
                    let (h, p) = someip::parse_cut(u.payload).expect("plausible");
                    add_someip_layer(layers, &h, app, 1);
                    let body = app + someip::HEADER_LEN;
                    someip_body(layers, hints, &h, p, body);
                    return body;
                }
                if !add_udp_application(layers, u.src_port, u.dst_port, u.payload, app) {
                    data_layer(layers, u.payload.len());
                }
                app
            }
            Err(e) => {
                layers.push(malformed("UDP", e));
                offset
            }
        },
        6 => match tcp::TcpSegment::parse(bytes) {
            Ok(t) => {
                let app = offset + t.data_offset as usize * 4;
                layers.push(FrameLayer {
                    protocol: "TCP".into(),
                    summary: format!("{} → {}", t.src_port, t.dst_port),
                    fields: vec![
                        field("Source port", t.src_port.to_string(), offset, 2),
                        field("Destination port", t.dst_port.to_string(), offset + 2, 2),
                        field("Payload length", t.payload.len().to_string(), app, 0),
                    ],
                });
                if t.src_port == doip::DOIP_PORT || t.dst_port == doip::DOIP_PORT {
                    dissect_doip_tcp(layers, t.payload, app)
                } else {
                    if !t.payload.is_empty()
                        && !add_tcp_application(layers, t.src_port, t.dst_port, t.payload, app)
                        && dissect_someip_tcp(layers, t.payload, app, None).is_none()
                    {
                        data_layer(layers, t.payload.len());
                    }
                    app
                }
            }
            Err(e) => {
                layers.push(malformed("TCP", e));
                offset
            }
        },
        _ => {
            if !bytes.is_empty() {
                data_layer(layers, bytes.len());
            }
            offset
        }
    }
}

fn add_icmpv6(layers: &mut Vec<FrameLayer>, bytes: &[u8], offset: usize) {
    let Ok(p) = icmpv6::Icmpv6Message::parse(bytes) else {
        layers.push(malformed("ICMPv6", ParseError::Truncated));
        return;
    };
    let mut fields = vec![
        field(
            "Type",
            format!("{} · {}", p.msg_type, icmpv6::type_name(p.msg_type)),
            offset,
            1,
        ),
        field("Code", p.code.to_string(), offset + 1, 1),
        field("Checksum", format!("0x{:04X}", p.checksum), offset + 2, 2),
    ];
    let body = offset + 4;
    let mut opts: Vec<icmpv6::NdpOption<'_>> = vec![];
    let mut options_offset = body;
    match p.msg_type {
        128 | 129 => {
            if let Ok(v) = icmpv6::Echo::parse(p.body) {
                fields.push(field("Identifier", v.identifier.to_string(), body, 2));
                fields.push(field("Sequence", v.sequence.to_string(), body + 2, 2));
            }
        }
        133 => {
            if let Ok(v) = icmpv6::RouterSolicitation::parse(p.body) {
                opts = v.options;
                options_offset = body + 4;
            }
        }
        134 => {
            if let Ok(v) = icmpv6::RouterAdvertisement::parse(p.body) {
                fields.push(field(
                    "Current hop limit",
                    v.cur_hop_limit.to_string(),
                    body,
                    1,
                ));
                fields.push(field(
                    "Flags",
                    format!("M={} O={}", v.managed, v.other),
                    body + 1,
                    1,
                ));
                fields.push(field(
                    "Router lifetime",
                    v.router_lifetime.to_string(),
                    body + 2,
                    2,
                ));
                opts = v.options;
                options_offset = body + 12;
            }
        }
        135 => {
            if let Ok(v) = icmpv6::NeighborSolicitation::parse(p.body) {
                fields.push(field(
                    "Target",
                    std::net::Ipv6Addr::from(v.target).to_string(),
                    body + 4,
                    16,
                ));
                opts = v.options;
                options_offset = body + 20;
            }
        }
        136 => {
            if let Ok(v) = icmpv6::NeighborAdvertisement::parse(p.body) {
                fields.push(field(
                    "Flags",
                    format!("R={} S={} O={}", v.router, v.solicited, v.override_flag),
                    body,
                    4,
                ));
                fields.push(field(
                    "Target",
                    std::net::Ipv6Addr::from(v.target).to_string(),
                    body + 4,
                    16,
                ));
                opts = v.options;
                options_offset = body + 20;
            }
        }
        137 => {
            if let Ok(v) = icmpv6::Redirect::parse(p.body) {
                fields.push(field(
                    "Target",
                    std::net::Ipv6Addr::from(v.target).to_string(),
                    body + 4,
                    16,
                ));
                fields.push(field(
                    "Destination",
                    std::net::Ipv6Addr::from(v.destination).to_string(),
                    body + 20,
                    16,
                ));
                opts = v.options;
                options_offset = body + 36;
            }
        }
        130 => {
            if let Ok(v) = icmpv6::MldQuery::parse(p.body) {
                fields.push(field(
                    "Maximum response delay",
                    v.max_response_delay.to_string(),
                    body,
                    2,
                ));
                fields.push(field(
                    "Multicast address",
                    std::net::Ipv6Addr::from(v.multicast_address).to_string(),
                    body + 4,
                    16,
                ));
            }
        }
        131 | 132 => {
            if let Ok(v) = icmpv6::MldReport::parse(p.body) {
                fields.push(field(
                    "Multicast address",
                    std::net::Ipv6Addr::from(v.multicast_address).to_string(),
                    body + 4,
                    16,
                ));
            }
        }
        _ => {}
    }
    for (n, o) in opts.iter().enumerate() {
        let decoded = match o.kind {
            1 | 2 if o.data.len() >= 6 => mac(&o.data[..6]),
            3 if o.data.len() >= 30 => format!(
                "{}/{} · valid {} s · preferred {} s",
                std::net::Ipv6Addr::from(<[u8; 16]>::try_from(&o.data[14..30]).expect("exact")),
                o.data[0],
                u32::from_be_bytes(o.data[2..6].try_into().expect("exact")),
                u32::from_be_bytes(o.data[6..10].try_into().expect("exact"))
            ),
            5 if o.data.len() >= 6 => {
                u32::from_be_bytes(o.data[2..6].try_into().expect("exact")).to_string()
            }
            _ => hex(o.data),
        };
        fields.push(field(
            &format!("Option {}", n + 1),
            format!("{} · {decoded}", icmpv6::ndp_option_name(o.kind)),
            options_offset + o.offset,
            o.len,
        ));
    }
    layers.push(FrameLayer {
        protocol: "ICMPv6".into(),
        summary: format!("{} · code {}", icmpv6::type_name(p.msg_type), p.code),
        fields,
    });
}

fn add_igmp(layers: &mut Vec<FrameLayer>, bytes: &[u8], offset: usize) {
    match igmp::IgmpMessage::parse(bytes) {
        Ok(p) => {
            let mut f = vec![
                field(
                    "Type",
                    format!("0x{:02X} · {}", p.msg_type, igmp::type_name(p.msg_type)),
                    offset,
                    1,
                ),
                field(
                    "Maximum response time",
                    p.max_response_code.to_string(),
                    offset + 1,
                    1,
                ),
                field("Group address", ip(&p.group_address), offset + 4, 4),
            ];
            // IGMPv3 group records start after the 8-byte report header; each
            // is 8 + 4·sources + auxiliary bytes long (RFC 3376 §4.2).
            let mut record_offset = offset + 8;
            for (n, r) in p.records.iter().enumerate() {
                let record_len = 8 + 4 * r.sources.len() + r.auxiliary_data.len();
                f.push(field(
                    &format!("Group record {}", n + 1),
                    format!(
                        "type {} · {} · {} sources",
                        r.record_type,
                        ip(&r.multicast_address),
                        r.sources.len()
                    ),
                    record_offset,
                    record_len,
                ));
                record_offset += record_len;
            }
            layers.push(FrameLayer {
                protocol: "IGMP".into(),
                summary: igmp::type_name(p.msg_type).into(),
                fields: f,
            })
        }
        Err(e) => layers.push(malformed("IGMP", e)),
    }
}
fn add_sctp(layers: &mut Vec<FrameLayer>, bytes: &[u8], offset: usize) {
    match sctp::SctpPacket::parse(bytes) {
        Ok(p) => {
            let mut f = vec![
                field("Source port", p.source_port.to_string(), offset, 2),
                field(
                    "Destination port",
                    p.destination_port.to_string(),
                    offset + 2,
                    2,
                ),
                field(
                    "Verification tag",
                    format!("0x{:08X}", p.verification_tag),
                    offset + 4,
                    4,
                ),
                field("Checksum", format!("0x{:08X}", p.checksum), offset + 8, 4),
            ];
            for (n, c) in p.chunks.iter().enumerate() {
                let mut v = format!(
                    "{} · flags 0x{:02X} · length {}",
                    sctp::chunk_name(c.chunk_type),
                    c.flags,
                    c.length
                );
                if let Some(d) = c.data {
                    v.push_str(&format!(
                        " · TSN {} stream {} PPID {}",
                        d.tsn, d.stream_identifier, d.payload_protocol_identifier
                    ));
                }
                f.push(field(
                    &format!("Chunk {}", n + 1),
                    v,
                    offset + c.offset,
                    c.length as usize,
                ));
            }
            layers.push(FrameLayer {
                protocol: "SCTP".into(),
                summary: p
                    .chunks
                    .first()
                    .map_or("no chunks", |c| sctp::chunk_name(c.chunk_type))
                    .into(),
                fields: f,
            })
        }
        Err(e) => layers.push(malformed("SCTP", e)),
    }
}

fn port(src: u16, dst: u16, p: u16) -> bool {
    src == p || dst == p
}
fn add_udp_application(
    layers: &mut Vec<FrameLayer>,
    src: u16,
    dst: u16,
    b: &[u8],
    o: usize,
) -> bool {
    // SP-016: UDP application dissectors are bounded and format-checked before labelling.
    if port(src, dst, 67) || port(src, dst, 68) {
        if let Ok(p) = dhcp::parse(b) {
            let mut f = vec![
                field("Op", p.op.to_string(), o, 1),
                field("Transaction ID", format!("0x{:08X}", p.xid), o + 4, 4),
                field(
                    "Client MAC",
                    mac(&p.chaddr[..p.hlen.min(16) as usize]),
                    o + 28,
                    usize::from(p.hlen.min(16)),
                ),
                field("Your address", ip(&p.yiaddr), o + 16, 4),
                field("Server address", ip(&p.siaddr), o + 20, 4),
            ];
            for x in p.options {
                f.push(field(
                    &dhcp::option_name(x.code),
                    hex(x.data),
                    o + x.offset,
                    x.data.len() + 2,
                ));
            }
            layers.push(FrameLayer {
                protocol: "DHCP".into(),
                summary: format!(
                    "DHCP {}",
                    dhcp::message_type_name(p.message_type.unwrap_or(0))
                ),
                fields: f,
            });
            return true;
        }
    }
    if port(src, dst, 546) || port(src, dst, 547) {
        if let Ok(p) = dhcp::parse_v6(b) {
            if !(1..=11).contains(&p.msg_type) {
                return false;
            }
            let mut f = vec![
                field(
                    "Message type",
                    dhcp::v6_message_type_name(p.msg_type).into(),
                    o,
                    1,
                ),
                field(
                    "Transaction ID",
                    format!("0x{:06X}", p.transaction_id),
                    o + 1,
                    3,
                ),
            ];
            for x in p.options {
                f.push(field(
                    &dhcp::v6_option_name(x.code),
                    hex(x.data),
                    o + x.offset,
                    x.data.len() + 4,
                ));
            }
            layers.push(FrameLayer {
                protocol: "DHCPv6".into(),
                summary: format!("DHCPv6 {}", dhcp::v6_message_type_name(p.msg_type)),
                fields: f,
            });
            return true;
        }
    }
    if [53, 5353, 5355].iter().any(|p| port(src, dst, *p)) {
        if let Ok(p) = dns::parse(b) {
            let mut f = vec![
                field("Transaction ID", format!("0x{:04X}", p.id), o, 2),
                field(
                    "Flags",
                    format!(
                        "QR={} opcode={} AA={} TC={} RD={} RA={} rcode={}",
                        p.is_response,
                        p.opcode,
                        p.authoritative,
                        p.truncated,
                        p.recursion_desired,
                        p.recursion_available,
                        p.rcode
                    ),
                    o + 2,
                    2,
                ),
                field(
                    "Counts",
                    format!(
                        "questions {} answers {} authority {} additional {}",
                        p.questions.len(),
                        p.answers.len(),
                        p.authority_count,
                        p.additional_count
                    ),
                    o + 4,
                    8,
                ),
            ];
            for q in &p.questions {
                f.push(field(
                    "Question",
                    format!(
                        "{} · {} · class {}",
                        q.name,
                        dns::qtype_name(q.qtype),
                        q.qclass
                    ),
                    o + 12,
                    0,
                ));
            }
            for a in &p.answers {
                f.push(field(
                    "Answer",
                    format!(
                        "{} · {} · TTL {} · {}",
                        a.name,
                        dns::qtype_name(a.rr_type),
                        a.ttl,
                        rdata(&a.rdata)
                    ),
                    o + 12,
                    0,
                ));
            }
            let flavor = if port(src, dst, 5353) {
                "mDNS"
            } else if port(src, dst, 5355) {
                "LLMNR"
            } else {
                "DNS"
            };
            layers.push(FrameLayer {
                protocol: flavor.into(),
                summary: format!(
                    "{} {}",
                    if p.is_response { "response" } else { "query" },
                    if p.is_response {
                        dns::rcode_name(p.rcode)
                    } else {
                        p.questions.first().map_or("", |q| dns::qtype_name(q.qtype))
                    }
                ),
                fields: f,
            });
            return true;
        }
    }
    if port(src, dst, 123) {
        if let Ok(p) = ntp::parse(b) {
            let ts = |v| ntp_time(v);
            layers.push(FrameLayer {
                protocol: "NTP".into(),
                summary: format!("{} · stratum {}", ntp::mode_name(p.mode), p.stratum),
                fields: vec![
                    field("LI", p.li.to_string(), o, 1),
                    field("Version", p.version.to_string(), o, 1),
                    field(
                        "Mode",
                        format!("{} · {}", p.mode, ntp::mode_name(p.mode)),
                        o,
                        1,
                    ),
                    field("Stratum", p.stratum.to_string(), o + 1, 1),
                    field("Poll", p.poll.to_string(), o + 2, 1),
                    field("Precision", p.precision.to_string(), o + 3, 1),
                    field("Root delay", p.root_delay.to_string(), o + 4, 4),
                    field("Root dispersion", p.root_dispersion.to_string(), o + 8, 4),
                    field("Reference ID", hex(&p.reference_id), o + 12, 4),
                    field("Reference timestamp", ts(p.reference_ts), o + 16, 8),
                    field("Origin timestamp", ts(p.origin_ts), o + 24, 8),
                    field("Receive timestamp", ts(p.receive_ts), o + 32, 8),
                    field("Transmit timestamp", ts(p.transmit_ts), o + 40, 8),
                ],
            });
            return true;
        }
    }
    if port(src, dst, 1900) {
        if let Ok(p) = ssdp::parse(b) {
            let mut f = vec![field(
                "Start line",
                p.start_line.clone(),
                o,
                p.start_line.len(),
            )];
            for (n, v) in p.headers {
                f.push(field(&n, v, o, 0));
            }
            layers.push(FrameLayer {
                protocol: "SSDP".into(),
                summary: p.start_line,
                fields: f,
            });
            return true;
        }
    }
    if port(src, dst, 319) || port(src, dst, 320) {
        if let Ok(p) = gptp::parse_any_transport(b) {
            layers.push(gptp_layer("PTP", p, b, o));
            return true;
        }
    }
    if port(src, dst, 69) {
        if let Ok(p) = tftp::parse(b) {
            let (op, sum, extra) = match p {
                tftp::TftpPacket::ReadRequest { filename, mode } => {
                    (1, format!("RRQ {filename}"), format!("{filename} · {mode}"))
                }
                tftp::TftpPacket::WriteRequest { filename, mode } => {
                    (2, format!("WRQ {filename}"), format!("{filename} · {mode}"))
                }
                tftp::TftpPacket::Data { block, data } => (
                    3,
                    format!("DATA block {block}"),
                    format!("block {block} · {} bytes", data.len()),
                ),
                tftp::TftpPacket::Ack { block } => {
                    (4, format!("ACK block {block}"), format!("block {block}"))
                }
                tftp::TftpPacket::Error { code, message } => (5, format!("ERROR {code}"), message),
            };
            layers.push(FrameLayer {
                protocol: "TFTP".into(),
                summary: sum,
                fields: vec![
                    field(
                        "Opcode",
                        format!("{} · {}", op, tftp::opcode_name(op)),
                        o,
                        2,
                    ),
                    field("Details", extra, o + 2, b.len().saturating_sub(2)),
                ],
            });
            return true;
        }
    }
    if port(src, dst, 161) || port(src, dst, 162) {
        if let Ok(p) = snmp::parse(b) {
            let mut f = vec![
                field("Version", p.version.to_string(), o, 0),
                field(
                    "Community",
                    String::from_utf8_lossy(&p.community).into(),
                    o,
                    0,
                ),
                field(
                    "PDU type",
                    format!("0x{:02X} · {}", p.pdu_type, snmp::pdu_type_name(p.pdu_type)),
                    o,
                    0,
                ),
                field("Request ID", p.request_id.to_string(), o, 0),
                field("Error status", p.error_status.to_string(), o, 0),
                field("Error index", p.error_index.to_string(), o, 0),
            ];
            for v in p.bindings {
                f.push(field(
                    "Variable binding",
                    format!(
                        "{} · {:?}",
                        v.oid
                            .iter()
                            .map(u32::to_string)
                            .collect::<Vec<_>>()
                            .join("."),
                        v.value
                    ),
                    o,
                    0,
                ));
            }
            layers.push(FrameLayer {
                protocol: "SNMP".into(),
                summary: snmp::pdu_type_name(p.pdu_type).into(),
                fields: f,
            });
            return true;
        }
    }
    false
}

/// (offset, len) of the first occurrence of `needle` at or after `from`; (0, 0) when absent.
fn find_bytes(haystack: &[u8], from: usize, needle: &[u8]) -> (usize, usize) {
    if needle.is_empty() || from >= haystack.len() {
        return (0, 0);
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map_or((0, 0), |p| (from + p, needle.len()))
}

/// (offset, len without CRLF) of the header line `name:` at or after `from`.
fn find_header_line(b: &[u8], from: usize, name: &str) -> (usize, usize) {
    let mut at = from;
    while at < b.len() {
        let end = b[at..]
            .iter()
            .position(|&c| c == b'\n')
            .map_or(b.len(), |p| at + p);
        let line = &b[at..end];
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            break;
        }
        if line.len() > name.len()
            && line[name.len()] == b':'
            && line[..name.len()].eq_ignore_ascii_case(name.as_bytes())
        {
            return (at, line.len());
        }
        at = end + 1;
    }
    (0, 0)
}

fn add_tcp_application(
    layers: &mut Vec<FrameLayer>,
    src: u16,
    dst: u16,
    b: &[u8],
    o: usize,
) -> bool {
    // SP-018: TCP application dissectors require HTTP/TLS/SSH syntax, not just well-known ports.
    if [80, 8080, 8000].iter().any(|p| port(src, dst, *p)) || http::looks_like_http(b) {
        if let Ok(p) = http::parse(b) {
            let (start, headers, body) = match p {
                http::HttpMessage::Request {
                    method,
                    target,
                    version,
                    headers,
                    body_len,
                } => (format!("{method} {target} {version}"), headers, body_len),
                http::HttpMessage::Response {
                    version,
                    status,
                    reason,
                    headers,
                    body_len,
                } => (format!("{version} {status} {reason}"), headers, body_len),
            };
            let mut f = vec![field("Start line", start.clone(), o, start.len())];
            let mut cursor = b
                .iter()
                .position(|&c| c == b'\n')
                .map_or(b.len(), |p| p + 1);
            for (n, v) in headers {
                let (at, len) = find_header_line(b, cursor, &n);
                if len > 0 {
                    // Resume after this line's CRLF so the next header is found.
                    cursor = b[at..]
                        .iter()
                        .position(|&c| c == b'\n')
                        .map_or(b.len(), |p| at + p + 1);
                }
                f.push(field(&n, v, o + at, len));
            }
            f.push(field(
                "Body length",
                body.to_string(),
                o + b.len() - body,
                body,
            ));
            layers.push(FrameLayer {
                protocol: "HTTP".into(),
                summary: start,
                fields: f,
            });
            return true;
        }
    }
    if port(src, dst, 443) || port(src, dst, 8443) || tls::looks_like_tls(b) {
        if let Ok(p) = tls::parse(b) {
            let mut f = vec![
                field(
                    "Content type",
                    format!(
                        "{} · {}",
                        p.content_type,
                        tls::content_type_name(p.content_type)
                    ),
                    o,
                    1,
                ),
                field("Version", format!("0x{:04X}", p.version), o + 1, 2),
                field("Record length", p.length.to_string(), o + 3, 2),
            ];
            let summary = match p.handshake {
                Some(tls::Handshake::ClientHello {
                    version,
                    cipher_suite_count,
                    sni,
                    alpn,
                    ..
                }) => {
                    f.push(field("Handshake type", "ClientHello".into(), o + 5, 1));
                    f.push(field(
                        "Client version",
                        format!("0x{version:04X}"),
                        o + 9,
                        2,
                    ));
                    // Record (5) + handshake header (4) + version (2) + random (32),
                    // then session id (1 + n) and the 2-byte cipher-suites length.
                    let (suites_off, suites_len) = b
                        .get(43)
                        .map(|&sid| 44 + usize::from(sid))
                        .filter(|&at| at + 2 <= b.len())
                        .map_or((0, 0), |at| (at, 2));
                    f.push(field(
                        "Cipher-suite count",
                        cipher_suite_count.to_string(),
                        o + suites_off,
                        suites_len,
                    ));
                    if let Some(s) = &sni {
                        let (at, len) = find_bytes(b, 5, s.as_bytes());
                        f.push(field("SNI", s.clone(), o + at, len));
                    }
                    if let (Some(first), Some(last)) = (alpn.first(), alpn.last()) {
                        let (at, first_len) = find_bytes(b, 5, first.as_bytes());
                        let (last_at, last_len) = find_bytes(b, at, last.as_bytes());
                        let len = if first_len == 0 || last_len == 0 {
                            0
                        } else {
                            last_at + last_len - at
                        };
                        f.push(field("ALPN", alpn.join(", "), o + at, len));
                    }
                    format!(
                        "ClientHello{}",
                        sni.map_or(String::new(), |s| format!(" · {s}"))
                    )
                }
                Some(tls::Handshake::ServerHello {
                    version,
                    cipher_suite,
                }) => {
                    f.push(field("Handshake type", "ServerHello".into(), o + 5, 1));
                    f.push(field(
                        "Server version",
                        format!("0x{version:04X}"),
                        o + 9,
                        2,
                    ));
                    f.push(field("Cipher suite", format!("0x{cipher_suite:04X}"), o, 2));
                    "ServerHello".into()
                }
                Some(tls::Handshake::Other { handshake_type }) => {
                    let name = tls::handshake_type_name(handshake_type);
                    f.push(field("Handshake type", name.clone(), o + 5, 1));
                    name
                }
                None => tls::content_type_name(p.content_type),
            };
            layers.push(FrameLayer {
                protocol: "TLS".into(),
                summary,
                fields: f,
            });
            return true;
        }
    }
    if port(src, dst, 22) {
        if let Ok(p) = ssh::parse(b) {
            let (summary, fields) = match p {
                ssh::SshMessage::Banner {
                    protocol_version,
                    software_version,
                    comments,
                } => (
                    format!(
                        "SSH-{protocol_version}-{software_version}{}",
                        comments.map_or(String::new(), |c| format!(" {c}"))
                    ),
                    {
                        // The banner is one CRLF-terminated line; binary
                        // packet data may follow in the same segment.
                        let line = b
                            .iter()
                            .position(|&c| c == b'\n')
                            .map_or(b, |end| &b[..=end]);
                        vec![field(
                            "Banner",
                            String::from_utf8_lossy(line).trim().into(),
                            o,
                            line.len(),
                        )]
                    },
                ),
                ssh::SshMessage::Packet {
                    packet_length,
                    padding_length,
                    message_type,
                    ..
                } => (
                    format!("packet · message {message_type}"),
                    vec![
                        field("Packet length", packet_length.to_string(), o, 4),
                        field("Padding length", padding_length.to_string(), o + 4, 1),
                        field("Message type", message_type.to_string(), o + 5, 1),
                    ],
                ),
            };
            layers.push(FrameLayer {
                protocol: "SSH".into(),
                summary,
                fields,
            });
            return true;
        }
    }
    false
}

fn add_l2_standard(layers: &mut Vec<FrameLayer>, ty: u16, b: &[u8], o: usize, cut: bool) {
    // SP-017: EtherType-selected L2 standards get their own bounded dissectors.
    match ty {
        lldp::ETHERTYPE => match lldp::parse(b) {
            Ok(p) => {
                let fields = p
                    .tlvs
                    .iter()
                    .enumerate()
                    .map(|(n, t)| {
                        field(
                            &format!("TLV {}", n + 1),
                            format!("{} · {}", lldp::tlv_name(t.tlv_type), hex(t.data)),
                            o + t.offset,
                            t.len + 2,
                        )
                    })
                    .collect();
                layers.push(FrameLayer {
                    protocol: "LLDP".into(),
                    summary: p.chassis_id.unwrap_or_else(|| "unknown chassis".into()),
                    fields,
                })
            }
            Err(e) => layers.push(malformed("LLDP", e)),
        },
        avtp::ETHERTYPE => match if cut {
            avtp::parse_cut(b)
        } else {
            avtp::parse(b)
        } {
            Ok(p) => {
                let mut f = vec![
                    field(
                        "Subtype",
                        format!("{} · {}", p.subtype, avtp::subtype_name(p.subtype)),
                        o,
                        1,
                    ),
                    field("Stream ID valid", p.stream_id_valid.to_string(), o + 1, 1),
                    field("Version", p.version.to_string(), o + 1, 1),
                    field("Sequence number", p.sequence_num.to_string(), o + 2, 1),
                    field("Timestamp valid", p.timestamp_valid.to_string(), o + 1, 1),
                    field("AVTP timestamp", p.avtp_timestamp.to_string(), o + 12, 4),
                    field("Stream ID", format!("0x{:016X}", p.stream_id), o + 4, 8),
                    field(
                        "Stream data length",
                        p.stream_data_length.to_string(),
                        o + 20,
                        2,
                    ),
                ];
                if let Some(a) = p.format {
                    f.push(field(
                        "AAF format",
                        format!(
                            "format {} · NSR {} · {} channels · {} bit",
                            a.format, a.nsr, a.channels_per_frame, a.bit_depth
                        ),
                        o + 16,
                        4,
                    ));
                }
                layers.push(FrameLayer {
                    protocol: "AVTP".into(),
                    summary: format!(
                        "{} · stream 0x{:016X}",
                        avtp::subtype_name(p.subtype),
                        p.stream_id
                    ),
                    fields: f,
                })
            }
            Err(e) => layers.push(malformed("AVTP", e)),
        },
        macsec::ETHERTYPE => match macsec::parse(b) {
            Ok(p) => layers.push(FrameLayer {
                protocol: "MACsec".into(),
                summary: format!("AN {}", p.association_number),
                fields: vec![
                    field(
                        "TCI/AN flags",
                        format!(
                            "V={} ES={} SC={} SCB={} E={} C={} AN={}",
                            p.version_bit,
                            p.es,
                            p.sc,
                            p.scb,
                            p.encrypted,
                            p.changed_text,
                            p.association_number
                        ),
                        o,
                        1,
                    ),
                    field("Short length", p.short_length.to_string(), o + 1, 1),
                    field("Packet number", p.packet_number.to_string(), o + 2, 4),
                    field(
                        "SCI",
                        p.sci.map_or("absent".into(), |x| format!("0x{x:016X}")),
                        o + 6,
                        usize::from(p.sci.is_some()) * 8,
                    ),
                    field(
                        "Payload",
                        format!("encrypted · {} bytes", b.len().saturating_sub(p.header_len)),
                        o + p.header_len,
                        b.len().saturating_sub(p.header_len),
                    ),
                ],
            }),
            Err(e) => layers.push(malformed("MACsec", e)),
        },
        eapol::ETHERTYPE => match eapol::parse(b) {
            Ok(p) => {
                let mut f = vec![
                    field("Version", p.version.to_string(), o, 1),
                    field(
                        "Packet type",
                        format!(
                            "{} · {}",
                            p.packet_type,
                            eapol::packet_type_name(p.packet_type)
                        ),
                        o + 1,
                        1,
                    ),
                    field("Body length", p.body_len.to_string(), o + 2, 2),
                ];
                if let Some(k) = p.key {
                    f.push(field(
                        "Key descriptor type",
                        k.descriptor_type.to_string(),
                        o + 4,
                        1,
                    ));
                    f.push(field(
                        "Key info flags",
                        format!("0x{:04X}", k.key_info),
                        o + 5,
                        2,
                    ));
                    f.push(field("Key length", k.key_length.to_string(), o + 7, 2));
                    f.push(field(
                        "Replay counter",
                        k.replay_counter.to_string(),
                        o + 9,
                        8,
                    ));
                }
                layers.push(FrameLayer {
                    protocol: "EAPOL".into(),
                    summary: eapol::packet_type_name(p.packet_type),
                    fields: f,
                })
            }
            Err(e) => layers.push(malformed("EAPOL", e)),
        },
        _ => {}
    }
}

fn rdata(v: &dns::Rdata) -> String {
    match v {
        dns::Rdata::A(a) => ip(a),
        dns::Rdata::Aaaa(a) => std::net::Ipv6Addr::from(*a).to_string(),
        dns::Rdata::Ptr(s) | dns::Rdata::Cname(s) | dns::Rdata::Ns(s) => s.clone(),
        dns::Rdata::Srv {
            priority,
            weight,
            port,
            target,
        } => format!("{priority} {weight} {port} {target}"),
        dns::Rdata::Txt(v) => v.join(" "),
        dns::Rdata::Mx {
            preference,
            exchange,
        } => format!("{preference} {exchange}"),
        dns::Rdata::Other { data, .. } => hex(data),
    }
}
fn ntp_time(v: u64) -> String {
    ntp::ntp_to_unix_ms(v)
        .and_then(|ms| chrono::DateTime::from_timestamp_millis(ms as i64))
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_else(|| "unspecified".into())
}

fn dissect_gptp(
    idx: u64,
    t_s: f64,
    wire: &[u8],
    payload: &[u8],
    l2_len: usize,
    mut layers: Vec<FrameLayer>,
) -> FrameDetail {
    match gptp::parse_any_transport(payload) {
        Ok(message) => {
            let payload_offset = l2_len
                + gptp::HEADER_LEN
                + if message.origin_timestamp_ns.is_some() {
                    10
                } else {
                    0
                };
            layers.push(gptp_layer("gPTP", message, payload, l2_len));
            // PT-009/PT-010: body fields and TLVs (802.1AS, AUTOSAR TimeSync).
            if let Some(layer) = layers.last_mut() {
                layer.fields.extend(crate::dissect_auto::gptp_body_fields(
                    message.msg_type,
                    payload,
                    l2_len,
                ));
            }
            crate::dissect_auto::gptp_tlv_layers(&mut layers, message.msg_type, payload, l2_len);
            detail(idx, t_s, wire, payload_offset.min(wire.len()), layers)
        }
        Err(error) => {
            layers.push(malformed("gPTP", error));
            detail(idx, t_s, wire, wire.len(), layers)
        }
    }
}

fn gptp_layer(
    protocol: &str,
    message: gptp::GptpMessage,
    bytes: &[u8],
    offset: usize,
) -> FrameLayer {
    let mut fields = vec![
        field(
            "Message type",
            gptp_name(message.msg_type).into(),
            offset,
            1,
        ),
        field("Domain", message.domain.to_string(), offset + 4, 1),
        field(
            "Flags",
            bytes
                .get(6..8)
                .map_or_else(|| "unavailable".into(), |v| format!("0x{}", hex(v))),
            offset + 6,
            2,
        ),
        field(
            "Correction",
            message.correction_ns.to_string(),
            offset + 8,
            8,
        ),
        field(
            "Source port identity",
            bytes.get(20..30).map_or_else(
                || "unavailable".into(),
                |v| format!("{}:0x{}", hex(&v[..8]), hex(&v[8..])),
            ),
            offset + 20,
            10,
        ),
        field(
            "Sequence ID",
            message.sequence_id.to_string(),
            offset + 30,
            2,
        ),
    ];
    if let Some(ns) = message.origin_timestamp_ns {
        let rendered = i64::try_from(ns / 1_000_000)
            .ok()
            .and_then(chrono::DateTime::from_timestamp_millis)
            .map(|v| v.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
            .unwrap_or_else(|| format!("{ns} ns"));
        fields.push(field("Origin timestamp", rendered, offset + 34, 10));
    }
    FrameLayer {
        protocol: protocol.into(),
        summary: format!(
            "{} · domain {} · sequence {}",
            gptp_name(message.msg_type),
            message.domain,
            message.sequence_id
        ),
        fields,
    }
}

fn gptp_name(kind: u8) -> &'static str {
    match kind {
        gptp::MSG_SYNC => "Sync",
        0x1 => "Delay_Req",
        gptp::MSG_FOLLOW_UP => "FollowUp",
        gptp::MSG_PDELAY_REQ => "PdelayReq",
        gptp::MSG_PDELAY_RESP => "PdelayResp",
        0x9 => "Delay_Resp",
        0xa => "PdelayRespFollowUp",
        gptp::MSG_ANNOUNCE => "Announce",
        0xc => "Signaling",
        0xd => "Management",
        _ => "Other",
    }
}

fn detail(
    idx: u64,
    t_s: f64,
    wire: &[u8],
    payload_offset: usize,
    layers: Vec<FrameLayer>,
) -> FrameDetail {
    detail_with_decoded(idx, t_s, wire, payload_offset, layers, None)
}
fn detail_with_decoded(
    idx: u64,
    t_s: f64,
    wire: &[u8],
    payload_offset: usize,
    layers: Vec<FrameLayer>,
    decoded: Option<Vec<radeau_catalog::DecodedSignal>>,
) -> FrameDetail {
    FrameDetail {
        idx,
        t_s,
        wire_len: wire.len(),
        orig_len: wire.len(),
        payload_offset,
        layers,
        bytes: hex_compact(wire),
        decoded,
    }
}

/// Returns a retained raw frame's cold-path protocol dissection.
pub async fn frame_detail(
    state: State<'_, crate::capture::CaptureState>,
    catalog: State<'_, crate::catalog::CatalogState>,
    idx: u64,
) -> Result<FrameDetail, String> {
    // Async so the dissection runs on the worker pool, never on the main
    // thread that also delivers the streaming events.
    let started = std::time::Instant::now();
    let result = catalog.with_active(|active| state.frame_detail(idx, active));
    let ms = started.elapsed().as_millis();
    if ms >= 100 {
        crate::log::log(
            crate::log::Level::Warn,
            "dissect",
            "slow frame_detail",
            serde_json::json!({ "idx": idx, "ms": ms }),
        );
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use radeau_proto::{
        avtp, dhcp, dns, doip, eapol,
        ethernet::EthernetFrame,
        gptp::GptpMessage,
        igmp,
        ipv4::Ipv4Packet,
        ipv6::Ipv6Packet,
        lldp, macsec, ntp, sctp,
        sd::{SdEntry, SdMessage},
        someip::SomeIpHeader,
        ssdp,
        tcp::TcpSegment,
        tls,
        udp::UdpDatagram,
    };

    fn test_frame(idx: u64) -> GenFrame {
        GenFrame {
            bus: Default::default(),
            idx,
            t_s: 0.0,
            dir: crate::codes::DIR_UNKNOWN,
            src_ep: 0,
            proto: crate::codes::PROTO_OTHER,
            svc: 0,
            method: 0,
            msg_type: 0,
            session: -1,
            wire_len: 1,
            snap: [0; crate::frame::SNAP_LEN],
            src_ip: 0,
            dst_ip: 0,
            src_mac: 0,
            vlan: -1,
            payload_off: 0,
            rc: -1,
            more: None,
        }
    }

    fn ipv4_wire(protocol: u8, transport: &[u8]) -> Vec<u8> {
        let src = [10, 42, 0, 99];
        let dst = [10, 42, 0, 20];
        let mut ip_bytes = Vec::new();
        Ipv4Packet::build(src, dst, protocol, 1, 64, 0, transport, &mut ip_bytes);
        let mut wire = Vec::new();
        EthernetFrame::build(
            [2, 0x52, 0x41, 0x44, 0, 2],
            [2, 0x52, 0x41, 0x44, 0, 1],
            ethernet::ETHERTYPE_IPV4,
            &ip_bytes,
            &mut wire,
        );
        wire
    }

    fn doip_message(payload_type: u16, body: &[u8]) -> Vec<u8> {
        let mut message = Vec::new();
        doip::build_message(2, payload_type, body, &mut message);
        message
    }

    fn doip_udp(payload_type: u16, body: &[u8]) -> Vec<u8> {
        let message = doip_message(payload_type, body);
        let mut datagram = Vec::new();
        UdpDatagram::build(
            [10, 42, 0, 99],
            [10, 42, 0, 20],
            doip::DOIP_PORT,
            doip::DOIP_PORT,
            &message,
            &mut datagram,
        );
        ipv4_wire(ipv4::PROTOCOL_UDP, &datagram)
    }

    fn doip_tcp_payload(payload: &[u8]) -> Vec<u8> {
        let mut segment = Vec::new();
        TcpSegment::build(
            50_000,
            doip::DOIP_PORT,
            1,
            0,
            0x18,
            4096,
            payload,
            &mut segment,
        );
        ipv4_wire(ipv4::PROTOCOL_TCP, &segment)
    }

    fn udp_wire(src_port: u16, dst_port: u16, payload: &[u8]) -> Vec<u8> {
        let mut datagram = Vec::new();
        UdpDatagram::build(
            [10, 42, 0, 99],
            [10, 42, 0, 20],
            src_port,
            dst_port,
            payload,
            &mut datagram,
        );
        ipv4_wire(ipv4::PROTOCOL_UDP, &datagram)
    }

    fn tcp_wire(src_port: u16, dst_port: u16, payload: &[u8]) -> Vec<u8> {
        let mut segment = Vec::new();
        TcpSegment::build(src_port, dst_port, 1, 0, 0x18, 4096, payload, &mut segment);
        ipv4_wire(ipv4::PROTOCOL_TCP, &segment)
    }

    fn ipv6_wire(next_header: u8, payload: &[u8]) -> Vec<u8> {
        let mut packet = Vec::new();
        Ipv6Packet::build([1; 16], [2; 16], next_header, 64, payload, &mut packet);
        l2_wire(ethernet::ETHERTYPE_IPV6, &packet)
    }

    fn l2_wire(ethertype: u16, payload: &[u8]) -> Vec<u8> {
        let mut wire = Vec::new();
        EthernetFrame::build([1; 6], [2; 6], ethertype, payload, &mut wire);
        wire
    }

    fn titles(detail: &FrameDetail) -> Vec<&str> {
        detail
            .layers
            .iter()
            .map(|layer| layer.protocol.as_str())
            .collect()
    }

    fn value<'a>(layer: &'a FrameLayer, name: &str) -> &'a str {
        layer
            .fields
            .iter()
            .find(|field| field.name == name)
            .unwrap_or_else(|| panic!("missing {name} field in {}", layer.protocol))
            .value
            .as_str()
    }

    fn someip_wire(payload: &[u8], service_id: u16, method_id: u16) -> Vec<u8> {
        let mut message = Vec::new();
        someip::build(
            &SomeIpHeader {
                service_id,
                method_id,
                length: 0,
                client_id: 1,
                session_id: 2,
                protocol_version: 1,
                interface_version: 1,
                message_type: someip::MSG_NOTIFICATION,
                return_code: 0,
            },
            payload,
            &mut message,
        );
        let src = [10, 42, 0, 11];
        let dst = [10, 42, 0, 20];
        let mut udp_bytes = Vec::new();
        UdpDatagram::build(src, dst, 30490, 30490, &message, &mut udp_bytes);
        let mut ip_bytes = Vec::new();
        Ipv4Packet::build(
            src,
            dst,
            ipv4::PROTOCOL_UDP,
            1,
            64,
            0,
            &udp_bytes,
            &mut ip_bytes,
        );
        let mut wire = Vec::new();
        EthernetFrame::build(
            [1, 0, 0x5e, 0x7f, 0xff, 0xff],
            [2, 0x52, 0x41, 0x44, 0, 1],
            ethernet::ETHERTYPE_IPV4,
            &ip_bytes,
            &mut wire,
        );
        wire
    }

    #[test]
    fn dissects_someip_event_with_wire_offsets_sp_001() {
        // SP-001
        let detail = dissect(123, 1.0421, &someip_wire(&[0xde, 0xad], 0x1101, 0x8001));
        assert_eq!(detail.payload_offset, 58);
        assert_eq!(
            detail
                .layers
                .iter()
                .map(|layer| layer.protocol.as_str())
                .collect::<Vec<_>>(),
            ["Ethernet II", "IPv4", "UDP", "SOME/IP"]
        );
        assert_eq!(
            detail.layers[0].summary,
            "02:52:41:44:00:01 → 01:00:5E:7F:FF:FF · EtherType 0x0800"
        );
        assert_eq!(detail.layers[3].fields[0].offset, 42);
        assert_eq!(detail.layers[3].fields[0].value, "0x1101");
    }

    #[test]
    fn dissects_udp_vehicle_announcement_fields_and_offsets() {
        // SP-011
        let body = [
            b"WVWZZZ1JZXW000001".as_slice(),
            &[0x12, 0x34],
            &[1, 2, 3, 4, 5, 6],
            &[7, 8, 9, 10, 11, 12],
            &[0x01, 0x10],
        ]
        .concat();
        let detail = dissect(0, 0.0, &doip_udp(0x0004, &body));
        assert_eq!(
            detail
                .layers
                .iter()
                .map(|layer| layer.protocol.as_str())
                .collect::<Vec<_>>(),
            ["Ethernet II", "IPv4", "UDP", "DoIP"]
        );
        let layer = &detail.layers[3];
        assert_eq!(layer.fields[0].offset, 42);
        assert_eq!(layer.fields[2].value, "0x0004 · Vehicle announcement");
        assert_eq!(layer.fields[4].value, "WVWZZZ1JZXW000001");
        assert_eq!(
            (layer.fields[5].offset, layer.fields[5].value.as_str()),
            (67, "0x1234")
        );
        assert_eq!(detail.payload_offset, 50);
    }

    #[test]
    fn dissects_tcp_routing_activation_reserved_field() {
        let body = [0x0e, 0x80, 1, 0x12, 0x34, 0x56, 0x78];
        let detail = dissect(0, 0.0, &doip_tcp_payload(&doip_message(0x0005, &body)));
        let layer = detail
            .layers
            .iter()
            .find(|layer| layer.protocol == "DoIP")
            .unwrap();
        assert_eq!(layer.summary, "Routing activation request · 7 bytes");
        assert_eq!(
            (layer.fields[4].offset, layer.fields[4].value.as_str()),
            (62, "0x0E80")
        );
        assert_eq!(
            (layer.fields[6].offset, layer.fields[6].value.as_str()),
            (65, "0x12345678")
        );
        assert_eq!(detail.payload_offset, 62);
    }

    #[test]
    fn dissects_tester_present_request_and_positive_response() {
        // SP-013
        let request = doip_message(0x8001, &[0x0e, 0x80, 0x12, 0x34, 0x3e, 0x00]);
        let response = doip_message(0x8001, &[0x12, 0x34, 0x0e, 0x80, 0x7e, 0x00]);
        for (message, sid, summary) in [
            (request, "0x3E · TesterPresent", "TesterPresent"),
            (
                response,
                "0x7E · TesterPresent positive response",
                "TesterPresent positive response",
            ),
        ] {
            let detail = dissect(0, 0.0, &doip_tcp_payload(&message));
            let uds = detail
                .layers
                .iter()
                .find(|layer| layer.protocol == "UDS")
                .unwrap();
            assert_eq!(uds.summary, summary);
            assert_eq!(
                (uds.fields[0].offset, uds.fields[0].value.as_str()),
                (66, sid)
            );
            assert_eq!(
                (uds.fields[1].offset, uds.fields[1].value.as_str()),
                (67, "0x00")
            );
        }
    }

    #[test]
    fn dissects_uds_negative_response_with_named_nrc() {
        let message = doip_message(0x8001, &[0x12, 0x34, 0x0e, 0x80, 0x7f, 0x22, 0x31, 0xaa]);
        let detail = dissect(0, 0.0, &doip_tcp_payload(&message));
        let uds = detail
            .layers
            .iter()
            .find(|layer| layer.protocol == "UDS")
            .unwrap();
        assert_eq!(
            uds.summary,
            "Negative response · ReadDataByIdentifier · requestOutOfRange"
        );
        assert_eq!(uds.fields[2].value, "0x31 · requestOutOfRange");
        assert_eq!(
            (uds.fields[3].offset, uds.fields[3].value.as_str()),
            (69, "AA")
        );
    }

    #[test]
    fn dg_055_trace_detail_splits_a_multi_did_read_with_and_without_the_database() {
        let mut uds = vec![0x62, 0xF1, 0x90];
        uds.extend_from_slice(b"WVWZZZ1KZ6W000001");
        uds.extend_from_slice(&[0xF1, 0x8C]);
        uds.extend_from_slice(b"SN-0042\0");
        // The synthetic BCM (0x1A01) answers tester 0x0E80.
        let mut body = vec![0x1a, 0x01, 0x0e, 0x80];
        body.extend_from_slice(&uds);
        let wire = doip_tcp_payload(&doip_message(0x8001, &body));
        let layer = |d: FrameDetail| {
            d.layers
                .into_iter()
                .find(|layer| layer.protocol == "UDS")
                .unwrap()
        };
        let plain = crate::uds_decode::with_db(None, || layer(dissect(0, 0.0, &wire)));
        assert_eq!(
            plain.summary,
            "ReadDataByIdentifier positive response · VIN = \"WVWZZZ1KZ6W000001\" · ECUSerialNumber = \"SN-0042\""
        );
        // Offsets are frame offsets: the UDS message starts at 66.
        let serial = plain
            .fields
            .iter()
            .find(|f| f.name == "ECUSerialNumber")
            .unwrap();
        assert_eq!((serial.offset, serial.len), (66 + 22, 8));
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/odx/synthetic-bcm.pdx");
        let db = std::sync::Arc::new(radeau_diagdb::import_path(&path).unwrap().0);
        let named = crate::uds_decode::with_db(Some(db), || layer(dissect(0, 0.0, &wire)));
        assert_eq!(
            named.summary,
            "ReadDataByIdentifier positive response · VIN = \"WVWZZZ1KZ6W000001\" · SerialNumber = \"SN-0042\""
        );
    }

    #[test]
    fn walks_two_doip_messages_and_labels_a_trailing_partial() {
        let first = doip_message(0x0007, &[]);
        let second = doip_message(0x4003, &[]);
        let partial = doip_message(0x8001, &[0x0e, 0x80, 0x12, 0x34, 0x3e, 0x00]);
        let payload = [first.as_slice(), second.as_slice(), &partial[..10]].concat();
        let detail = dissect(0, 0.0, &doip_tcp_payload(&payload));
        let layers = detail
            .layers
            .iter()
            .filter(|layer| layer.protocol.starts_with("DoIP"))
            .collect::<Vec<_>>();
        assert_eq!(layers.len(), 3);
        assert_eq!(layers[0].protocol, "DoIP");
        assert_eq!(layers[1].protocol, "DoIP (2)");
        assert_eq!(layers[2].protocol, "DoIP");
        assert_eq!(layers[2].summary, "continues in next segment");
        assert_eq!(layers[2].fields[0].offset, 70);
    }

    #[test]
    fn explains_bad_inverse_and_oversized_udp_bodies() {
        // SP-011
        let mut bad_inverse = doip_udp(0x0001, &[]);
        bad_inverse[43] = 0;
        let detail = dissect(0, 0.0, &bad_inverse);
        assert_eq!(
            detail.layers[3].summary,
            "malformed: inverse version mismatch"
        );

        let mut oversized = doip_udp(0x0001, &[]);
        oversized[46..50].copy_from_slice(&((doip::MAX_PAYLOAD_LEN + 1) as u32).to_be_bytes());
        let detail = dissect(0, 0.0, &oversized);
        assert_eq!(detail.layers[3].protocol, "DoIP");
        assert_eq!(detail.layers[3].summary, "body truncated");
        assert_eq!(detail.layers[3].fields[3].value, "65537");
    }

    #[test]
    fn labels_tcp_payload_without_a_doip_header_as_midstream() {
        // SP-012
        let detail = dissect(0, 0.0, &doip_tcp_payload(&[0xaa; 12]));
        let layer = detail.layers.last().unwrap();
        assert_eq!(layer.protocol, "TCP payload (mid-stream)");
        assert_eq!(layer.summary, "TCP payload (mid-stream) · 12 bytes");
        assert_eq!(detail.payload_offset, 54);
    }

    #[test]
    fn catalog_decodes_only_when_loaded_sp_004() {
        // SP-021
        let catalog =
            radeau_catalog::from_arxml(include_str!("../../../catalog/sensor-fusion.arxml"))
                .map(|(catalog, _)| catalog)
                .expect("checked-in extract");
        let wire = someip_wire(&[4, 0, 10, 0xff, 0xf6], 0x1102, 0x8001);
        let decoded = dissect_with_catalog(0, 0.0, &wire, Some(&catalog));
        assert_eq!(decoded.decoded.as_ref().map(Vec::len), Some(3));
        assert_eq!(decoded.decoded.as_ref().expect("decoded")[1].unit, "m");
        assert!(dissect_with_catalog(0, 0.0, &wire, None).decoded.is_none());
    }

    #[test]
    fn dissects_sd_offer_entry() {
        let mut payload = Vec::new();
        radeau_proto::sd::build(
            &SdMessage {
                flags: 0xc0,
                entries: vec![SdEntry {
                    entry_type: radeau_proto::sd::ENTRY_OFFER_SERVICE,
                    service_id: 0x1101,
                    instance_id: 1,
                    major_version: 1,
                    ttl: 3,
                    minor_version: 0,
                }],
            },
            &mut payload,
        );
        let detail = dissect(
            0,
            0.0,
            &someip_wire(&payload, someip::SD_SERVICE_ID, someip::SD_METHOD_ID),
        );
        assert_eq!(detail.layers[4].protocol, "SOME/IP-SD");
        // SD-008: flags first, then each entry with its option runs.
        assert_eq!(
            detail.layers[4].fields[0].value,
            "0xC0 (reboot 1, unicast 1)"
        );
        assert_eq!(
            detail.layers[4].fields[1].value,
            "OfferService 0x1101:0x0001 v1 TTL 3 minor 0 · options #1 [0+0] #2 [0+0]"
        );
        assert_eq!(detail.layers[4].fields[1].offset, 66);
        assert_eq!(detail.layers[4].summary, "OfferService");
    }

    #[test]
    fn dissects_icmpv6() {
        // SP-015
        let detail = dissect(0, 0.0, &ipv6_wire(58, &[128, 0, 0x12, 0x34, 0, 1, 0, 2]));
        assert_eq!(titles(&detail), ["Ethernet II", "IPv6", "ICMPv6"]);
        let layer = &detail.layers[2];
        assert_eq!(value(layer, "Type"), "128 · Echo Request");
        assert_eq!(value(layer, "Identifier"), "1");
        assert_eq!(value(layer, "Sequence"), "2");
    }

    #[test]
    fn dissects_igmp() {
        let mut payload = Vec::new();
        igmp::build(0x16, 10, [239, 1, 2, 3], &mut payload);
        let detail = dissect(0, 0.0, &ipv4_wire(2, &payload));
        assert_eq!(titles(&detail), ["Ethernet II", "IPv4", "IGMP"]);
        let layer = &detail.layers[2];
        assert_eq!(value(layer, "Type"), "0x16 · Version 2 Membership Report");
        assert_eq!(value(layer, "Group address"), "239.1.2.3");
    }

    #[test]
    fn dissects_dhcp() {
        // SP-016
        let mut payload = Vec::new();
        dhcp::build_discover(0x1234_5678, [0, 1, 2, 3, 4, 5], &mut payload);
        let detail = dissect(0, 0.0, &udp_wire(68, 67, &payload));
        assert_eq!(titles(&detail), ["Ethernet II", "IPv4", "UDP", "DHCP"]);
        let layer = &detail.layers[3];
        assert_eq!(value(layer, "Transaction ID"), "0x12345678");
        assert_eq!(value(layer, "Client MAC"), "00:01:02:03:04:05");
    }

    #[test]
    fn dissects_dns() {
        let mut payload = Vec::new();
        dns::build_query(7, "example.test", 1, &mut payload).unwrap();
        let detail = dissect(0, 0.0, &udp_wire(50_000, 53, &payload));
        assert_eq!(titles(&detail), ["Ethernet II", "IPv4", "UDP", "DNS"]);
        let layer = &detail.layers[3];
        assert_eq!(value(layer, "Transaction ID"), "0x0007");
        assert_eq!(value(layer, "Question"), "example.test · A · class 1");
    }

    #[test]
    fn dissects_ntp() {
        let mut payload = Vec::new();
        ntp::build(
            &ntp::NtpPacket {
                li: 0,
                version: 4,
                mode: 4,
                stratum: 2,
                poll: 6,
                precision: 0xec,
                root_delay: 0,
                root_dispersion: 0,
                reference_id: *b"GPS\0",
                reference_ts: 0,
                origin_ts: 0,
                receive_ts: 0,
                transmit_ts: 0x83aa_7e80_8000_0000,
            },
            &mut payload,
        );
        let detail = dissect(0, 0.0, &udp_wire(50_000, 123, &payload));
        assert_eq!(titles(&detail), ["Ethernet II", "IPv4", "UDP", "NTP"]);
        let layer = &detail.layers[3];
        assert_eq!(value(layer, "Mode"), "4 · server");
        assert_eq!(value(layer, "Stratum"), "2");
        assert_eq!(value(layer, "Reference ID"), "47 50 53 00");
    }

    #[test]
    fn dissects_ssdp() {
        let mut payload = Vec::new();
        ssdp::build_notify(&[("NT", "upnp:rootdevice")], &mut payload);
        let detail = dissect(0, 0.0, &udp_wire(50_000, 1900, &payload));
        assert_eq!(titles(&detail), ["Ethernet II", "IPv4", "UDP", "SSDP"]);
        let layer = &detail.layers[3];
        assert_eq!(value(layer, "Start line"), "NOTIFY * HTTP/1.1");
        assert_eq!(value(layer, "NT"), "upnp:rootdevice");
    }

    #[test]
    fn dissects_ptp_over_udp() {
        let mut payload = Vec::new();
        gptp::build(
            &GptpMessage {
                msg_type: gptp::MSG_SYNC,
                domain: 3,
                sequence_id: 9,
                correction_ns: 4,
                origin_timestamp_ns: Some(1),
            },
            &mut payload,
        );
        let detail = dissect(0, 0.0, &udp_wire(319, 320, &payload));
        assert_eq!(titles(&detail), ["Ethernet II", "IPv4", "UDP", "PTP"]);
        let layer = &detail.layers[3];
        assert_eq!(value(layer, "Domain"), "3");
        assert_eq!(value(layer, "Sequence ID"), "9");
        assert_eq!(value(layer, "Correction"), "4");
    }

    #[test]
    fn dissects_lldp() {
        // SP-017
        let payload = lldp::build([0, 1, 2, 3, 4, 5], "eth0", 120, "ecu");
        let detail = dissect(0, 0.0, &l2_wire(lldp::ETHERTYPE, &payload));
        assert_eq!(titles(&detail), ["Ethernet II", "LLDP"]);
        let layer = &detail.layers[1];
        assert_eq!(layer.summary, "00:01:02:03:04:05");
        assert!(value(layer, "TLV 3").starts_with("TTL · 00 78"));
    }

    #[test]
    fn dissects_avtp() {
        let payload = avtp::build_aaf(7, 2, 3, 4, 5, 2, 24, &[1, 2]);
        let detail = dissect(0, 0.0, &l2_wire(avtp::ETHERTYPE, &payload));
        assert_eq!(titles(&detail), ["Ethernet II", "AVTP"]);
        let layer = &detail.layers[1];
        assert_eq!(value(layer, "Subtype"), "2 · AAF");
        assert_eq!(value(layer, "Stream ID"), "0x0000000000000007");
        assert_eq!(value(layer, "Stream data length"), "2");
    }

    #[test]
    fn dissects_macsec() {
        let payload = [0x2e, 0x12, 0, 0, 0, 7, 1, 2, 3, 4, 5, 6, 0, 9];
        let detail = dissect(0, 0.0, &l2_wire(macsec::ETHERTYPE, &payload));
        assert_eq!(titles(&detail), ["Ethernet II", "MACsec"]);
        let layer = &detail.layers[1];
        assert_eq!(value(layer, "Packet number"), "7");
        assert_eq!(value(layer, "SCI"), "0x0102030405060009");
    }

    #[test]
    fn dissects_eapol() {
        let payload = [2, 3, 0, 13, 2, 0x13, 0xca, 0, 16, 0, 0, 0, 0, 0, 0, 0, 42];
        let detail = dissect(0, 0.0, &l2_wire(eapol::ETHERTYPE, &payload));
        assert_eq!(titles(&detail), ["Ethernet II", "EAPOL"]);
        let layer = &detail.layers[1];
        assert_eq!(value(layer, "Packet type"), "3 · EAPOL-Key");
        assert_eq!(value(layer, "Replay counter"), "42");
    }

    #[test]
    fn dissects_http() {
        // SP-018
        let detail = dissect(
            0,
            0.0,
            &tcp_wire(50_000, 80, b"GET /status HTTP/1.1\r\nHost: ecu\r\n\r\n"),
        );
        assert_eq!(titles(&detail), ["Ethernet II", "IPv4", "TCP", "HTTP"]);
        let layer = &detail.layers[3];
        assert_eq!(value(layer, "Start line"), "GET /status HTTP/1.1");
        assert_eq!(value(layer, "Host"), "ecu");
    }

    #[test]
    fn dissects_tls() {
        let payload = tls::build_client_hello("ecu.test", &["h2"]);
        let detail = dissect(0, 0.0, &tcp_wire(50_000, 443, &payload));
        assert_eq!(titles(&detail), ["Ethernet II", "IPv4", "TCP", "TLS"]);
        let layer = &detail.layers[3];
        assert_eq!(value(layer, "Handshake type"), "ClientHello");
        assert_eq!(value(layer, "SNI"), "ecu.test");
        assert_eq!(value(layer, "ALPN"), "h2");
    }

    #[test]
    fn dissects_ssh() {
        let detail = dissect(0, 0.0, &tcp_wire(50_000, 22, b"SSH-2.0-RadEAU\r\n"));
        assert_eq!(titles(&detail), ["Ethernet II", "IPv4", "TCP", "SSH"]);
        let layer = &detail.layers[3];
        assert_eq!(layer.summary, "SSH-2.0-RadEAU");
        assert_eq!(value(layer, "Banner"), "SSH-2.0-RadEAU");
    }

    #[test]
    fn dissects_sctp() {
        let mut chunks = Vec::new();
        sctp::build_data_chunk(7, 1, 2, 3, 4, &[5], &mut chunks);
        let mut payload = Vec::new();
        sctp::build(5000, 5001, 9, 10, &chunks, &mut payload);
        let detail = dissect(0, 0.0, &ipv4_wire(132, &payload));
        assert_eq!(titles(&detail), ["Ethernet II", "IPv4", "SCTP"]);
        let layer = &detail.layers[2];
        assert_eq!(value(layer, "Source port"), "5000");
        assert_eq!(value(layer, "Destination port"), "5001");
        assert!(value(layer, "Chunk 1").contains("TSN 1 stream 2 PPID 4"));
    }

    #[test]
    fn dissects_tftp() {
        let detail = dissect(0, 0.0, &udp_wire(50_000, 69, b"\0\x01boot.bin\0octet\0"));
        assert_eq!(titles(&detail), ["Ethernet II", "IPv4", "UDP", "TFTP"]);
        let layer = &detail.layers[3];
        assert_eq!(value(layer, "Opcode"), "1 · RRQ");
        assert_eq!(value(layer, "Details"), "boot.bin · octet");
    }

    #[test]
    fn dissects_snmp() {
        let payload = [
            0x30, 0x26, 0x02, 0x01, 0x01, 0x04, 0x06, b'p', b'u', b'b', b'l', b'i', b'c', 0xa0,
            0x19, 0x02, 0x01, 0x7b, 0x02, 0x01, 0, 0x02, 0x01, 0, 0x30, 0x0e, 0x30, 0x0c, 0x06,
            0x08, 0x2b, 0x06, 0x01, 0x02, 0x01, 0x01, 0x01, 0, 0x05, 0,
        ];
        let detail = dissect(0, 0.0, &udp_wire(50_000, 161, &payload));
        assert_eq!(titles(&detail), ["Ethernet II", "IPv4", "UDP", "SNMP"]);
        let layer = &detail.layers[3];
        assert_eq!(value(layer, "Community"), "public");
        assert_eq!(value(layer, "Request ID"), "123");
        assert_eq!(value(layer, "PDU type"), "0xA0 · GetRequest");
    }

    #[test]
    fn dissects_gptp_sync() {
        let mut payload = Vec::new();
        gptp::build(
            &GptpMessage {
                msg_type: gptp::MSG_SYNC,
                domain: 0,
                sequence_id: 0x1234,
                correction_ns: -2,
                origin_timestamp_ns: Some(5_000_000_007),
            },
            &mut payload,
        );
        let mut wire = Vec::new();
        EthernetFrame::build(
            gptp::GPTP_MULTICAST,
            [2, 0x52, 0x41, 0x44, 0, 1],
            ethernet::ETHERTYPE_GPTP,
            &payload,
            &mut wire,
        );
        let detail = dissect(0, 0.0, &wire);
        assert_eq!(detail.layers[1].summary, "Sync · domain 0 · sequence 4660");
        assert_eq!(
            detail.layers[1]
                .fields
                .iter()
                .find(|field| field.name == "Sequence ID")
                .expect("sequence field")
                .offset,
            44
        );
        assert_eq!(detail.payload_offset, wire.len());
    }

    /// Regression vector: a real SOME/IP event captured from the live
    /// `ecu-netsim` monitor link (RadarTargets 0x1102, broadcast dst).
    #[test]
    fn dissects_live_netsim_event_capture() {
        let hex = "01005e7fffff02524144000208004500008c8b7640004011a4b50a2a000cffffffff771a771a0078b7b611028001000000680002136e01010200a6f266068a651be5417bfaaf0837136bfbfc46f1ed0e5c41ebc6a283f2203fd01e7c1230";
        let mut wire: Vec<u8> = (0..hex.len() / 2)
            .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).expect("hex"))
            .collect();
        wire.resize(154, 0); // captured frame is 154 bytes; tail is payload noise
        let detail = dissect(0, 0.0, &wire);
        let protocols: Vec<_> = detail.layers.iter().map(|l| l.protocol.as_str()).collect();
        assert_eq!(
            protocols,
            ["Ethernet II", "IPv4", "UDP", "SOME/IP"],
            "layers: {:?}",
            detail
                .layers
                .iter()
                .map(|l| (l.protocol.clone(), l.summary.clone()))
                .collect::<Vec<_>>()
        );
        assert_eq!(detail.layers[3].fields[0].value, "0x1102");
        assert_eq!(detail.payload_offset, 58);
    }

    #[test]
    fn malformed_tail_is_a_layer_not_an_error() {
        let mut wire = someip_wire(&[1, 2], 0x1101, 0x8001);
        wire.truncate(55);
        let detail = dissect(0, 0.0, &wire);
        assert_eq!(
            detail.layers.last().map(|layer| layer.summary.as_str()),
            Some("malformed: truncated")
        );
    }

    #[test]
    fn ring_distinguishes_evicted_and_unknown() {
        let mut ring = FrameRing::with_limits(1, 100);
        ring.push(test_frame(0), vec![1]);
        ring.push(test_frame(1), vec![2]);
        assert_eq!(
            ring.detail(0, None).unwrap_err(),
            "frame no longer buffered"
        );
        assert_eq!(ring.detail(2, None).unwrap_err(), "unknown frame");
    }

    #[test]
    fn ring_evicts_for_byte_cap() {
        let mut ring = FrameRing::with_limits(10, 3);
        ring.push(test_frame(0), vec![1, 2]);
        ring.push(test_frame(1), vec![3, 4]);
        assert_eq!(
            ring.detail(0, None).unwrap_err(),
            "frame no longer buffered"
        );
        assert!(ring.detail(1, None).is_ok());
    }

    fn field_of<'a>(layer: &'a FrameLayer, name: &str) -> &'a FrameField {
        layer
            .fields
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("field {name} missing"))
    }

    // Review R1b-3a: hex rendering is byte-identical to the per-byte format!
    // it replaced, without one allocation per byte.
    #[test]
    fn hex_helpers_match_reference_formatting() {
        let bytes: Vec<u8> = (0..=255u8).collect();
        let spaced: Vec<String> = bytes.iter().map(|b| format!("{b:02X}")).collect();
        assert_eq!(hex(&bytes), spaced.join(" "));
        assert_eq!(hex_compact(&bytes), spaced.concat());
        assert_eq!(hex(&[]), "");
        let detail = dissect(0, 0.0, &udp_wire(1, 2, &[0xde, 0xad]));
        assert!(detail.bytes.ends_with("DEAD"));
        assert_eq!(detail.bytes.len(), detail.wire_len * 2);
    }

    // Review R1b-2b: the codec rejects hlen > 16 (honest Data layer), and at
    // the 16-byte boundary the Client MAC highlight covers exactly chaddr.
    #[test]
    fn dhcp_client_mac_length_is_bounded_by_chaddr() {
        let mut payload = Vec::new();
        dhcp::build_discover(0x1234_5678, [0, 1, 2, 3, 4, 5], &mut payload);
        payload[2] = 16; // hlen at the chaddr size
        let detail = dissect(0, 0.0, &udp_wire(68, 67, &payload));
        assert_eq!(field_of(&detail.layers[3], "Client MAC").len, 16);
        payload[2] = 17;
        let detail = dissect(0, 0.0, &udp_wire(68, 67, &payload));
        assert_eq!(titles(&detail), ["Ethernet II", "IPv4", "UDP", "Data"]);
    }

    // Review R1b-2a: each IGMPv3 group record highlights its own bytes.
    #[test]
    fn igmpv3_group_records_carry_their_own_offsets() {
        let records = [
            igmp::IgmpGroupRecord {
                record_type: 1,
                multicast_address: [239, 1, 1, 1],
                sources: vec![[10, 0, 0, 1], [10, 0, 0, 2]],
                auxiliary_data: vec![],
            },
            igmp::IgmpGroupRecord {
                record_type: 2,
                multicast_address: [239, 2, 2, 2],
                sources: vec![],
                auxiliary_data: vec![0xaa, 0xbb, 0xcc, 0xdd],
            },
        ];
        let mut payload = Vec::new();
        igmp::build_v3_report(&records, &mut payload);
        let detail = dissect(0, 0.0, &ipv4_wire(2, &payload));
        let layer = &detail.layers[2];
        let first = field_of(layer, "Group record 1");
        let second = field_of(layer, "Group record 2");
        assert_eq!(first.len, 8 + 2 * 4);
        assert_eq!(second.offset, first.offset + first.len);
        assert_eq!(second.len, 8 + 4);
    }

    // Review R1b-3b: the banner field is the banner line, not the segment.
    #[test]
    fn ssh_banner_field_stops_at_the_line_end() {
        let mut payload = b"SSH-2.0-RadEAU\r\n".to_vec();
        payload.extend_from_slice(&[0, 0, 0, 12, 4, 20, 0xff, 0xfe]);
        let detail = dissect(0, 0.0, &tcp_wire(50_000, 22, &payload));
        let banner = field_of(&detail.layers[3], "Banner");
        assert_eq!(banner.value, "SSH-2.0-RadEAU");
        assert_eq!(banner.len, 16);
    }

    // Review R1b-3d: header, SNI and ALPN fields point at their bytes.
    #[test]
    fn http_and_tls_fields_point_at_their_bytes() {
        let http = b"GET /status HTTP/1.1\r\nHost: ecu\r\nAccept: */*\r\n\r\n";
        let wire = tcp_wire(50_000, 80, http);
        let detail = dissect(0, 0.0, &wire);
        let host = field_of(&detail.layers[3], "Host");
        assert_eq!(&wire[host.offset..host.offset + host.len], b"Host: ecu");
        let accept = field_of(&detail.layers[3], "Accept");
        assert_eq!(
            &wire[accept.offset..accept.offset + accept.len],
            b"Accept: */*"
        );

        let hello = tls::build_client_hello("ecu.test", &["h2"]);
        let wire = tcp_wire(50_000, 443, &hello);
        let detail = dissect(0, 0.0, &wire);
        let layer = &detail.layers[3];
        let sni = field_of(layer, "SNI");
        assert_eq!(&wire[sni.offset..sni.offset + sni.len], b"ecu.test");
        let alpn = field_of(layer, "ALPN");
        assert_eq!(&wire[alpn.offset..alpn.offset + alpn.len], b"h2");
        assert_eq!(field_of(layer, "Cipher-suite count").len, 2);
    }

    // Review R1b-3e: every TLS handshake shows its type as a field.
    #[test]
    fn tls_other_handshakes_show_their_type() {
        // Handshake record carrying a Finished (20) message with a 1-byte body.
        let payload = [22, 3, 3, 0, 5, 20, 0, 0, 1, 0];
        let detail = dissect(0, 0.0, &tcp_wire(50_000, 443, &payload));
        let layer = &detail.layers[3];
        assert_eq!(field_of(layer, "Handshake type").value, layer.summary);
    }

    // Review R1b-3c: every prefix of a valid frame dissects without panicking
    // and ends in an honest layer, for the protocols that only had a happy path.
    #[test]
    fn truncated_application_payloads_never_panic() {
        let mut chunks = Vec::new();
        sctp::build_data_chunk(7, 1, 2, 3, 4, &[5], &mut chunks);
        let mut sctp_payload = Vec::new();
        sctp::build(5000, 5001, 9, 10, &chunks, &mut sctp_payload);
        type WireOf = Box<dyn Fn(&[u8]) -> Vec<u8>>;
        let cases: Vec<(&str, WireOf, Vec<u8>)> = vec![
            (
                "HTTP",
                Box::new(|p| tcp_wire(50_000, 80, p)),
                b"GET /status HTTP/1.1\r\nHost: ecu\r\n\r\n".to_vec(),
            ),
            (
                "TLS",
                Box::new(|p| tcp_wire(50_000, 443, p)),
                tls::build_client_hello("ecu.test", &["h2"]),
            ),
            (
                "SSH",
                Box::new(|p| tcp_wire(50_000, 22, p)),
                b"SSH-2.0-RadEAU\r\n".to_vec(),
            ),
            (
                "LLDP",
                Box::new(|p| l2_wire(lldp::ETHERTYPE, p)),
                lldp::build([0, 1, 2, 3, 4, 5], "eth0", 120, "ecu"),
            ),
            (
                "AVTP",
                Box::new(|p| l2_wire(avtp::ETHERTYPE, p)),
                avtp::build_aaf(7, 2, 3, 4, 5, 2, 24, &[1, 2]),
            ),
            (
                "MACsec",
                Box::new(|p| l2_wire(macsec::ETHERTYPE, p)),
                vec![0x2e, 0x12, 0, 0, 0, 7, 1, 2, 3, 4, 5, 6, 0, 9],
            ),
            (
                "EAPOL",
                Box::new(|p| l2_wire(eapol::ETHERTYPE, p)),
                vec![2, 3, 0, 13, 2, 0x13, 0xca, 0, 16, 0, 0, 0, 0, 0, 0, 0, 42],
            ),
            ("SCTP", Box::new(|p| ipv4_wire(132, p)), sctp_payload),
        ];
        for (name, wire_of, full) in cases {
            for cut in 0..full.len() {
                let detail = dissect(0, 0.0, &wire_of(&full[..cut]));
                let last = detail
                    .layers
                    .last()
                    .unwrap_or_else(|| panic!("{name} cut {cut}: no layers"));
                assert!(
                    !last.protocol.is_empty(),
                    "{name} cut {cut}: empty last layer"
                );
                assert_eq!(detail.bytes.len(), detail.wire_len * 2, "{name} cut {cut}");
            }
        }
    }
}
