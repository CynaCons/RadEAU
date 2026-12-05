//! The relay stream (RB-030): length-prefixed, versioned, CRC-checked records
//! over one TCP connection.
//!
//! Every record is a 16-byte header followed by `len` body bytes:
//!
//! | bytes | field | value |
//! |---|---|---|
//! | 0..2 | magic | `"RR"` |
//! | 2 | version | [`VERSION`] |
//! | 3 | kind | [`Kind`] |
//! | 4..8 | seq | big-endian request number, echoed by `Ack` and `Error` |
//! | 8..12 | len | big-endian body length, at most [`MAX_BODY`] |
//! | 12..16 | crc | big-endian CRC-32 (IEEE) of header bytes 0..12 and the body |
//!
//! The relay runs the schedule on its own clock (RB-031): RadEAU sends the
//! rest-bus config once, then live edits; it never streams individual frames,
//! so a slow or jittery link cannot bunch cyclic PDUs.
//!
//! Session, client → relay unless noted:
//! - `Hello` (body: client name, UTF-8) → relay `HelloAck` (body: mode byte,
//!   then a UTF-8 description) or `Error` and close.
//! - `Load` (body: rest-bus config JSON) → `Ack` (body: JSON `{"warnings":[…]}`)
//!   or `Error` with the same seq.
//! - `Start`, `Stop` → `Ack` or `Error` with the same seq.
//! - `Edit` (body: JSON `{"op":"update",name,enabled?,cycleMs?,payload?,pdu?}`
//!   , `{"op":"signal",name,signal,value,pdu?}` (value: number or value-table
//!   label) or `{"op":"send",name}`) → `Error` only on failure.
//! - `Ping`: keeps the session alive. The relay stops sending when it hears
//!   nothing for [`IDLE_TIMEOUT_MS`] or the connection drops (RB-035).
//! - relay `Status` (body: JSON per-message counters) every
//!   [`STATUS_INTERVAL_MS`] while running.
//! - relay `Error` (body: code (2, BE), suppressed count (4, BE), UTF-8 message).
//!
//! Remote capture (CP-030..CP-032), version 2:
//! - `CaptureStart` (body: JSON [`crate::capture::CaptureRequest`]) → `Ack`
//!   (body: JSON `{"linkType":…, "warnings":[…]}`) or `Error`.
//! - `CaptureStop` → `Ack`; the relay sends its last packets and a final
//!   `CaptureStatus` first.
//! - relay `Packets`: a batch of captured packets, each a 14-byte header
//!   (timestamp ns u64, length on the wire u32, captured length u16, all
//!   big-endian) followed by the captured bytes. See [`encode_packet`].
//! - relay `CaptureStatus` (body: JSON [`crate::capture::CaptureCounters`]) every
//!   [`STATUS_INTERVAL_MS`] while capturing.
//!
//! A rest-bus client and a capture client can hold the relay at the same time,
//! each over its own connection; a second client of the same kind is refused.

use std::io::{self, Read, Write};

pub const MAGIC: [u8; 2] = *b"RR";
/// 2: remote capture records were added (CP-030).
pub const VERSION: u8 = 2;
pub const HEADER_LEN: usize = 16;
/// Largest body accepted: a jumbo frame with headroom.
pub const MAX_BODY: usize = 9_216 + 64;
/// Default relay port.
pub const DEFAULT_PORT: u16 = 47_800;
/// Client keep-alive period.
pub const PING_INTERVAL_MS: u64 = 1_000;
/// The relay stops the schedule after this long without any record.
pub const IDLE_TIMEOUT_MS: u64 = 5_000;
/// Status push period while running.
pub const STATUS_INTERVAL_MS: u64 = 250;
/// Largest config the relay accepts (the record limit does not apply to `Load`).
pub const MAX_CONFIG: usize = 8 * 1024 * 1024;
/// Largest `Packets` batch (CP-030).
pub const MAX_PACKETS: usize = 256 * 1024;
/// Per-packet header inside a `Packets` body.
pub const PACKET_HEADER_LEN: usize = 14;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Hello = 0x01,
    HelloAck = 0x02,
    Load = 0x10,
    Start = 0x11,
    Stop = 0x12,
    Edit = 0x13,
    Ping = 0x14,
    Ack = 0x20,
    Status = 0x21,
    Error = 0x22,
    CaptureStart = 0x30,
    CaptureStop = 0x31,
    Packets = 0x32,
    CaptureStatus = 0x33,
}

impl Kind {
    fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0x01 => Self::Hello,
            0x02 => Self::HelloAck,
            0x10 => Self::Load,
            0x11 => Self::Start,
            0x12 => Self::Stop,
            0x13 => Self::Edit,
            0x14 => Self::Ping,
            0x20 => Self::Ack,
            0x21 => Self::Status,
            0x22 => Self::Error,
            0x30 => Self::CaptureStart,
            0x31 => Self::CaptureStop,
            0x32 => Self::Packets,
            0x33 => Self::CaptureStatus,
            _ => return None,
        })
    }
}

