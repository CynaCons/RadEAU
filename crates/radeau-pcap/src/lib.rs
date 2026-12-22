//! Bounded, incremental pcap/pcapng parsing without libpcap (CP-002, CP-009).

pub mod canlog;

use std::fmt;
use std::io::{self, Write};

pub const DIR_TX: u8 = 0;
pub const DIR_RX: u8 = 1;
pub const DIR_UNKNOWN: u8 = 2;
pub const MAX_RECORD_LEN: usize = 256 * 1024;
// Enough for the largest supported packet plus the EPB block header/trailer,
// fixed body, direction option, and end option.
const BLOCK_HEADER_LEN: usize = 44;
const MAX_BUFFER_LEN: usize = MAX_RECORD_LEN + BLOCK_HEADER_LEN;
const MAX_PUSH_SLACK: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub ts_ns: u64,
    pub dir: u8,
    pub interface: u16,
    pub caplen_truncated: bool,
    /// CP-026: the frame's length on the wire (pcap `orig_len`). `wire` holds
    /// the captured bytes, which are fewer when the capture cut the frame to
    /// its snap length; sizes and data rates use this length.
    pub orig_len: u32,
    /// True only for pcapng Simple Packet Blocks, which carry no timestamp.
    /// In that case `ts_ns` is the preceding packet timestamp (or zero when
    /// there is no preceding packet).
    pub ts_reused: bool,
    /// CP-038: the link type the frame was captured with. Frames of every
    /// supported link type reach callers as Ethernet II: a cooked (SLL, SLL2),
    /// raw IP or loopback frame gets a synthesised 14-byte Ethernet header,
    /// and `orig_len` is then the Ethernet-equivalent length on the wire.
    pub link_type: u16,
    /// CN-005: the CAN channel of the capture interface, 0 for other frames.
    pub channel: u8,
    /// CP-039: the pcapng EPB comment (`opt_comment`), if any.
    pub comment: Option<String>,
    pub wire: Vec<u8>,
}

/// CP-041: one capture interface as the file describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceSummary {
    pub name: String,
    pub link_type: u16,
    /// pcapng section number, from 0 (always 0 for classic pcap).
    pub section: u32,
}

pub const LINKTYPE_NULL: u16 = 0;
pub const LINKTYPE_ETHERNET: u16 = 1;
pub const LINKTYPE_RAW: u16 = 101;
pub const LINKTYPE_LOOP: u16 = 108;
pub const LINKTYPE_LINUX_SLL: u16 = 113;
pub const LINKTYPE_IPV4: u16 = 228;
pub const LINKTYPE_IPV6: u16 = 229;
pub const LINKTYPE_LIN: u16 = 212;
pub const LINKTYPE_SOCKETCAN: u16 = 227;
pub const LINKTYPE_LINUX_SLL2: u16 = 276;

/// CP-038: link types read: Ethernet-like ones as Ethernet II, and CAN
/// (CN-005) as its own records.
pub fn link_supported(link: u16) -> bool {
    matches!(
        link,
        LINKTYPE_NULL
            | LINKTYPE_ETHERNET
            | LINKTYPE_RAW
            | LINKTYPE_LOOP
            | LINKTYPE_LINUX_SLL
            | LINKTYPE_IPV4
            | LINKTYPE_IPV6
            | LINKTYPE_LINUX_SLL2
            | LINKTYPE_SOCKETCAN
    )
}

/// CP-041: a short name for a link type, as Wireshark names it.
pub fn link_name(link: u16) -> String {
    match link {
        LINKTYPE_NULL => "BSD loopback (NULL)".into(),
        LINKTYPE_ETHERNET => "Ethernet".into(),
        LINKTYPE_RAW => "Raw IP".into(),
        LINKTYPE_LOOP => "OpenBSD loopback (LOOP)".into(),
        LINKTYPE_LINUX_SLL => "Linux cooked capture v1 (SLL)".into(),
        LINKTYPE_IPV4 => "Raw IPv4".into(),
        LINKTYPE_IPV6 => "Raw IPv6".into(),
        LINKTYPE_LINUX_SLL2 => "Linux cooked capture v2 (SLL2)".into(),
        105 => "IEEE 802.11".into(),
        127 => "IEEE 802.11 radiotap".into(),
        189 | 220 => "USB".into(),
        227 => "SocketCAN".into(),
        other => format!("link type {other}"),
    }
}

const ETHERTYPE_IPV4: [u8; 2] = [0x08, 0x00];
const ETHERTYPE_IPV6: [u8; 2] = [0x86, 0xdd];

fn ip_ethertype(payload: &[u8]) -> [u8; 2] {
    match payload.first().map(|b| b >> 4) {
        Some(6) => ETHERTYPE_IPV6,
        _ => ETHERTYPE_IPV4,
    }
}

fn synthesise(dst: [u8; 6], src: [u8; 6], ethertype: [u8; 2], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(14 + payload.len());
    out.extend_from_slice(&dst);
    out.extend_from_slice(&src);
    out.extend_from_slice(&ethertype);
    out.extend_from_slice(payload);
    out
}

/// Linux cooked-capture packet type → (destination MAC guess, direction).
fn sll_packet_type(packet_type: u8, dir: u8) -> ([u8; 6], u8) {
    let dst = if packet_type == 1 { [0xff; 6] } else { [0; 6] };
    let derived = match packet_type {
        4 => DIR_TX,
        _ => DIR_RX,
    };
    (dst, if dir == DIR_UNKNOWN { derived } else { dir })
}

fn sll_source(hatype: u16, halen: u8, addr: &[u8]) -> [u8; 6] {
    let mut src = [0u8; 6];
    // ARPHRD_ETHER (1) and ARPHRD_LOOPBACK (772) carry a MAC address.
    if matches!(hatype, 1 | 772) && halen as usize >= 6 && addr.len() >= 6 {
        src.copy_from_slice(&addr[..6]);
    }
    src
}

/// CN-002: Linux pads a CAN record to 16 or 72 bytes; keep header and data.
fn strip_can_padding(record: &mut Record) {
    let [_, _, _, _, len, ..] = record.wire[..] else {
        return;
    };
    // A remote frame states a length and carries no data.
    let data = if record.wire[0] & 0x40 != 0 {
        0
    } else {
        usize::from(len)
    };
    let end = 8 + data;
    if data <= 64 && record.wire.len() > end {
        record.wire.truncate(end);
        record.orig_len = end as u32;
    }
}

/// CP-038: rewrites `record` to Ethernet II. False when its link type is not
/// read (the caller skips and counts it) or the link header is cut.
fn to_ethernet(record: &mut Record) -> bool {
    let wire = &record.wire;
    let (bytes, link_header) = match record.link_type {
        LINKTYPE_ETHERNET => return true,
        LINKTYPE_SOCKETCAN => {
            strip_can_padding(record);
            return true;
        }
        LINKTYPE_LINUX_SLL => {
            if wire.len() < 16 {
                return false;
            }
            let packet_type = wire[1];
            let hatype = u16::from_be_bytes([wire[2], wire[3]]);
            let halen = u16::from_be_bytes([wire[4], wire[5]]).min(8) as u8;
            let src = sll_source(hatype, halen, &wire[6..14]);
            let (dst, dir) = sll_packet_type(packet_type, record.dir);
            record.dir = dir;
            (synthesise(dst, src, [wire[14], wire[15]], &wire[16..]), 16)
        }
        LINKTYPE_LINUX_SLL2 => {
            if wire.len() < 20 {
                return false;
            }
            let hatype = u16::from_be_bytes([wire[8], wire[9]]);
            let packet_type = wire[10];
            let src = sll_source(hatype, wire[11].min(8), &wire[12..20]);
            let (dst, dir) = sll_packet_type(packet_type, record.dir);
            record.dir = dir;
            (synthesise(dst, src, [wire[0], wire[1]], &wire[20..]), 20)
        }
        LINKTYPE_RAW => (synthesise([0; 6], [0; 6], ip_ethertype(wire), wire), 0),
        LINKTYPE_IPV4 => (synthesise([0; 6], [0; 6], ETHERTYPE_IPV4, wire), 0),
        LINKTYPE_IPV6 => (synthesise([0; 6], [0; 6], ETHERTYPE_IPV6, wire), 0),
        LINKTYPE_NULL | LINKTYPE_LOOP => {
            if wire.len() < 4 {
                return false;
            }
            // The address family is in the writer's byte order (NULL) or
            // network order (LOOP); the IP version nibble is unambiguous.
            (
                synthesise([0; 6], [0; 6], ip_ethertype(&wire[4..]), &wire[4..]),
                4,
            )
        }
        _ => return false,
    };
    record.orig_len = (record.orig_len as usize)
        .saturating_sub(link_header)
        .saturating_add(14)
        .max(bytes.len()) as u32;
    record.wire = bytes;
    true
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PcapError {
    Invalid(String),
    UnsupportedLinkType(u16),
    Ended { cut: bool },
    Io(String),
}
impl fmt::Display for PcapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "invalid capture: {s}"),
            Self::UnsupportedLinkType(n) => write!(f, "unsupported link type {n}"),
            Self::Ended { cut } => {
                write!(f, "capture ended{}", if *cut { " (truncated)" } else { "" })
            }
            Self::Io(s) => write!(f, "I/O: {s}"),
        }
    }
}
impl std::error::Error for PcapError {}

