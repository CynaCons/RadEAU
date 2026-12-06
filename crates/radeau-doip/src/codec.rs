//! DoIP message encoding and a TCP stream reassembler (DG-002, DG-004, DG-011).

pub const HEADER_LEN: usize = 8;

pub const PT_HEADER_NACK: u16 = 0x0000;
pub const PT_VEHICLE_ID_REQUEST: u16 = 0x0001;
pub const PT_VEHICLE_ANNOUNCEMENT: u16 = 0x0004;
pub const PT_ROUTING_ACTIVATION_REQUEST: u16 = 0x0005;
pub const PT_ROUTING_ACTIVATION_RESPONSE: u16 = 0x0006;
pub const PT_ALIVE_CHECK_REQUEST: u16 = 0x0007;
pub const PT_ALIVE_CHECK_RESPONSE: u16 = 0x0008;
pub const PT_ENTITY_STATUS_REQUEST: u16 = 0x4001;
pub const PT_ENTITY_STATUS_RESPONSE: u16 = 0x4002;
pub const PT_DIAGNOSTIC: u16 = 0x8001;
pub const PT_DIAGNOSTIC_ACK: u16 = 0x8002;
pub const PT_DIAGNOSTIC_NACK: u16 = 0x8003;

/// Payload types a tester can receive on TCP; anything else is "unknown
/// payload type" for header checks.
fn known_tcp_payload_type(pt: u16) -> bool {
    matches!(
        pt,
        PT_HEADER_NACK
            | PT_ROUTING_ACTIVATION_REQUEST
            | PT_ROUTING_ACTIVATION_RESPONSE
            | PT_ALIVE_CHECK_REQUEST
            | PT_ALIVE_CHECK_RESPONSE
            | PT_ENTITY_STATUS_REQUEST
            | PT_ENTITY_STATUS_RESPONSE
            | 0x4003
            | 0x4004
            | PT_DIAGNOSTIC
            | PT_DIAGNOSTIC_ACK
            | PT_DIAGNOSTIC_NACK
    )
}

pub fn message(version: u8, payload_type: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + body.len());
    out.push(version);
    out.push(!version);
    out.extend_from_slice(&payload_type.to_be_bytes());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(body);
    out
}

pub fn routing_activation_request(
    version: u8,
    tester: u16,
    activation_type: u8,
    oem: Option<[u8; 4]>,
) -> Vec<u8> {
    let mut body = Vec::with_capacity(11);
    body.extend_from_slice(&tester.to_be_bytes());
    body.push(activation_type);
    body.extend_from_slice(&[0; 4]);
    if let Some(oem) = oem {
        body.extend_from_slice(&oem);
    }
    message(version, PT_ROUTING_ACTIVATION_REQUEST, &body)
}

pub fn alive_check_response(version: u8, tester: u16) -> Vec<u8> {
    message(version, PT_ALIVE_CHECK_RESPONSE, &tester.to_be_bytes())
}

pub fn diagnostic(version: u8, source: u16, target: u16, uds: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(4 + uds.len());
    body.extend_from_slice(&source.to_be_bytes());
    body.extend_from_slice(&target.to_be_bytes());
    body.extend_from_slice(uds);
    message(version, PT_DIAGNOSTIC, &body)
}

/// Vehicle identification request: protocol version 0xFF (default) is what
/// ISO prescribes for requests sent before the entity's version is known.
pub fn vehicle_id_request(version: u8) -> Vec<u8> {
    message(version, PT_VEHICLE_ID_REQUEST, &[])
}

/// One reassembled message, or a header check violation (DG-004).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Message {
        version: u8,
        payload_type: u16,
        body: Vec<u8>,
    },
    /// The header broke a rule. `code` is the generic header NACK code the
    /// rule maps to; `fatal` means the stream cannot be trusted any more.
    Violation {
        code: u8,
        fatal: bool,
        header: [u8; HEADER_LEN],
    },
}