/// How the relay puts frames on its network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Mode {
    /// IPv4/UDP frames are re-sent through ordinary UDP sockets (no privilege).
    Udp = 1,
    /// The whole frame, VLAN tag and MACs included, is injected through libpcap.
    Raw = 2,
}

impl Mode {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Udp),
            2 => Some(Self::Raw),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Udp => "udp",
            Self::Raw => "raw",
        }
    }
}

/// Error codes the relay reports (RB-034, RB-036).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum ErrorCode {
    /// A record failed its magic, version, kind, length or CRC check; the relay closes.
    BadRecord = 1,
    /// The relay speaks another protocol version; it closes.
    Version = 2,
    /// The config does not parse or validate.
    Config = 3,
    /// The config sends to multicast and the relay was not started with `--allow-multicast`.
    MulticastRefused = 4,
    /// The config sends to broadcast and the relay was not started with `--allow-broadcast`.
    BroadcastRefused = 5,
    /// A request out of order (start before load, load while running, …).
    State = 6,
    /// An edit names no message or carries a bad value.
    Edit = 7,
    /// Another client holds the relay.
    Busy = 8,
    /// The capture could not be opened or its rules do not parse (CP-030, CP-031).
    Capture = 9,
}

impl ErrorCode {
    pub fn from_u16(v: u16) -> Option<Self> {
        Some(match v {
            1 => Self::BadRecord,
            2 => Self::Version,
            3 => Self::Config,
            4 => Self::MulticastRefused,
            5 => Self::BroadcastRefused,
            6 => Self::State,
            7 => Self::Edit,
            8 => Self::Busy,
            9 => Self::Capture,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub kind: Kind,
    pub seq: u32,
    pub body: Vec<u8>,
}

/// Why a record could not be read.
#[derive(Debug)]
pub enum ReadError {
    /// The peer closed cleanly between records.
    Closed,
    Io(io::Error),
    /// The bytes are not a valid record: the stream is out of sync and must be dropped.
    Invalid {
        code: ErrorCode,
        message: String,
    },
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed => f.write_str("connection closed"),
            Self::Io(e) => write!(f, "{e}"),
            Self::Invalid { message, .. } => f.write_str(message),
        }
    }
}

fn crc(header12: &[u8], body: &[u8]) -> u32 {
    let mut h = crc32fast::Hasher::new();
    h.update(header12);
    h.update(body);
    h.finalize()
}

fn max_body(kind: Kind) -> usize {
    match kind {
        Kind::Load => MAX_CONFIG,
        Kind::Packets => MAX_PACKETS,
        _ => MAX_BODY,
    }
}

/// Writes one record; the caller flushes.
pub fn write_record(out: &mut impl Write, kind: Kind, seq: u32, body: &[u8]) -> io::Result<()> {
    if body.len() > max_body(kind) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "record body {} bytes exceeds {}",
                body.len(),
                max_body(kind)
            ),
        ));
    }
    let mut header = [0u8; HEADER_LEN];
    header[0..2].copy_from_slice(&MAGIC);
    header[2] = VERSION;
    header[3] = kind as u8;
    header[4..8].copy_from_slice(&seq.to_be_bytes());
    header[8..12].copy_from_slice(&(body.len() as u32).to_be_bytes());
    let sum = crc(&header[..12], body);
    header[12..16].copy_from_slice(&sum.to_be_bytes());
    out.write_all(&header)?;
    out.write_all(body)
}

/// Checks a record header; returns kind, seq and body length.
fn check_header(header: &[u8; HEADER_LEN]) -> Result<(Kind, u32, usize), ReadError> {
    let invalid = |code, message: String| ReadError::Invalid { code, message };
    if header[0..2] != MAGIC {
        return Err(invalid(
            ErrorCode::BadRecord,
            format!(
                "bad magic {:02x}{:02x}: not a RadEAU relay stream",
                header[0], header[1]
            ),
        ));
    }
    if header[2] != VERSION {
        return Err(invalid(
            ErrorCode::Version,
            format!(
                "protocol version {} not supported (this side speaks {VERSION})",
                header[2]
            ),
        ));
    }
    let Some(kind) = Kind::from_u8(header[3]) else {
        return Err(invalid(
            ErrorCode::BadRecord,
            format!("unknown record kind 0x{:02x}", header[3]),
        ));
    };
    let seq = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
    let len = u32::from_be_bytes([header[8], header[9], header[10], header[11]]) as usize;
    if len > max_body(kind) {
        return Err(invalid(
            ErrorCode::BadRecord,
            format!("record length {len} exceeds {}", max_body(kind)),
        ));
    }
    Ok((kind, seq, len))
}