#[derive(Debug, Clone, Copy)]
enum Endian {
    Little,
    Big,
}
impl Endian {
    fn u16(self, b: &[u8]) -> u16 {
        let a = [b[0], b[1]];
        match self {
            Self::Little => u16::from_le_bytes(a),
            Self::Big => u16::from_be_bytes(a),
        }
    }
    fn u32(self, b: &[u8]) -> u32 {
        let a = [b[0], b[1], b[2], b[3]];
        match self {
            Self::Little => u32::from_le_bytes(a),
            Self::Big => u32::from_be_bytes(a),
        }
    }
}

#[derive(Debug, Clone)]
struct Interface {
    snaplen: u32,
    units_per_second: u64,
    /// CP-039: `if_tsoffset`, seconds added to every timestamp.
    ts_offset_s: i64,
    link_type: u16,
}
#[derive(Debug)]
enum Format {
    Unknown,
    Classic {
        endian: Endian,
        nanos: bool,
        snaplen: u32,
        link: u16,
    },
    Ng {
        endian: Endian,
        interfaces: Vec<Interface>,
    },
}

#[derive(Debug)]
pub struct PcapReader {
    buf: Vec<u8>,
    offset: usize,
    format: Format,
    finished: bool,
    last_ts: Option<u64>,
    skip_remaining: usize,
    input_cut: bool,
    /// Stream bytes already consumed and dropped from `buf`.
    drained: u64,
    /// Stream offset of the block / record header the last packet came from.
    last_record_start: u64,
    /// The file header (classic) or every SHB / IDB block (pcapng), in stream
    /// order — fed before a mid-file offset, it lets a fresh reader resume there.
    header: Vec<u8>,
    section_comment: Option<String>,
    /// CP-041: every interface of every section, in file order.
    seen_interfaces: Vec<InterfaceSummary>,
    /// CN-005: the CAN interface of each channel, by channel number.
    can_channels: std::collections::BTreeMap<u8, String>,
    /// Sections seen minus one (the current section's number).
    section: u32,
    /// CP-038: frames skipped because their link type is not read, by link type.
    skipped: std::collections::BTreeMap<u16, u64>,
    /// CP-039: frames above `MAX_RECORD_LEN` delivered cut.
    oversize_cut: u64,
    comments: u64,
}
impl Default for PcapReader {
    fn default() -> Self {
        Self::new()
    }
}
impl PcapReader {
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            offset: 0,
            format: Format::Unknown,
            finished: false,
            last_ts: None,
            skip_remaining: 0,
            input_cut: false,
            drained: 0,
            last_record_start: 0,
            header: Vec::new(),
            section_comment: None,
            seen_interfaces: Vec::new(),
            can_channels: std::collections::BTreeMap::new(),
            section: 0,
            skipped: std::collections::BTreeMap::new(),
            oversize_cut: 0,
            comments: 0,
        }
    }

    /// CP-041: every interface of every section read so far.
    pub fn interfaces(&self) -> &[InterfaceSummary] {
        &self.seen_interfaces
    }

    /// CN-005: the name of the capture interface of each CAN channel.
    pub fn can_channels(&self) -> &std::collections::BTreeMap<u8, String> {
        &self.can_channels
    }

    /// The channel of the CAN interface `name`: the number in `can<N>` when
    /// it is free, else the lowest free one. A name keeps its channel across
    /// pcapng sections.
    fn can_channel(&mut self, name: &str) -> u8 {
        if let Some((&channel, _)) = self.can_channels.iter().find(|(_, n)| *n == name) {
            return channel;
        }
        let numbered = name
            .strip_prefix("can")
            .and_then(|n| n.parse().ok())
            .filter(|n| !self.can_channels.contains_key(n));
        let channel = numbered
            .or_else(|| (0..=u8::MAX).find(|n| !self.can_channels.contains_key(n)))
            .unwrap_or(u8::MAX);
        self.can_channels.insert(channel, name.to_string());
        channel
    }

    /// CP-038: frames skipped so far because of their link type, by link type.
    pub fn skipped_by_link_type(&self) -> &std::collections::BTreeMap<u16, u64> {
        &self.skipped
    }

    /// CP-039: frames above 256 KiB that were delivered cut.
    pub fn oversize_cut(&self) -> u64 {
        self.oversize_cut
    }

    /// CP-039: EPB comments read so far.
    pub fn comments(&self) -> u64 {
        self.comments
    }

    /// pcapng sections read so far (1 for classic pcap).
    pub fn sections(&self) -> u32 {
        if matches!(self.format, Format::Unknown) {
            0
        } else {
            self.section + 1
        }
    }

    /// Stream offset at which the last returned record's block starts. A fresh
    /// reader fed `header_bytes()[..n]` and then the stream from this offset
    /// (n = `header_bytes().len()` when the record was read) yields this record
    /// next — the replay seek index is built from it.
    pub fn last_record_offset(&self) -> u64 {
        self.last_record_start
    }

    /// Header blocks seen so far (classic header, or pcapng SHB + IDBs).
    pub fn header_bytes(&self) -> &[u8] {
        &self.header
    }

    /// The pcapng section comment (`opt_comment` of the last SHB), if any.
    pub fn section_comment(&self) -> Option<&str> {
        self.section_comment.as_deref()
    }

    /// Interface names of every section: pcapng `if_name` per IDB (or
    /// `if<n>`), `pcap` for classic.
    pub fn interface_names(&self) -> Vec<String> {
        self.seen_interfaces
            .iter()
            .map(|i| i.name.clone())
            .collect()
    }
    pub fn push(&mut self, mut bytes: &[u8]) {
        let skipped = bytes.len().min(self.skip_remaining);
        self.skip_remaining -= skipped;
        self.drained += skipped as u64;
        bytes = &bytes[skipped..];
        if self.offset > 0 {
            self.drained += self.offset as u64;
            self.buf.drain(..self.offset);
            self.offset = 0;
        }
        // The parser never needs more than one block (at most
        // MAX_BUFFER_LEN) unconsumed; callers push a chunk at a time when it
        // asks for more, so the buffer stays under one block plus one chunk.
        // A caller pushing far more than that is cut rather than buffered.
        let room = (MAX_BUFFER_LEN + MAX_PUSH_SLACK).saturating_sub(self.buf.len());
        self.buf.extend_from_slice(&bytes[..bytes.len().min(room)]);
        self.input_cut |= bytes.len() > room;
    }
    pub fn finish(&mut self) {
        self.finished = true;
    }
    fn available(&self) -> &[u8] {
        &self.buf[self.offset..]
    }
    fn need(&self) -> Result<Option<Record>, PcapError> {
        if self.input_cut
            || (self.finished && (self.skip_remaining > 0 || !self.available().is_empty()))
        {
            Err(PcapError::Ended { cut: true })
        } else if self.finished {
            Err(PcapError::Ended { cut: false })
        } else {
            Ok(None)
        }
    }
    /// The next frame, as Ethernet II (CP-038). Frames of a link type that
    /// is not read are skipped and counted, never an error.
    pub fn next_record(&mut self) -> Result<Option<Record>, PcapError> {
        loop {
            let Some(mut record) = self.next_raw()? else {
                return Ok(None);
            };
            if record.comment.is_some() {
                self.comments += 1;
            }
            if record.link_type == LINKTYPE_SOCKETCAN {
                record.channel = self.channel_of(record.interface);
            }
            if to_ethernet(&mut record) {
                return Ok(Some(record));
            }
            *self.skipped.entry(record.link_type).or_default() += 1;
        }
    }

    /// The CAN channel of interface `number` of the current section.
    fn channel_of(&self, number: u16) -> u8 {
        let name = self
            .seen_interfaces
            .iter()
            .filter(|i| i.section == self.section)
            .nth(usize::from(number))
            .map_or("can0", |i| {
                if i.name == "pcap" {
                    "can0"
                } else {
                    i.name.as_str()
                }
            });
        self.can_channels
            .iter()
            .find(|(_, n)| *n == name)
            .map_or(0, |(channel, _)| *channel)
    }

    /// Drops `n` bytes of the stream: buffered ones first, then incoming ones.
    fn skip_bytes(&mut self, n: usize) {
        let buffered = self.available().len().min(n);
        self.offset += buffered;
        self.skip_remaining += n - buffered;
    }

    fn next_raw(&mut self) -> Result<Option<Record>, PcapError> {
        loop {
            match &self.format {
                Format::Unknown => {
                    if self.available().len() < 4 {
                        return self.need();
                    }
                    let magic = &self.available()[..4];
                    let (endian, nanos, ng) = match magic {
                        [0xd4, 0xc3, 0xb2, 0xa1] => (Endian::Little, false, false),
                        [0xa1, 0xb2, 0xc3, 0xd4] => (Endian::Big, false, false),
                        [0x4d, 0x3c, 0xb2, 0xa1] => (Endian::Little, true, false),
                        [0xa1, 0xb2, 0x3c, 0x4d] => (Endian::Big, true, false),
                        [0x0a, 0x0d, 0x0d, 0x0a] => (Endian::Little, false, true),
                        _ => return Err(PcapError::Invalid("unrecognized magic".into())),
                    };
                    if ng {
                        if self.available().len() < 12 {
                            return self.need();
                        }
                        let bom = &self.available()[8..12];
                        let endian = match bom {
                            [0x4d, 0x3c, 0x2b, 0x1a] => Endian::Little,
                            [0x1a, 0x2b, 0x3c, 0x4d] => Endian::Big,
                            _ => return Err(PcapError::Invalid("pcapng byte-order magic".into())),
                        };
                        self.format = Format::Ng {
                            endian,
                            interfaces: Vec::new(),
                        };
                    } else {
                        if self.available().len() < 24 {
                            return self.need();
                        }
                        let h = self.available();
                        if endian.u16(&h[4..6]) != 2 {
                            return Err(PcapError::Invalid("classic version".into()));
                        }
                        let snaplen = endian.u32(&h[16..20]);
                        let link = endian.u32(&h[20..24]) as u16;
                        let mut head = [0u8; 24];
                        head.copy_from_slice(&h[..24]);
                        self.seen_interfaces.push(InterfaceSummary {
                            name: "pcap".into(),
                            link_type: link,
                            section: 0,
                        });
                        if link == LINKTYPE_SOCKETCAN {
                            self.can_channel("can0");
                        }
                        self.header.extend_from_slice(&head);
                        self.offset += 24;
                        self.format = Format::Classic {
                            endian,
                            nanos,
                            snaplen,
                            link,
                        };
                    }
                }
                Format::Classic {
                    endian,
                    nanos,
                    snaplen,
                    link,
                } => {
                    let endian = *endian;
                    let nanos = *nanos;
                    let snaplen = *snaplen;
                    let link = *link;
                    if self.available().len() < 16 {
                        return self.need();
                    }
                    let h = self.available();
                    let sec = u64::from(endian.u32(&h[0..4]));
                    let frac = u64::from(endian.u32(&h[4..8]));
                    let cap = endian.u32(&h[8..12]) as usize;
                    let orig = endian.u32(&h[12..16]) as usize;
                    // CP-039: a record above 256 KiB is delivered cut to
                    // 256 KiB (its length on the wire kept), the rest skipped.
                    let kept = cap.min(MAX_RECORD_LEN);
                    if self.available().len() < 16 + kept {
                        return self.need();
                    }
                    let ts_ns = sec.saturating_mul(1_000_000_000).saturating_add(if nanos {
                        frac
                    } else {
                        frac.saturating_mul(1_000)
                    });
                    let wire = self.available()[16..16 + kept].to_vec();
                    self.last_record_start = self.drained + self.offset as u64;
                    self.offset += 16 + kept;
                    if kept < cap {
                        self.oversize_cut += 1;
                        self.skip_bytes(cap - kept);
                    }
                    self.last_ts = Some(ts_ns);
                    return Ok(Some(Record {
                        ts_ns,
                        dir: DIR_UNKNOWN,
                        interface: 0,
                        caplen_truncated: kept < orig || cap as u32 > snaplen,
                        orig_len: orig.max(cap) as u32,
                        ts_reused: false,
                        link_type: link,
                        channel: 0,
                        comment: None,
                        wire,
                    }));
                }
                Format::Ng { endian, .. } => {
                    let mut endian = *endian;
                    if self.available().len() < 12 {
                        return self.need();
                    }
                    let b = self.available();
                    let is_shb = b[..4] == [0x0a, 0x0d, 0x0d, 0x0a];
                    if is_shb {
                        endian = match &b[8..12] {
                            [0x4d, 0x3c, 0x2b, 0x1a] => Endian::Little,
                            [0x1a, 0x2b, 0x3c, 0x4d] => Endian::Big,
                            _ => return Err(PcapError::Invalid("pcapng byte-order magic".into())),
                        };
                    }
                    let kind = if is_shb {
                        0x0a0d_0d0a
                    } else {
                        endian.u32(&b[0..4])
                    };
                    let len = endian.u32(&b[4..8]) as usize;
                    if len < 12 || !len.is_multiple_of(4) {
                        return Err(PcapError::Invalid(format!("pcapng block length {len}")));
                    }
                    if !matches!(kind, 0x0a0d_0d0a | 1 | 3 | 6) && len > MAX_BUFFER_LEN {
                        let consumed = self.available().len().min(len);
                        self.offset += consumed;
                        self.skip_remaining = len - consumed;
                        if self.skip_remaining > 0 {
                            return self.need();
                        }
                        continue;
                    }
                    if kind == 6 && len > MAX_BUFFER_LEN {
                        // CP-039: an EPB above 256 KiB (segmentation offload)
                        // is delivered cut; its options are not read.
                        return self.oversize_epb(endian, len);
                    }
                    if len > MAX_BUFFER_LEN {
                        return Err(PcapError::Ended { cut: true });
                    }
                    if b.len() < len {
                        return self.need();
                    }
                    if endian.u32(&b[len - 4..len]) as usize != len {
                        return Err(PcapError::Invalid("pcapng trailing block length".into()));
                    }
                    let block = b[..len].to_vec();
                    let block_start = self.drained + self.offset as u64;
                    self.offset += len;
                    match kind {
                        0x0a0d_0d0a => {
                            if len < 28 {
                                return Err(PcapError::Invalid("short section header".into()));
                            }
                            let next_endian = endian;
                            if !self.seen_interfaces.is_empty() || self.section_started() {
                                self.section += 1;
                            }
                            self.format = Format::Ng {
                                endian: next_endian,
                                interfaces: Vec::new(),
                            };
                            self.section_comment = options(&block[24..len - 4], endian)?
                                .into_iter()
                                .find(|(code, _)| *code == 1)
                                .map(|(_, v)| String::from_utf8_lossy(v).into_owned());
                            // A new section restarts the header a resume needs.
                            self.header.clear();
                            self.header.extend_from_slice(&block);
                        }
                        1 => {
                            if len < 20 {
                                return Err(PcapError::Invalid("short IDB".into()));
                            }
                            let link = endian.u16(&block[8..10]);
                            let snaplen = endian.u32(&block[12..16]);
                            let mut units = 1_000_000u64;
                            let mut name = None;
                            let mut ts_offset_s = 0i64;
                            for (code, value) in options(&block[16..len - 4], endian)? {
                                match code {
                                    2 => name = Some(String::from_utf8_lossy(value).into_owned()),
                                    9 if !value.is_empty() => {
                                        let r = value[0];
                                        units = if r & 0x80 == 0 {
                                            10u64.checked_pow(u32::from(r)).unwrap_or(u64::MAX)
                                        } else {
                                            1u64.checked_shl(u32::from(r & 0x7f))
                                                .unwrap_or(u64::MAX)
                                        };
                                    }
                                    14 if value.len() >= 8 => {
                                        let mut raw = [0u8; 8];
                                        raw.copy_from_slice(&value[..8]);
                                        ts_offset_s = match endian {
                                            Endian::Little => i64::from_le_bytes(raw),
                                            Endian::Big => i64::from_be_bytes(raw),
                                        };
                                    }
                                    _ => {}
                                }
                            }
                            let section = self.section;
                            if let Format::Ng { interfaces, .. } = &mut self.format {
                                let number = interfaces.len();
                                interfaces.push(Interface {
                                    snaplen,
                                    units_per_second: units.max(1),
                                    ts_offset_s,
                                    link_type: link,
                                });
                                let name = name.unwrap_or_else(|| format!("if{number}"));
                                if link == LINKTYPE_SOCKETCAN {
                                    self.can_channel(&name);
                                }
                                self.seen_interfaces.push(InterfaceSummary {
                                    name,
                                    link_type: link,
                                    section,
                                });
                            }
                            self.header.extend_from_slice(&block);
                        }
                        6 => {
                            if len < 32 {
                                return Err(PcapError::Invalid("short EPB".into()));
                            }
                            let iface = endian.u32(&block[8..12]) as usize;
                            if iface > u16::MAX as usize {
                                return Err(PcapError::Invalid(format!(
                                    "interface id {iface} exceeds u16"
                                )));
                            }
                            let ticks = (u64::from(endian.u32(&block[12..16])) << 32)
                                | u64::from(endian.u32(&block[16..20]));
                            let cap = endian.u32(&block[20..24]) as usize;
                            let orig = endian.u32(&block[24..28]) as usize;
                            let padded = (cap + 3) & !3;
                            if 28 + padded + 4 > len {
                                return Err(PcapError::Ended { cut: true });
                            }
                            let iface_info = self.ng_interface(iface)?;
                            let mut dir = DIR_UNKNOWN;
                            let mut comment = None;
                            for (code, value) in options(&block[28 + padded..len - 4], endian)? {
                                if code == 2 && value.len() >= 4 {
                                    dir = match endian.u32(value) & 3 {
                                        1 => DIR_RX,
                                        2 => DIR_TX,
                                        _ => DIR_UNKNOWN,
                                    };
                                } else if code == 1 {
                                    comment = Some(String::from_utf8_lossy(value).into_owned());
                                }
                            }
                            let ts_ns = ng_ts_ns(ticks, &iface_info);
                            let kept = cap.min(MAX_RECORD_LEN);
                            if kept < cap {
                                self.oversize_cut += 1;
                            }
                            let wire = block[28..28 + kept].to_vec();
                            self.last_ts = Some(ts_ns);
                            self.last_record_start = block_start;
                            return Ok(Some(Record {
                                ts_ns,
                                dir,
                                interface: iface as u16,
                                caplen_truncated: kept < orig || cap as u32 > iface_info.snaplen,
                                orig_len: orig.max(cap) as u32,
                                ts_reused: false,
                                link_type: iface_info.link_type,
                                channel: 0,
                                comment,
                                wire,
                            }));
                        }
                        3 => {
                            if len < 16 {
                                return Err(PcapError::Invalid("short SPB".into()));
                            }
                            let orig = endian.u32(&block[8..12]) as usize;
                            let data_area = len - 16;
                            let (snaplen, link_type) = match &self.format {
                                Format::Ng { interfaces, .. } => interfaces
                                    .first()
                                    .map(|i| (i.snaplen as usize, i.link_type))
                                    .ok_or_else(|| {
                                        PcapError::Invalid(
                                            "SPB before interface description".into(),
                                        )
                                    })?,
                                _ => unreachable!(),
                            };
                            let cap = orig.min(snaplen);
                            if cap > MAX_RECORD_LEN {
                                return Err(PcapError::Ended { cut: true });
                            }
                            let padded = cap
                                .checked_add(3)
                                .map(|n| n & !3)
                                .ok_or(PcapError::Ended { cut: true })?;
                            if padded != data_area {
                                return Err(PcapError::Ended { cut: true });
                            }
                            self.last_record_start = block_start;
                            return Ok(Some(Record {
                                channel: 0,
                                ts_ns: self.last_ts.unwrap_or(0),
                                dir: DIR_UNKNOWN,
                                interface: 0,
                                caplen_truncated: cap < orig,
                                orig_len: orig.max(cap) as u32,
                                ts_reused: true,
                                link_type,
                                comment: None,
                                wire: block[12..12 + cap].to_vec(),
                            }));
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

fn ng_ts_ns(ticks: u64, iface: &Interface) -> u64 {
    let ns = ((u128::from(ticks) * 1_000_000_000u128) / u128::from(iface.units_per_second))
        .min(u128::from(u64::MAX)) as u64;
    let offset_ns = i128::from(iface.ts_offset_s) * 1_000_000_000;
    u64::try_from((i128::from(ns) + offset_ns).max(0)).unwrap_or(u64::MAX)
}

impl PcapReader {
    fn section_started(&self) -> bool {
        !self.header.is_empty()
    }

    fn ng_interface(&self, iface: usize) -> Result<Interface, PcapError> {
        match &self.format {
            Format::Ng { interfaces, .. } => interfaces
                .get(iface)
                .cloned()
                .ok_or_else(|| PcapError::Invalid(format!("unknown interface {iface}"))),
            _ => unreachable!(),
        }
    }

    /// CP-039: an EPB longer than the buffer: deliver its first
    /// `MAX_RECORD_LEN` bytes with the original length, skip the rest.
    fn oversize_epb(&mut self, endian: Endian, len: usize) -> Result<Option<Record>, PcapError> {
        let head = 28 + MAX_RECORD_LEN;
        if self.available().len() < head {
            return self.need();
        }
        let b = self.available();
        let iface = endian.u32(&b[8..12]) as usize;
        if iface > u16::MAX as usize {
            return Err(PcapError::Invalid(format!(
                "interface id {iface} exceeds u16"
            )));
        }
        let ticks = (u64::from(endian.u32(&b[12..16])) << 32) | u64::from(endian.u32(&b[16..20]));
        let cap = endian.u32(&b[20..24]) as usize;
        let orig = endian.u32(&b[24..28]) as usize;
        if cap < MAX_RECORD_LEN || 28 + ((cap + 3) & !3) + 4 > len {
            return Err(PcapError::Invalid("pcapng EPB length".into()));
        }
        let wire = b[28..head].to_vec();
        let iface_info = self.ng_interface(iface)?;
        let ts_ns = ng_ts_ns(ticks, &iface_info);
        self.last_record_start = self.drained + self.offset as u64;
        self.offset += head;
        self.skip_bytes(len - head);
        self.oversize_cut += 1;
        self.last_ts = Some(ts_ns);
        Ok(Some(Record {
            ts_ns,
            dir: DIR_UNKNOWN,
            interface: iface as u16,
            caplen_truncated: true,
            orig_len: orig.max(cap) as u32,
            ts_reused: false,
            link_type: iface_info.link_type,
            channel: 0,
            comment: None,
            wire,
        }))
    }
}

fn options(mut bytes: &[u8], endian: Endian) -> Result<Vec<(u16, &[u8])>, PcapError> {
    let mut out = Vec::new();
    while bytes.len() >= 4 {
        let code = endian.u16(&bytes[..2]);
        let len = endian.u16(&bytes[2..4]) as usize;
        bytes = &bytes[4..];
        if code == 0 {
            break;
        }
        if len > bytes.len() {
            return Err(PcapError::Invalid("cut option".into()));
        }
        out.push((code, &bytes[..len]));
        let padded = (len + 3) & !3;
        if padded > bytes.len() {
            return Err(PcapError::Invalid("cut option padding".into()));
        }
        bytes = &bytes[padded..];
    }
    Ok(out)
}

pub struct PcapWriter<W: Write> {
    inner: W,
}
impl<W: Write> PcapWriter<W> {
    pub fn new(mut inner: W) -> io::Result<Self> {
        // CP-006 and CP-014: all exported/recorded files are classic ns pcap, link type 1.
        inner.write_all(&[0x4d, 0x3c, 0xb2, 0xa1])?;
        inner.write_all(&2u16.to_le_bytes())?;
        inner.write_all(&4u16.to_le_bytes())?;
        inner.write_all(&0i32.to_le_bytes())?;
        inner.write_all(&0u32.to_le_bytes())?;
        inner.write_all(&65535u32.to_le_bytes())?;
        inner.write_all(&1u32.to_le_bytes())?;
        Ok(Self { inner })
    }
    pub fn write_record(&mut self, ts_ns: u64, wire: &[u8]) -> io::Result<()> {
        self.write_cut_record(ts_ns, wire, wire.len() as u32)
    }
    /// CP-028: writes `wire` (the captured bytes) with its original length on
    /// the wire, which is larger when the capture cut the frame.
    pub fn write_cut_record(&mut self, ts_ns: u64, wire: &[u8], orig_len: u32) -> io::Result<()> {
        if wire.len() > 65_535 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "record exceeds writer snaplen 65535",
            ));
        }
        self.inner.write_all(
            &(ts_ns / 1_000_000_000)
                .min(u64::from(u32::MAX))
                .to_le_bytes()[..4],
        )?;
        self.inner
            .write_all(&((ts_ns % 1_000_000_000) as u32).to_le_bytes())?;
        let len = wire.len() as u32;
        self.inner.write_all(&len.to_le_bytes())?;
        self.inner.write_all(&orig_len.max(len).to_le_bytes())?;
        self.inner.write_all(wire)
    }
    pub fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
    pub fn into_inner(self) -> W {
        self.inner
    }
}

pub struct PcapngWriter<W: Write> {
    inner: W,
    bytes_written: u64,
    interfaces: u32,
}

impl<W: Write> PcapngWriter<W> {
    pub fn new(inner: W) -> io::Result<Self> {
        Self::with_comment(inner, None)
    }

    pub fn with_comment(inner: W, comment: Option<&str>) -> io::Result<Self> {
        Self::with_interfaces(inner, comment, &[("radeau0", LINKTYPE_ETHERNET)])
    }

    /// CN-006: one interface description per `(name, link type)`, numbered
    /// from 0 in this order. `with_comment` is one Ethernet interface.
    pub fn with_interfaces(
        inner: W,
        comment: Option<&str>,
        interfaces: &[(&str, u16)],
    ) -> io::Result<Self> {
        let mut writer = Self {
            inner,
            bytes_written: 0,
            interfaces: 0,
        };
        // CP-017/CP-018/CP-019/PT-008: pcapng recordings use ns timestamps, SHB metadata,
        // Ethernet IDB, and complete block lengths for standalone rotated files.
        writer.write_section_header(comment)?;
        for (name, link_type) in interfaces {
            writer.add_interface(name, *link_type)?;
        }
        Ok(writer)
    }

    /// CN-006: describes one more interface, also between packets, and
    /// returns its number.
    pub fn add_interface(&mut self, name: &str, link_type: u16) -> io::Result<u32> {
        self.write_interface_description(name, link_type)?;
        self.interfaces += 1;
        Ok(self.interfaces - 1)
    }

    pub fn write_record(&mut self, ts_ns: u64, dir: u8, wire: &[u8]) -> io::Result<()> {
        self.write_cut_record(ts_ns, dir, wire, wire.len() as u32)
    }
    /// CP-028: writes `wire` (the captured bytes) with its original length on
    /// the wire, which is larger when the capture cut the frame.
    pub fn write_cut_record(
        &mut self,
        ts_ns: u64,
        dir: u8,
        wire: &[u8],
        orig_len: u32,
    ) -> io::Result<()> {
        self.write_record_on(0, ts_ns, dir, wire, orig_len)
    }

    /// CN-006: a packet of interface `interface`.
    pub fn write_record_on(
        &mut self,
        interface: u32,
        ts_ns: u64,
        dir: u8,
        wire: &[u8],
        orig_len: u32,
    ) -> io::Result<()> {
        if interface >= self.interfaces {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("interface {interface} is not described"),
            ));
        }
        if wire.len() > MAX_RECORD_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("record exceeds writer snaplen {MAX_RECORD_LEN}"),
            ));
        }
        let mut body = Vec::with_capacity(28 + ((wire.len() + 3) & !3) + 12);
        pcapng_put32(&mut body, interface);
        pcapng_put32(&mut body, (ts_ns >> 32) as u32);
        pcapng_put32(&mut body, ts_ns as u32);
        pcapng_put32(&mut body, wire.len() as u32);
        pcapng_put32(&mut body, orig_len.max(wire.len() as u32));
        body.extend_from_slice(wire);
        pcapng_pad32(&mut body);
        match dir {
            DIR_RX => pcapng_option(&mut body, 2, &1u32.to_le_bytes()),
            DIR_TX => pcapng_option(&mut body, 2, &2u32.to_le_bytes()),
            _ => {}
        }
        pcapng_option(&mut body, 0, &[]);
        self.write_block(6, &body)
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }

    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    pub fn into_inner(self) -> W {
        self.inner
    }

    fn write_section_header(&mut self, comment: Option<&str>) -> io::Result<()> {
        let mut body = Vec::new();
        pcapng_put32(&mut body, 0x1a2b_3c4d);
        pcapng_put16(&mut body, 1);
        pcapng_put16(&mut body, 0);
        body.extend_from_slice(&(-1i64).to_le_bytes());
        pcapng_option(&mut body, 4, b"RadEAU");
        if let Some(comment) = comment.filter(|s| !s.is_empty()) {
            pcapng_option(&mut body, 1, comment.as_bytes());
        }
        pcapng_option(&mut body, 0, &[]);
        self.write_block(0x0a0d_0d0a, &body)
    }

    fn write_interface_description(&mut self, name: &str, link_type: u16) -> io::Result<()> {
        let mut body = Vec::new();
        pcapng_put16(&mut body, link_type);
        pcapng_put16(&mut body, 0);
        pcapng_put32(&mut body, MAX_RECORD_LEN as u32);
        pcapng_option(&mut body, 2, name.as_bytes());
        pcapng_option(&mut body, 9, &[9]);
        pcapng_option(&mut body, 0, &[]);
        self.write_block(1, &body)
    }

    fn write_block(&mut self, kind: u32, body: &[u8]) -> io::Result<()> {
        debug_assert!(body.len().is_multiple_of(4));
        let len = 12usize
            .checked_add(body.len())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "pcapng block too large"))?;
        let len_u32 = u32::try_from(len)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "pcapng block too large"))?;
        self.inner.write_all(&kind.to_le_bytes())?;
        self.inner.write_all(&len_u32.to_le_bytes())?;
        self.inner.write_all(body)?;
        self.inner.write_all(&len_u32.to_le_bytes())?;
        self.bytes_written += len as u64;
        Ok(())
    }
}

