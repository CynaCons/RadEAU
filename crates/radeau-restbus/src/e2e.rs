//! AUTOSAR E2E Profile 6 (RB-019): CRC16 CCITT-FALSE, 16-bit length and an
//! 8-bit counter in a 5-byte header.
//!
//! The protected data is the byte range the E2E transformer sees. For a
//! SOME/IP event that is the SOME/IP header from the request ID (client and
//! session id) through the return code, then the payload: the message ID and
//! length are the "upper header" the transformer shifts out. The header sits at
//! `offset` bytes into that data:
//!
//! ```text
//! data = [ .. offset .. | CRC (2, BE) | Length (2, BE) | Counter (1) | .. ]
//! CRC  = CRC16-CCITT-FALSE(data[..offset] | data[offset+2..] | DataID (2, BE))
//! ```
//!
//! Length is the whole data length in bytes; the counter wraps 0xFF → 0x00.

/// CRC-16/CCITT-FALSE (poly 0x1021, init 0xFFFF, no reflection, xorout 0).
pub fn crc16_ccitt_false(start: u16, bytes: &[u8]) -> u16 {
    let mut crc = start;
    for b in bytes {
        crc ^= u16::from(*b) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// Size of the Profile 6 header.
pub const P06_HEADER_LEN: usize = 5;

/// Write length and counter at `offset`, then the CRC over the rest and the Data ID.
pub fn p06_protect(data: &mut [u8], offset: usize, data_id: u16, counter: u8) {
    let len = data.len() as u16;
    data[offset + 2..offset + 4].copy_from_slice(&len.to_be_bytes());
    data[offset + 4] = counter;
    let crc = p06_crc(data, offset, data_id);
    data[offset..offset + 2].copy_from_slice(&crc.to_be_bytes());
}

pub fn p06_crc(data: &[u8], offset: usize, data_id: u16) -> u16 {
    let crc = crc16_ccitt_false(0xFFFF, &data[..offset]);
    let crc = crc16_ccitt_false(crc, &data[offset + 2..]);
    crc16_ccitt_false(crc, &data_id.to_be_bytes())
}

/// Result of checking a received Profile 6 header (used by tests and the trace).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct P06Check {
    pub crc_ok: bool,
    pub length_ok: bool,
    pub counter: u8,
}

pub fn p06_check(data: &[u8], offset: usize, data_id: u16) -> Option<P06Check> {
    let header = data.get(offset..offset + P06_HEADER_LEN)?;
    let crc = u16::from_be_bytes([header[0], header[1]]);
    let len = u16::from_be_bytes([header[2], header[3]]);
    Some(P06Check {
        crc_ok: crc == p06_crc(data, offset, data_id),
        length_ok: usize::from(len) == data.len(),
        counter: header[4],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc16_ccitt_false_check_value_rb_019() {
        // RB-019: the catalogue check value of CRC-16/CCITT-FALSE.
        assert_eq!(crc16_ccitt_false(0xFFFF, b"123456789"), 0x29B1);
    }

    #[test]
    fn profile6_reference_vectors_rb_019() {
        // RB-019: vectors from the autosar-e2e crate's Profile 6 tests
        // (Data ID 0x1234, all-zero data, counter 0).
        let mut data = [0u8; 8];
        p06_protect(&mut data, 0, 0x1234, 0);
        assert_eq!(data, [0xB1, 0x55, 0x00, 0x08, 0x00, 0, 0, 0]);
        let mut data = [0u8; 16];
        p06_protect(&mut data, 8, 0x1234, 0);
        assert_eq!(&data[8..13], &[0x4E, 0xB7, 0x00, 0x10, 0x00]);
        assert_eq!(&data[..8], &[0; 8]);
        let check = p06_check(&data, 8, 0x1234).unwrap();
        assert!(check.crc_ok && check.length_ok);
        data[15] ^= 1;
        assert!(!p06_check(&data, 8, 0x1234).unwrap().crc_ok);
        assert!(!p06_check(&[0u8; 16], 8, 0x1235).unwrap().crc_ok);
    }
}