fn check_crc(header: &[u8; HEADER_LEN], seq: u32, body: &[u8]) -> Result<(), ReadError> {
    let want = u32::from_be_bytes([header[12], header[13], header[14], header[15]]);
    let have = crc(&header[..12], body);
    if want == have {
        Ok(())
    } else {
        Err(ReadError::Invalid {
            code: ErrorCode::BadRecord,
            message: format!("CRC mismatch on record {seq} (sent {want:08x}, computed {have:08x})"),
        })
    }
}

/// Reads one record, checking magic, version, kind, length and CRC.
pub fn read_record(input: &mut impl Read) -> Result<Record, ReadError> {
    let mut header = [0u8; HEADER_LEN];
    // Distinguish a clean close (0 bytes) from a torn header.
    let mut got = 0;
    while got < HEADER_LEN {
        match input.read(&mut header[got..]) {
            Ok(0) if got == 0 => return Err(ReadError::Closed),
            Ok(0) => {
                return Err(ReadError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "connection closed inside a record header",
                )))
            }
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(ReadError::Io(e)),
        }
    }
    let (kind, seq, len) = check_header(&header)?;
    let mut body = vec![0u8; len];
    input.read_exact(&mut body).map_err(ReadError::Io)?;
    check_crc(&header, seq, &body)?;
    Ok(Record { kind, seq, body })
}

/// Incremental record parser for a stream read with a timeout (CP-030): a
/// timeout in the middle of a record keeps the bytes so far instead of losing
/// the stream's framing, as a blocking [`read_record`] would.
#[derive(Default)]
pub struct Deframer {
    buf: Vec<u8>,
    start: usize,
}

impl Deframer {
    pub fn push(&mut self, bytes: &[u8]) {
        if self.start > 0 && self.start == self.buf.len() {
            self.buf.clear();
            self.start = 0;
        } else if self.start > 64 * 1024 {
            self.buf.drain(..self.start);
            self.start = 0;
        }
        self.buf.extend_from_slice(bytes);
    }

    /// The next complete record, `None` when more bytes are needed.
    pub fn next_record(&mut self) -> Result<Option<Record>, ReadError> {
        let avail = &self.buf[self.start..];
        let Some(head) = avail.get(..HEADER_LEN) else {
            return Ok(None);
        };
        let header: [u8; HEADER_LEN] = head.try_into().expect("header length");
        let (kind, seq, len) = check_header(&header)?;
        let Some(body) = avail.get(HEADER_LEN..HEADER_LEN + len) else {
            return Ok(None);
        };
        check_crc(&header, seq, body)?;
        let body = body.to_vec();
        self.start += HEADER_LEN + len;
        Ok(Some(Record { kind, seq, body }))
    }
}

/// Appends one captured packet to a `Packets` body (CP-030). `data` is the
/// captured bytes (at most 65,535); `orig_len` the length on the wire.
pub fn encode_packet(body: &mut Vec<u8>, ts_ns: u64, orig_len: u32, data: &[u8]) {
    let caplen = data.len().min(usize::from(u16::MAX));
    body.extend_from_slice(&ts_ns.to_be_bytes());
    body.extend_from_slice(&orig_len.max(caplen as u32).to_be_bytes());
    body.extend_from_slice(&(caplen as u16).to_be_bytes());
    body.extend_from_slice(&data[..caplen]);
}

/// One packet of a `Packets` body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketRef<'a> {
    pub ts_ns: u64,
    pub orig_len: u32,
    pub data: &'a [u8],
}

/// Walks a `Packets` body; a torn tail is an error (the CRC already passed,
/// so it means a sender bug, not line noise).
pub fn decode_packets(body: &[u8]) -> impl Iterator<Item = Result<PacketRef<'_>, String>> {
    let mut at = 0usize;
    std::iter::from_fn(move || {
        if at >= body.len() {
            return None;
        }
        let Some(h) = body.get(at..at + PACKET_HEADER_LEN) else {
            at = body.len();
            return Some(Err("packet batch ends inside a packet header".into()));
        };
        let ts_ns = u64::from_be_bytes(h[0..8].try_into().expect("8 bytes"));
        let orig_len = u32::from_be_bytes(h[8..12].try_into().expect("4 bytes"));
        let caplen = usize::from(u16::from_be_bytes([h[12], h[13]]));
        let start = at + PACKET_HEADER_LEN;
        let Some(data) = body.get(start..start + caplen) else {
            at = body.len();
            return Some(Err("packet batch ends inside a packet".into()));
        };
        at = start + caplen;
        Some(Ok(PacketRef {
            ts_ns,
            orig_len,
            data,
        }))
    })
}