/// Accumulates TCP bytes into DoIP messages. Too-large messages are skipped
/// without buffering their body.
#[derive(Debug)]
pub struct Framer {
    buf: Vec<u8>,
    skip: usize,
    max_payload: usize,
    poisoned: bool,
}

impl Framer {
    pub fn new(max_payload: usize) -> Self {
        Self {
            buf: Vec::new(),
            skip: 0,
            max_payload,
            poisoned: false,
        }
    }

    pub fn push(&mut self, mut bytes: &[u8], out: &mut Vec<Frame>) {
        if self.poisoned {
            return;
        }
        if self.skip > 0 {
            let n = self.skip.min(bytes.len());
            self.skip -= n;
            bytes = &bytes[n..];
        }
        self.buf.extend_from_slice(bytes);
        loop {
            if self.buf.len() < HEADER_LEN {
                return;
            }
            let header: [u8; HEADER_LEN] = self.buf[..HEADER_LEN].try_into().expect("8 bytes");
            if header[1] != !header[0] {
                self.poisoned = true;
                self.buf.clear();
                out.push(Frame::Violation {
                    code: 0x00,
                    fatal: true,
                    header,
                });
                return;
            }
            let payload_type = u16::from_be_bytes([header[2], header[3]]);
            let len = u32::from_be_bytes(header[4..8].try_into().expect("4 bytes")) as usize;
            if len > self.max_payload {
                out.push(Frame::Violation {
                    code: 0x02,
                    fatal: false,
                    header,
                });
                let available = self.buf.len() - HEADER_LEN;
                if available >= len {
                    self.buf.drain(..HEADER_LEN + len);
                    continue;
                }
                self.skip = len - available;
                self.buf.clear();
                return;
            }
            if self.buf.len() < HEADER_LEN + len {
                return;
            }
            let body = self.buf[HEADER_LEN..HEADER_LEN + len].to_vec();
            self.buf.drain(..HEADER_LEN + len);
            if !known_tcp_payload_type(payload_type) {
                out.push(Frame::Violation {
                    code: 0x01,
                    fatal: false,
                    header,
                });
                continue;
            }
            if let Some(code) = length_violation(payload_type, body.len()) {
                out.push(Frame::Violation {
                    code,
                    fatal: true,
                    header,
                });
                self.poisoned = true;
                self.buf.clear();
                return;
            }
            out.push(Frame::Message {
                version: header[0],
                payload_type,
                body,
            });
        }
    }
}

/// Invalid payload length for the fixed-size messages (code 0x04).
fn length_violation(payload_type: u16, len: usize) -> Option<u8> {
    let ok = match payload_type {
        PT_HEADER_NACK => len == 1,
        PT_ROUTING_ACTIVATION_RESPONSE => len == 9 || len == 13,
        PT_ALIVE_CHECK_REQUEST | PT_ENTITY_STATUS_REQUEST => len == 0,
        PT_ALIVE_CHECK_RESPONSE => len == 2,
        PT_ENTITY_STATUS_RESPONSE => len == 3 || len == 7,
        PT_DIAGNOSTIC | PT_DIAGNOSTIC_ACK | PT_DIAGNOSTIC_NACK => len >= 5,
        _ => true,
    };
    (!ok).then_some(0x04)
}

pub fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02X}");
    }
    s
}

