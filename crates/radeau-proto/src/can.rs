//! CN-002: a CAN frame as pcap link type 227 (SocketCAN) holds it: an 8-byte
//! header, then the data without padding.
//!
//! | Bytes | Field |
//! |---|---|
//! | 0..4 | identifier and flags, big-endian: bit 31 extended, 30 remote, 29 error |
//! | 4 | data length |
//! | 5 | FD flags: `0x01` BRS, `0x02` ESI, `0x04` FDF |
//! | 6 | reserved |
//! | 7 | len8 DLC |

use crate::ParseError;

pub const HEADER_LEN: usize = 8;
pub const FLAG_EXTENDED: u32 = 0x8000_0000;
pub const FLAG_REMOTE: u32 = 0x4000_0000;
pub const FLAG_ERROR: u32 = 0x2000_0000;
pub const ID_MASK: u32 = 0x1FFF_FFFF;
pub const FD_BRS: u8 = 0x01;
pub const FD_ESI: u8 = 0x02;
pub const FD_FDF: u8 = 0x04;
/// Longest data of a classical and of an FD frame.
pub const MAX_CLASSIC: usize = 8;
pub const MAX_FD: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CanFrame<'a> {
    /// The identifier without its flags (for an error frame, its class bits).
    pub id: u32,
    pub extended: bool,
    pub remote: bool,
    pub error: bool,
    pub fd: bool,
    pub brs: bool,
    pub esi: bool,
    /// The length byte. A remote frame states a length and has no data.
    pub len: u8,
    pub data: &'a [u8],
}

/// CN-003: `Truncated` when the header or the data is cut, `Malformed` when
/// the length exceeds what its kind allows.
pub fn parse(record: &[u8]) -> Result<CanFrame<'_>, ParseError> {
    let Some(&[a, b, c, d, len, flags, _, _]) = record.first_chunk::<HEADER_LEN>() else {
        return Err(ParseError::Truncated);
    };
    let word = u32::from_be_bytes([a, b, c, d]);
    let fd = flags & FD_FDF != 0;
    let remote = word & FLAG_REMOTE != 0;
    let max = if fd { MAX_FD } else { MAX_CLASSIC };
    if usize::from(len) > max {
        return Err(ParseError::Malformed);
    }
    let data = if remote {
        &[][..]
    } else {
        record
            .get(HEADER_LEN..HEADER_LEN + usize::from(len))
            .ok_or(ParseError::Truncated)?
    };
    Ok(CanFrame {
        id: word & ID_MASK,
        extended: word & FLAG_EXTENDED != 0,
        remote,
        error: word & FLAG_ERROR != 0,
        fd,
        brs: fd && flags & FD_BRS != 0,
        esi: fd && flags & FD_ESI != 0,
        len,
        data,
    })
}

impl CanFrame<'_> {
    /// Appends the record of this frame to `out`.
    pub fn build(&self, out: &mut Vec<u8>) {
        let mut word = self.id & ID_MASK;
        for (set, flag) in [
            (self.extended, FLAG_EXTENDED),
            (self.remote, FLAG_REMOTE),
            (self.error, FLAG_ERROR),
        ] {
            if set {
                word |= flag;
            }
        }
        let mut flags = 0;
        if self.fd {
            flags = FD_FDF | if self.brs { FD_BRS } else { 0 } | if self.esi { FD_ESI } else { 0 };
        }
        out.extend_from_slice(&word.to_be_bytes());
        out.extend_from_slice(&[self.len, flags, 0, 0]);
        out.extend_from_slice(self.data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: u32, data: &[u8]) -> CanFrame<'_> {
        CanFrame {
            id,
            extended: false,
            remote: false,
            error: false,
            fd: false,
            brs: false,
            esi: false,
            len: data.len() as u8,
            data,
        }
    }

    /// CN-002.
    #[test]
    fn cn_002_byte_vectors() {
        let fd_data = [0x5A; 12];
        let cases: [(CanFrame, Vec<u8>); 6] = [
            (
                frame(0x123, &[0xDE, 0xAD]),
                vec![0, 0, 1, 0x23, 2, 0, 0, 0, 0xDE, 0xAD],
            ),
            (
                CanFrame {
                    extended: true,
                    ..frame(0x1ABC_DE01, &[1])
                },
                vec![0x9A, 0xBC, 0xDE, 0x01, 1, 0, 0, 0, 1],
            ),
            (
                CanFrame {
                    remote: true,
                    len: 8,
                    ..frame(0x100, &[])
                },
                vec![0x40, 0, 1, 0, 8, 0, 0, 0],
            ),
            (
                CanFrame {
                    error: true,
                    ..frame(0x40, &[0; 8])
                },
                [&[0x20, 0, 0, 0x40, 8, 0, 0, 0][..], &[0; 8]].concat(),
            ),
            (
                CanFrame {
                    fd: true,
                    ..frame(0x90, &fd_data)
                },
                [&[0, 0, 0, 0x90, 12, 4, 0, 0][..], &fd_data].concat(),
            ),
            (
                CanFrame {
                    fd: true,
                    brs: true,
                    esi: true,
                    ..frame(0x90, &fd_data)
                },
                [&[0, 0, 0, 0x90, 12, 7, 0, 0][..], &fd_data].concat(),
            ),
        ];
        for (frame, bytes) in cases {
            let mut out = Vec::new();
            frame.build(&mut out);
            assert_eq!(out, bytes);
            assert_eq!(parse(&bytes), Ok(frame));
        }
    }

    /// CN-003.
    #[test]
    fn cn_003_short_and_over_long_records_are_refused() {
        assert_eq!(parse(&[0; 7]), Err(ParseError::Truncated));
        assert_eq!(
            parse(&[0, 0, 0, 1, 2, 0, 0, 0, 9]),
            Err(ParseError::Truncated)
        );
        assert_eq!(parse(&[0, 0, 0, 1, 9, 0, 0, 0]), Err(ParseError::Malformed));
        assert_eq!(
            parse(&[0, 0, 0, 1, 65, 4, 0, 0]),
            Err(ParseError::Malformed)
        );
    }

    #[test]
    fn cn_003_random_bytes_never_panic() {
        // A fixed xorshift sequence over every length from 0 to 80.
        let mut x = 0x2545_F491_4F6C_DD1D_u64;
        for round in 0..20_000 {
            let bytes: Vec<u8> = (0..round % 81)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    (x >> 24) as u8
                })
                .collect();
            if let Ok(frame) = parse(&bytes) {
                assert!(frame.data.len() <= MAX_FD);
                let mut out = Vec::new();
                frame.build(&mut out);
                assert_eq!(parse(&out), Ok(frame));
            }
        }
    }
}