/// Body of an `Error` record.
pub fn error_body(code: ErrorCode, suppressed: u32, message: &str) -> Vec<u8> {
    let mut body = Vec::with_capacity(6 + message.len());
    body.extend_from_slice(&(code as u16).to_be_bytes());
    body.extend_from_slice(&suppressed.to_be_bytes());
    let room = MAX_BODY - 6;
    let mut end = message.len().min(room);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    body.extend_from_slice(&message.as_bytes()[..end]);
    body
}

/// A decoded `Error` record body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayError {
    pub code: Option<ErrorCode>,
    pub raw_code: u16,
    pub suppressed: u32,
    pub message: String,
}

pub fn parse_error_body(body: &[u8]) -> RelayError {
    let raw_code = body
        .get(0..2)
        .map_or(0, |b| u16::from_be_bytes([b[0], b[1]]));
    let suppressed = body
        .get(2..6)
        .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    RelayError {
        code: ErrorCode::from_u16(raw_code),
        raw_code,
        suppressed,
        message: String::from_utf8_lossy(body.get(6..).unwrap_or_default()).into_owned(),
    }
}

/// Body of a `HelloAck` record.
pub fn hello_ack_body(mode: Mode, description: &str) -> Vec<u8> {
    let mut body = vec![mode as u8];
    body.extend_from_slice(description.as_bytes());
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(kind: Kind, seq: u32, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        write_record(&mut out, kind, seq, body).unwrap();
        out
    }

    // RB-030: round trip, and every corruption is detected.
    #[test]
    fn rb030_records_round_trip_and_reject_corruption() {
        let bytes = encode(Kind::Edit, 7, &[1, 2, 3, 4]);
        assert_eq!(bytes.len(), HEADER_LEN + 4);
        let r = read_record(&mut bytes.as_slice()).unwrap();
        assert_eq!((r.kind, r.seq, r.body), (Kind::Edit, 7, vec![1, 2, 3, 4]));

        // Any single flipped bit is caught.
        for i in 0..bytes.len() {
            let mut bad = bytes.clone();
            bad[i] ^= 0x01;
            match read_record(&mut bad.as_slice()) {
                Err(ReadError::Invalid { .. } | ReadError::Io(_)) => {}
                other => panic!("byte {i}: corruption not detected: {other:?}"),
            }
        }

        let mut v2 = bytes.clone();
        v2[2] = VERSION + 1;
        assert!(matches!(
            read_record(&mut v2.as_slice()),
            Err(ReadError::Invalid {
                code: ErrorCode::Version,
                ..
            })
        ));
        assert!(matches!(
            read_record(&mut [].as_slice()),
            Err(ReadError::Closed)
        ));
        assert!(matches!(
            read_record(&mut bytes[..5].as_ref()),
            Err(ReadError::Io(_))
        ));
        assert!(write_record(&mut Vec::new(), Kind::Edit, 0, &vec![0; MAX_BODY + 1]).is_err());
    }

    // CP-030: packets round-trip with their length on the wire; the deframer
    // survives records split at every byte.
    #[test]
    fn cp030_packet_batches_round_trip_through_a_split_stream() {
        let mut body = Vec::new();
        encode_packet(&mut body, 1_000, 1_514, &[0xAA; 64]);
        encode_packet(&mut body, 2_000, 60, &[0xBB; 60]);
        let got: Vec<_> = decode_packets(&body).collect::<Result<_, _>>().unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(
            (got[0].ts_ns, got[0].orig_len, got[0].data.len()),
            (1_000, 1_514, 64)
        );
        assert_eq!(
            (got[1].ts_ns, got[1].orig_len, got[1].data),
            (2_000, 60, &[0xBB; 60][..])
        );
        assert!(decode_packets(&body[..body.len() - 1]).any(|p| p.is_err()));

        let mut stream = encode(Kind::Packets, 0, &body);
        stream.extend(encode(Kind::CaptureStatus, 0, b"{}"));
        for split in 0..stream.len() {
            let mut d = Deframer::default();
            let mut records = Vec::new();
            for chunk in [&stream[..split], &stream[split..]] {
                d.push(chunk);
                while let Some(r) = d.next_record().unwrap() {
                    records.push(r.kind);
                }
            }
            assert_eq!(
                records,
                vec![Kind::Packets, Kind::CaptureStatus],
                "split {split}"
            );
        }
        let mut bad = stream.clone();
        bad[20] ^= 1;
        let mut d = Deframer::default();
        d.push(&bad);
        assert!(d.next_record().is_err());
    }

    // RB-034
    #[test]
    fn rb034_error_bodies_round_trip() {
        let body = error_body(ErrorCode::MulticastRefused, 41, "refused 239.0.0.1");
        let e = parse_error_body(&body);
        assert_eq!(e.code, Some(ErrorCode::MulticastRefused));
        assert_eq!(e.suppressed, 41);
        assert_eq!(e.message, "refused 239.0.0.1");
    }
}