/// Parses hex written by an agent: whitespace, `0x` prefixes and `:`/`,`/`-`
/// separators are ignored.
pub fn parse_hex(text: &str) -> Result<Vec<u8>, String> {
    let mut digits = String::with_capacity(text.len());
    for token in text.split(|c: char| c.is_whitespace() || matches!(c, ':' | ',' | '-')) {
        let token = token
            .strip_prefix("0x")
            .or_else(|| token.strip_prefix("0X"))
            .unwrap_or(token);
        digits.push_str(token);
    }
    if !digits.len().is_multiple_of(2) {
        return Err(format!("odd number of hex digits ({})", digits.len()));
    }
    (0..digits.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&digits[i..i + 2], 16)
                .map_err(|_| format!("invalid hex at digit {}: {:?}", i, &digits[i..i + 2]))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // DG-002
    fn dg_002_routing_activation_bytes() {
        assert_eq!(
            routing_activation_request(3, 0x0E80, 0x00, None),
            vec![0x03, 0xFC, 0x00, 0x05, 0, 0, 0, 7, 0x0E, 0x80, 0x00, 0, 0, 0, 0]
        );
        let with_oem = routing_activation_request(2, 0x0E81, 0xE0, Some([1, 2, 3, 4]));
        assert_eq!(with_oem[0..2], [0x02, 0xFD]);
        assert_eq!(with_oem[7], 11);
        assert_eq!(&with_oem[8..], &[0x0E, 0x81, 0xE0, 0, 0, 0, 0, 1, 2, 3, 4]);
    }

    #[test]
    // DG-011
    fn dg_011_diagnostic_message_bytes() {
        assert_eq!(
            diagnostic(3, 0x0E80, 0x1001, &[0x22, 0xF1, 0x90]),
            vec![0x03, 0xFC, 0x80, 0x01, 0, 0, 0, 7, 0x0E, 0x80, 0x10, 0x01, 0x22, 0xF1, 0x90]
        );
    }

    #[test]
    fn framer_reassembles_split_and_coalesced_messages() {
        let a = alive_check_response(3, 0x0E80);
        let b = diagnostic(3, 0x1001, 0x0E80, &[0x62, 0xF1, 0x90, 1, 2]);
        let mut all = a.clone();
        all.extend_from_slice(&b);
        let mut framer = Framer::new(4096);
        let mut out = Vec::new();
        for chunk in all.chunks(3) {
            framer.push(chunk, &mut out);
        }
        assert_eq!(out.len(), 2);
        assert!(
            matches!(&out[1], Frame::Message { payload_type: PT_DIAGNOSTIC, body, .. } if body.len() == 9)
        );
    }

    #[test]
    // DG-004
    fn dg_004_header_checks() {
        let mut framer = Framer::new(16);
        let mut out = Vec::new();
        // Too large: skipped, the next message still parses.
        let mut big = diagnostic(3, 1, 2, &[0; 40]);
        big.extend_from_slice(&alive_check_response(3, 7));
        framer.push(&big[..20], &mut out);
        framer.push(&big[20..], &mut out);
        assert!(matches!(
            out[0],
            Frame::Violation {
                code: 0x02,
                fatal: false,
                ..
            }
        ));
        assert!(matches!(
            &out[1],
            Frame::Message {
                payload_type: PT_ALIVE_CHECK_RESPONSE,
                ..
            }
        ));
        // Unknown payload type: discarded.
        out.clear();
        framer.push(&message(3, 0x1234, &[1]), &mut out);
        assert!(matches!(
            out[0],
            Frame::Violation {
                code: 0x01,
                fatal: false,
                ..
            }
        ));
        // Bad length on a fixed-size message: fatal.
        out.clear();
        framer.push(&message(3, PT_ALIVE_CHECK_RESPONSE, &[1, 2, 3]), &mut out);
        assert!(matches!(
            out[0],
            Frame::Violation {
                code: 0x04,
                fatal: true,
                ..
            }
        ));
        // Incorrect pattern: fatal.
        let mut framer = Framer::new(16);
        out.clear();
        framer.push(&[3, 3, 0, 8, 0, 0, 0, 0], &mut out);
        assert!(matches!(
            out[0],
            Frame::Violation {
                code: 0x00,
                fatal: true,
                ..
            }
        ));
    }

    #[test]
    fn hex_parsing_is_tolerant() {
        assert_eq!(parse_hex("22 F1 90").unwrap(), vec![0x22, 0xF1, 0x90]);
        assert_eq!(parse_hex("0x22,0xf1:90").unwrap(), vec![0x22, 0xF1, 0x90]);
        assert!(parse_hex("2").is_err());
        assert!(parse_hex("zz").is_err());
        assert_eq!(hex(&[0x7F, 0x22, 0x78]), "7F2278");
    }
}