fn pcapng_put16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn pcapng_put32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn pcapng_pad32(out: &mut Vec<u8>) {
    out.resize((out.len() + 3) & !3, 0);
}

fn pcapng_option(out: &mut Vec<u8>, code: u16, value: &[u8]) {
    pcapng_put16(out, code);
    pcapng_put16(out, value.len() as u16);
    out.extend_from_slice(value);
    pcapng_pad32(out);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all_chunked(data: &[u8], chunk: usize) -> Result<Vec<Record>, PcapError> {
        let mut r = PcapReader::new();
        let mut out = Vec::new();
        for c in data.chunks(chunk) {
            r.push(c);
            while let Some(x) = r.next_record()? {
                out.push(x);
            }
        }
        r.finish();
        loop {
            match r.next_record() {
                Ok(Some(x)) => out.push(x),
                Err(PcapError::Ended { cut: false }) => break,
                Err(e) => return Err(e),
                Ok(None) => unreachable!(),
            }
        }
        Ok(out)
    }

    fn read_all(data: &[u8]) -> Result<Vec<Record>, PcapError> {
        read_all_chunked(data, 7)
    }

    fn put16(out: &mut Vec<u8>, endian: Endian, value: u16) {
        out.extend(match endian {
            Endian::Little => value.to_le_bytes(),
            Endian::Big => value.to_be_bytes(),
        });
    }

    fn put32(out: &mut Vec<u8>, endian: Endian, value: u32) {
        out.extend(match endian {
            Endian::Little => value.to_le_bytes(),
            Endian::Big => value.to_be_bytes(),
        });
    }

    fn option(out: &mut Vec<u8>, endian: Endian, code: u16, value: &[u8]) {
        put16(out, endian, code);
        put16(out, endian, value.len() as u16);
        out.extend(value);
        out.resize((out.len() + 3) & !3, 0);
    }

    fn block(endian: Endian, kind: u32, body: &[u8]) -> Vec<u8> {
        let len = (12 + body.len()) as u32;
        assert_eq!(len % 4, 0);
        let mut out = Vec::new();
        put32(&mut out, endian, kind);
        put32(&mut out, endian, len);
        out.extend(body);
        put32(&mut out, endian, len);
        out
    }

    fn shb(endian: Endian) -> Vec<u8> {
        let mut body = Vec::new();
        put32(&mut body, endian, 0x1a2b_3c4d);
        put16(&mut body, endian, 1);
        put16(&mut body, endian, 0);
        match endian {
            Endian::Little => body.extend((-1i64).to_le_bytes()),
            Endian::Big => body.extend((-1i64).to_be_bytes()),
        }
        block(endian, 0x0a0d_0d0a, &body)
    }

    fn idb(endian: Endian, snaplen: u32, resolution: u8, name: &str) -> Vec<u8> {
        let mut body = Vec::new();
        put16(&mut body, endian, 1);
        put16(&mut body, endian, 0);
        put32(&mut body, endian, snaplen);
        option(&mut body, endian, 2, name.as_bytes());
        option(&mut body, endian, 9, &[resolution]);
        option(&mut body, endian, 0, &[]);
        block(endian, 1, &body)
    }

    fn epb(
        endian: Endian,
        interface: u32,
        ticks: u64,
        wire: &[u8],
        original: u32,
        flags: Option<u32>,
    ) -> Vec<u8> {
        let mut body = Vec::new();
        put32(&mut body, endian, interface);
        put32(&mut body, endian, (ticks >> 32) as u32);
        put32(&mut body, endian, ticks as u32);
        put32(&mut body, endian, wire.len() as u32);
        put32(&mut body, endian, original);
        body.extend(wire);
        body.resize((body.len() + 3) & !3, 0);
        if let Some(flags) = flags {
            let value = match endian {
                Endian::Little => flags.to_le_bytes(),
                Endian::Big => flags.to_be_bytes(),
            };
            option(&mut body, endian, 2, &value);
        }
        option(&mut body, endian, 0, &[]);
        block(endian, 6, &body)
    }

    fn spb(endian: Endian, wire: &[u8], original: u32) -> Vec<u8> {
        let mut body = Vec::new();
        put32(&mut body, endian, original);
        body.extend(wire);
        body.resize((body.len() + 3) & !3, 0);
        block(endian, 3, &body)
    }

    fn classic(
        endian: Endian,
        nanos: bool,
        link: u32,
        records: &[(u32, u32, &[u8], u32)],
    ) -> Vec<u8> {
        let mut out = match (endian, nanos) {
            (Endian::Little, false) => vec![0xd4, 0xc3, 0xb2, 0xa1],
            (Endian::Big, false) => vec![0xa1, 0xb2, 0xc3, 0xd4],
            (Endian::Little, true) => vec![0x4d, 0x3c, 0xb2, 0xa1],
            (Endian::Big, true) => vec![0xa1, 0xb2, 0x3c, 0x4d],
        };
        put16(&mut out, endian, 2);
        put16(&mut out, endian, 4);
        put32(&mut out, endian, 0);
        put32(&mut out, endian, 0);
        put32(&mut out, endian, 65_535);
        put32(&mut out, endian, link);
        for &(seconds, fraction, wire, original) in records {
            put32(&mut out, endian, seconds);
            put32(&mut out, endian, fraction);
            put32(&mut out, endian, wire.len() as u32);
            put32(&mut out, endian, original);
            out.extend(wire);
        }
        out
    }

    #[test]
    fn writer_reader_roundtrip() {
        // CP-006: pcap writer output reads back byte-for-byte through the same parser.
        let frames = [b"abc".as_slice(), b"defgh".as_slice()];
        let mut w = PcapWriter::new(Vec::new()).unwrap();
        w.write_record(1_700_000_000_123_456_789, frames[0])
            .unwrap();
        w.write_record(1_700_000_001_000_000_007, frames[1])
            .unwrap();
        let data = w.into_inner();
        let r = read_all(&data).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(
            r.iter().map(|x| x.wire.as_slice()).collect::<Vec<_>>(),
            frames
        );
        assert_eq!(
            r.iter().map(|x| x.ts_ns).collect::<Vec<_>>(),
            [1_700_000_000_123_456_789, 1_700_000_001_000_000_007]
        );
        assert_eq!(r[0].dir, DIR_UNKNOWN);
        assert!(!r[0].ts_reused);
    }

    #[test]
    fn cp_017_pcapng_writer_roundtrip_preserves_ns_payload_and_direction() {
        // CP-017/CP-019/CP-009/PT-008: pcapng writer output is readable with ns-exact timestamps,
        // byte-identical payloads, and EPB direction flags.
        let frames = [
            (1_700_000_000_123_456_789, DIR_RX, b"abc".as_slice()),
            (1_700_000_001_000_000_007, DIR_TX, b"defgh".as_slice()),
            (1_700_000_002_000_000_008, DIR_UNKNOWN, b"ijk".as_slice()),
        ];
        let mut w =
            PcapngWriter::with_comment(Vec::new(), Some("source=test timestamp=network")).unwrap();
        for (ts_ns, dir, wire) in frames {
            w.write_record(ts_ns, dir, wire).unwrap();
        }
        let data = w.into_inner();
        let r = read_all(&data).unwrap();
        assert_eq!(r.len(), 3);
        assert_eq!(
            r.iter().map(|x| x.ts_ns).collect::<Vec<_>>(),
            frames.iter().map(|x| x.0).collect::<Vec<_>>()
        );
        assert_eq!(
            r.iter().map(|x| x.dir).collect::<Vec<_>>(),
            frames.iter().map(|x| x.1).collect::<Vec<_>>()
        );
        assert_eq!(
            r.iter().map(|x| x.wire.as_slice()).collect::<Vec<_>>(),
            frames.iter().map(|x| x.2).collect::<Vec<_>>()
        );
    }

    #[test]
    fn cp_017_pcapng_writer_blocks_are_strictly_well_formed() {
        // CP-017: every pcapng block total length is 32-bit aligned and repeated at tail.
        let mut w = PcapngWriter::new(Vec::new()).unwrap();
        w.write_record(1, DIR_RX, b"abcd").unwrap();
        w.write_record(2, DIR_TX, b"efgh").unwrap();
        let data = w.into_inner();
        let mut offset = 0usize;
        let mut blocks = 0;
        while offset < data.len() {
            assert!(offset + 12 <= data.len());
            let len = u32::from_le_bytes(data[offset + 4..offset + 8].try_into().unwrap()) as usize;
            assert!(len >= 12, "short block length {len}");
            assert_eq!(len % 4, 0, "unaligned block length {len}");
            assert!(offset + len <= data.len());
            let trailing =
                u32::from_le_bytes(data[offset + len - 4..offset + len].try_into().unwrap())
                    as usize;
            assert_eq!(trailing, len);
            offset += len;
            blocks += 1;
        }
        assert_eq!(blocks, 4);
        assert_eq!(offset, data.len());
    }

    #[test]
    fn cp_017_pcapng_writer_odd_payload_padding_is_not_payload() {
        // CP-017: odd payload padding is present structurally but not returned as frame bytes.
        let mut w = PcapngWriter::new(Vec::new()).unwrap();
        w.write_record(9, DIR_RX, b"abcde").unwrap();
        let data = w.into_inner();
        let r = read_all(&data).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].wire, b"abcde");
        assert_eq!(r[0].ts_ns, 9);
        assert_eq!(r[0].dir, DIR_RX);
    }

    #[test]
    fn classic_all_magics_and_byte_orders() {
        // CP-002: classic pcap supports both byte orders and µs/ns magic values.
        for endian in [Endian::Little, Endian::Big] {
            for nanos in [false, true] {
                let d = classic(endian, nanos, 1, &[(10, 123_456, b"abc", 4)]);
                let r = read_all(&d).unwrap();
                assert_eq!(
                    r[0].ts_ns,
                    if nanos {
                        10_000_123_456
                    } else {
                        10_123_456_000
                    }
                );
                assert!(r[0].caplen_truncated);
                assert_eq!(r[0].orig_len, 4);
                assert_eq!(r[0].wire.len(), 3);
            }
        }
    }

    #[test]
    fn cp_026_cut_records_keep_their_length_on_the_wire() {
        // CP-028: both writers store the original length next to the
        // captured bytes, and the readers return it.
        let mut classic = PcapWriter::new(Vec::new()).unwrap();
        classic.write_cut_record(1, b"abcd", 1514).unwrap();
        classic.write_record(2, b"ef").unwrap();
        let r = read_all(&classic.into_inner()).unwrap();
        assert_eq!(
            (r[0].wire.len(), r[0].orig_len, r[0].caplen_truncated),
            (4, 1514, true)
        );
        assert_eq!(
            (r[1].wire.len(), r[1].orig_len, r[1].caplen_truncated),
            (2, 2, false)
        );
        let mut ng = PcapngWriter::new(Vec::new()).unwrap();
        ng.write_cut_record(1, DIR_RX, b"abcde", 9000).unwrap();
        // An original length below the captured length is not possible on
        // the wire: the captured length wins.
        ng.write_cut_record(2, DIR_TX, b"abc", 1).unwrap();
        let r = read_all(&ng.into_inner()).unwrap();
        assert_eq!((r[0].wire.as_slice(), r[0].orig_len), (&b"abcde"[..], 9000));
        assert!(r[0].caplen_truncated);
        assert_eq!((r[1].orig_len, r[1].caplen_truncated), (3, false));
    }

    #[test]
    fn pcapng_endian_interfaces_resolutions_directions_and_spb() {
        // CP-002 and CP-009: pcapng byte order, if_tsresol, EPB direction, and SPB reuse.
        for endian in [Endian::Little, Endian::Big] {
            let mut d = shb(endian);
            d.extend(idb(endian, 4, 6, "camera"));
            d.extend(idb(endian, 65_535, 0x8a, "radar"));
            d.extend(epb(endian, 0, 1_500_000, b"abcd", 5, Some(1)));
            d.extend(epb(endian, 1, 1024, b"ef", 2, Some(2)));
            d.extend(epb(endian, 1, 2048, b"gh", 2, Some(3)));
            d.extend(spb(endian, b"ijk", 3));
            let r = read_all(&d).unwrap();
            assert_eq!(r.len(), 4);
            assert_eq!(
                (r[0].interface, r[0].ts_ns, r[0].dir),
                (0, 1_500_000_000, DIR_RX)
            );
            assert!(r[0].caplen_truncated);
            assert_eq!(
                (r[1].interface, r[1].ts_ns, r[1].dir),
                (1, 1_000_000_000, DIR_TX)
            );
            assert_eq!(r[2].dir, DIR_UNKNOWN);
            assert_eq!(r[3].ts_ns, r[2].ts_ns);
            assert!(r[3].ts_reused);
            assert!(!r[3].caplen_truncated);
        }
    }

    #[test]
    fn pcapng_section_can_switch_byte_order() {
        let mut d = shb(Endian::Little);
        d.extend(idb(Endian::Little, 65_535, 9, "le"));
        d.extend(epb(Endian::Little, 0, 7, b"a", 1, None));
        d.extend(shb(Endian::Big));
        d.extend(idb(Endian::Big, 65_535, 9, "be"));
        d.extend(epb(Endian::Big, 0, 8, b"b", 1, None));
        let r = read_all(&d).unwrap();
        assert_eq!(
            r.iter().map(|x| x.wire.as_slice()).collect::<Vec<_>>(),
            [b"a", b"b"]
        );
    }

    #[test]
    fn unknown_blocks_are_stream_skipped_with_bounded_buffer() {
        let mut r = PcapReader::new();
        let mut prefix = shb(Endian::Little);
        prefix.extend(idb(Endian::Little, 65_535, 9, "eth0"));
        r.push(&prefix);
        assert_eq!(r.next_record().unwrap(), None);

        let large_len = MAX_BUFFER_LEN + 4096;
        let mut header = Vec::new();
        put32(&mut header, Endian::Little, 0x1234_5678);
        put32(&mut header, Endian::Little, large_len as u32);
        header.extend([0; 4]);
        r.push(&header);
        assert_eq!(r.next_record().unwrap(), None);
        assert!(r.buf.len() <= MAX_BUFFER_LEN);
        for zeros in vec![0u8; large_len - 12].chunks(8192) {
            r.push(zeros);
            assert!(r.buf.len() <= MAX_BUFFER_LEN);
        }
        let packet = epb(Endian::Little, 0, 1, b"after", 5, None);
        r.push(&packet);
        assert_eq!(r.next_record().unwrap().unwrap().wire, b"after");
        r.finish();
        assert_eq!(r.next_record(), Err(PcapError::Ended { cut: false }));
    }

    fn idb_link(endian: Endian, link: u16, name: &str, extra: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let mut body = Vec::new();
        put16(&mut body, endian, link);
        put16(&mut body, endian, 0);
        put32(&mut body, endian, 262_144);
        option(&mut body, endian, 2, name.as_bytes());
        option(&mut body, endian, 9, &[9]);
        for (code, value) in extra {
            option(&mut body, endian, *code, value);
        }
        option(&mut body, endian, 0, &[]);
        block(endian, 1, &body)
    }

    /// An Ethernet II + IPv4 + UDP frame, and its IP packet.
    fn eth_ipv4_udp() -> (Vec<u8>, Vec<u8>) {
        let mut ip = vec![
            0x45, 0, 0, 32, 0, 0, 0, 0, 64, 17, 0, 0, 10, 0, 0, 1, 10, 0, 0, 2,
        ];
        ip.extend([0x75, 0x30, 0x75, 0x30, 0, 12, 0, 0, 1, 2, 3, 4]);
        let mut eth = vec![0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0x11, 0x08, 0x00];
        eth.extend(&ip);
        (eth, ip)
    }

    #[test]
    fn cp_038_cooked_raw_and_loopback_frames_read_as_ethernet() {
        // CP-038: SLL, SLL2, raw IP and loopback frames reach callers as Ethernet II.
        let (eth, ip) = eth_ipv4_udp();
        let src = [2u8, 0, 0, 0, 0, 0x11];
        // SLL v1: packet type 0 (to us), ARPHRD_ETHER, 6-byte address.
        let mut sll = vec![0, 0, 0, 1, 0, 6];
        sll.extend(src);
        sll.extend([0, 0, 0x08, 0x00]);
        sll.extend(&ip);
        let r = read_all(&classic(
            Endian::Little,
            false,
            113,
            &[(1, 0, &sll, sll.len() as u32)],
        ))
        .unwrap();
        assert_eq!(r[0].wire, eth);
        assert_eq!(
            r[0].orig_len as usize,
            eth.len(),
            "Ethernet-equivalent length"
        );
        assert_eq!((r[0].link_type, r[0].dir), (113, DIR_RX));

        // SLL2: protocol first, packet type 4 (outgoing) → Tx.
        let mut sll2 = vec![0x08, 0x00, 0, 0, 0, 0, 0, 3, 0, 1, 4, 6];
        sll2.extend(src);
        sll2.extend([0, 0]);
        sll2.extend(&ip);
        let mut ng = shb(Endian::Big);
        ng.extend(idb_link(Endian::Big, 276, "any", &[]));
        ng.extend(epb(Endian::Big, 0, 7, &sll2, sll2.len() as u32, None));
        let r = read_all(&ng).unwrap();
        assert_eq!(r[0].wire, eth);
        assert_eq!((r[0].link_type, r[0].dir), (276, DIR_TX));

        // Raw IP (101, 228), IPv6 raw (229), NULL (host order) and LOOP.
        let mut v6 = vec![0x60, 0, 0, 0, 0, 0, 59, 64];
        v6.extend([0u8; 32]);
        for (link, payload, ethertype) in [
            (101u32, ip.clone(), [0x08, 0x00]),
            (101, v6.clone(), [0x86, 0xdd]),
            (228, ip.clone(), [0x08, 0x00]),
            (229, v6.clone(), [0x86, 0xdd]),
            (0, [&2u32.to_le_bytes()[..], &ip].concat(), [0x08, 0x00]),
            (108, [&24u32.to_be_bytes()[..], &v6].concat(), [0x86, 0xdd]),
        ] {
            let r = read_all(&classic(
                Endian::Little,
                true,
                link,
                &[(1, 0, &payload, payload.len() as u32)],
            ))
            .unwrap();
            assert_eq!(r[0].wire[12..14], ethertype, "link {link}");
            let body = if link == 0 || link == 108 {
                &payload[4..]
            } else {
                &payload[..]
            };
            assert_eq!(&r[0].wire[14..], body, "link {link}");
            assert_eq!(r[0].orig_len as usize, 14 + body.len());
        }
    }

    #[test]
    fn cp_038_other_link_types_are_skipped_and_counted_never_refused() {
        // CP-038 / CP-041: skipped frames are counted per link type.
        let (eth, _) = eth_ipv4_udp();
        // A whole classic file of 802.11: opens, no frame, two skipped.
        let mut r = PcapReader::new();
        r.push(&classic(
            Endian::Little,
            false,
            105,
            &[(1, 0, b"wifi", 4), (2, 0, b"wifi", 4)],
        ));
        r.finish();
        assert_eq!(r.next_record(), Err(PcapError::Ended { cut: false }));
        assert_eq!(r.skipped_by_link_type().get(&105), Some(&2));

        // pcapng with an Ethernet and an 802.11 interface: the Ethernet
        // frames are read, the 802.11 ones counted.
        let mut ng = shb(Endian::Little);
        ng.extend(idb_link(Endian::Little, 1, "eth0", &[]));
        ng.extend(idb_link(Endian::Little, 105, "wlan0", &[]));
        ng.extend(epb(Endian::Little, 0, 1, &eth, eth.len() as u32, None));
        ng.extend(epb(Endian::Little, 1, 2, b"wifi", 4, None));
        ng.extend(epb(Endian::Little, 0, 3, &eth, eth.len() as u32, None));
        let mut r = PcapReader::new();
        r.push(&ng);
        r.finish();
        let mut got = 0;
        while let Ok(Some(_)) = r.next_record() {
            got += 1;
        }
        assert_eq!(got, 2);
        assert_eq!(r.skipped_by_link_type().get(&105), Some(&1));
        assert_eq!(
            r.interfaces()
                .iter()
                .map(|i| (i.name.as_str(), i.link_type))
                .collect::<Vec<_>>(),
            [("eth0", 1), ("wlan0", 105)]
        );
    }

    #[test]
    fn cp_039_sections_tsoffset_comments_and_skipped_blocks() {
        // CP-039: sections, if_tsoffset, EPB comments, NRB/ISB/DSB skipped.
        let (eth, _) = eth_ipv4_udp();
        let mut ng = shb(Endian::Little);
        // if_tsoffset = 1,000 s; resolution 10^-9.
        ng.extend(idb_link(
            Endian::Little,
            1,
            "a",
            &[(14, 1_000i64.to_le_bytes().to_vec())],
        ));
        // Name resolution, interface statistics and decryption secrets blocks.
        ng.extend(block(Endian::Little, 4, &[0, 0, 0, 0]));
        ng.extend(block(Endian::Little, 5, &[0; 12]));
        ng.extend(block(Endian::Little, 10, &[0; 8]));
        let mut commented = Vec::new();
        put32(&mut commented, Endian::Little, 0);
        put32(&mut commented, Endian::Little, 0);
        put32(&mut commented, Endian::Little, 5);
        put32(&mut commented, Endian::Little, eth.len() as u32);
        put32(&mut commented, Endian::Little, eth.len() as u32);
        commented.extend(&eth);
        commented.resize((commented.len() + 3) & !3, 0);
        option(&mut commented, Endian::Little, 1, b"look here");
        option(&mut commented, Endian::Little, 0, &[]);
        ng.extend(block(Endian::Little, 6, &commented));
        // Second section, big-endian, two interfaces.
        ng.extend(shb(Endian::Big));
        ng.extend(idb_link(Endian::Big, 113, "any", &[]));
        ng.extend(idb_link(Endian::Big, 1, "b", &[]));
        ng.extend(epb(Endian::Big, 1, 9, &eth, eth.len() as u32, None));
        let mut r = PcapReader::new();
        r.push(&ng);
        r.finish();
        let first = r.next_record().unwrap().unwrap();
        assert_eq!(first.ts_ns, 1_000_000_000_005);
        assert_eq!(first.comment.as_deref(), Some("look here"));
        let second = r.next_record().unwrap().unwrap();
        assert_eq!((second.ts_ns, second.interface), (9, 1));
        assert_eq!(r.next_record(), Err(PcapError::Ended { cut: false }));
        assert_eq!((r.sections(), r.comments()), (2, 1));
        assert_eq!(
            r.interfaces()
                .iter()
                .map(|i| (i.name.as_str(), i.section))
                .collect::<Vec<_>>(),
            [("a", 0), ("any", 1), ("b", 1)]
        );
    }

    #[test]
    fn cp_039_frames_above_256_kib_are_cut_not_the_end_of_the_file() {
        // CP-039: a frame above 256 KiB is cut, the file goes on.
        let big = vec![0xabu8; MAX_RECORD_LEN + 70_001];
        let mut c = classic(
            Endian::Little,
            true,
            1,
            &[
                (1, 0, b"before", 6),
                (2, 0, &big, big.len() as u32),
                (3, 0, b"after", 5),
            ],
        );
        let mut ng = shb(Endian::Little);
        ng.extend(idb(Endian::Little, 1 << 20, 9, "offload"));
        ng.extend(epb(Endian::Little, 0, 1, b"before", 6, None));
        ng.extend(epb(Endian::Little, 0, 2, &big, big.len() as u32, Some(1)));
        ng.extend(epb(Endian::Little, 0, 3, b"after", 5, None));
        for bytes in [std::mem::take(&mut c), ng] {
            for chunk in [7, 64 * 1024, 1 << 20] {
                let mut r = PcapReader::new();
                let mut out = Vec::new();
                for piece in bytes.chunks(chunk) {
                    r.push(piece);
                    while let Some(x) = r.next_record().unwrap() {
                        out.push(x);
                    }
                    assert!(r.buf.len() <= MAX_BUFFER_LEN + chunk);
                }
                r.finish();
                while let Ok(Some(x)) = r.next_record() {
                    out.push(x);
                }
                assert_eq!(out.len(), 3, "chunk {chunk}");
                assert_eq!(out[1].wire.len(), MAX_RECORD_LEN);
                assert_eq!(out[1].orig_len as usize, big.len());
                assert!(out[1].caplen_truncated);
                assert_eq!(out[2].wire, b"after");
                assert_eq!(r.oversize_cut(), 1);
            }
        }
    }

    #[test]
    fn truncated_tail_delivers_complete_records_before_cut() {
        // CP-002: a truncated tail preserves every complete record before the cut.
        let d = classic(
            Endian::Big,
            false,
            1,
            &[(1, 2, b"complete", 8), (3, 4, b"cut-tail", 8)],
        );
        let d = &d[..d.len() - 3];
        let mut r = PcapReader::new();
        r.push(d);
        assert_eq!(r.next_record().unwrap().unwrap().wire, b"complete");
        assert_eq!(r.next_record().unwrap(), None);
        r.finish();
        assert_eq!(r.next_record(), Err(PcapError::Ended { cut: true }));
    }

    #[test]
    fn spb_without_preceding_timestamp_reuses_zero_and_marks_truncation() {
        let mut d = shb(Endian::Little);
        d.extend(idb(Endian::Little, 3, 6, "first"));
        d.extend(spb(Endian::Little, b"abc", 8));
        let r = read_all(&d).unwrap();
        assert_eq!(r[0].ts_ns, 0);
        assert!(r[0].ts_reused);
        assert!(r[0].caplen_truncated);
    }

    #[test]
    fn random_prefixes_of_every_fixture_never_panic() {
        // CP-002: fuzz-style fixture prefixes never panic.
        let mut writer = PcapWriter::new(Vec::new()).unwrap();
        writer.write_record(1, b"hello").unwrap();
        let mut ng = shb(Endian::Little);
        ng.extend(idb(Endian::Little, 65_535, 9, "fixture"));
        ng.extend(epb(Endian::Little, 0, 5, b"world", 5, Some(1)));
        ng.extend(spb(Endian::Little, b"spb", 3));
        let fixtures = [
            writer.into_inner(),
            classic(Endian::Big, false, 1, &[(1, 2, b"swap", 4)]),
            ng,
        ];
        for fixture in fixtures {
            for n in 0..=fixture.len() {
                assert!(std::panic::catch_unwind(|| {
                    let _ = read_all(&fixture[..n]);
                })
                .is_ok());
            }
        }
    }

    fn read_all_with_offsets(bytes: &[u8]) -> (Vec<(u64, usize, Record)>, Vec<u8>) {
        let mut reader = PcapReader::new();
        let mut out = Vec::new();
        // Feed in small chunks so offsets cross buffer drains.
        for chunk in bytes.chunks(37) {
            reader.push(chunk);
            while let Ok(Some(record)) = reader.next_record() {
                out.push((
                    reader.last_record_offset(),
                    reader.header_bytes().len(),
                    record,
                ));
            }
        }
        reader.finish();
        while let Ok(Some(record)) = reader.next_record() {
            out.push((
                reader.last_record_offset(),
                reader.header_bytes().len(),
                record,
            ));
        }
        (out, reader.header_bytes().to_vec())
    }

    fn resume_at(bytes: &[u8], header: &[u8], offset: u64) -> Record {
        let mut reader = PcapReader::new();
        reader.push(header);
        reader.push(&bytes[offset as usize..]);
        reader.finish();
        reader
            .next_record()
            .unwrap()
            .expect("record at the resume offset")
    }

    // CP-020 / CP-022: a fresh reader fed the header bytes and the stream from
    // a record's offset yields that record next — the replay seek index relies on it.
    #[test]
    fn resume_from_record_offset_pcapng_and_classic() {
        let mut ng = PcapngWriter::with_comment(Vec::new(), Some("session=test")).unwrap();
        let mut classic = PcapWriter::new(Vec::new()).unwrap();
        for i in 0..40u64 {
            let wire = vec![i as u8; 20 + (i as usize % 7)];
            ng.write_record(1_000 + i * 10, DIR_RX, &wire).unwrap();
            classic.write_record(1_000 + i * 10, &wire).unwrap();
        }
        for bytes in [ng.into_inner(), classic.into_inner()] {
            let (records, header) = read_all_with_offsets(&bytes);
            assert_eq!(records.len(), 40);
            for (offset, header_len, record) in &records {
                let resumed = resume_at(&bytes, &header[..*header_len], *offset);
                assert_eq!(resumed.ts_ns, record.ts_ns);
                assert_eq!(resumed.wire, record.wire);
            }
        }
    }

    #[test]
    fn pcapng_section_comment_and_interface_names() {
        let mut ng = PcapngWriter::with_comment(Vec::new(), Some("source_kind=sim")).unwrap();
        ng.write_record(5, DIR_TX, &[1, 2, 3]).unwrap();
        let bytes = ng.into_inner();
        let mut reader = PcapReader::new();
        reader.push(&bytes);
        reader.finish();
        assert!(reader.next_record().unwrap().is_some());
        assert_eq!(reader.section_comment(), Some("source_kind=sim"));
        assert_eq!(reader.interface_names().len(), 1);
    }
}
