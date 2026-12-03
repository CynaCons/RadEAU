//! AUTOSAR SecOC with AES-128-CMAC (RB-006, SP-025).
//!
//! Secured I-PDU = Authentic I-PDU | truncated freshness value | truncated MAC.
//! The MAC is computed over `Data ID (2 bytes, big-endian) | Authentic I-PDU |
//! complete freshness value (8 bytes, big-endian)`; the transmitted freshness
//! value is its `freshness_bits` least-significant bits and the transmitted MAC
//! its `mac_bits` most-significant bits, each left-aligned in whole bytes.
//! The same routines verify received PDUs in the trace view.

use aes::Aes128;
use cmac::{Cmac, Mac};

#[derive(Clone)]
pub struct SecocKey {
    mac: Cmac<Aes128>,
}

impl std::fmt::Debug for SecocKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecocKey(..)")
    }
}

impl SecocKey {
    pub fn new(key: &[u8]) -> Result<Self, String> {
        let mac = <Cmac<Aes128> as Mac>::new_from_slice(key)
            .map_err(|_| "AES-128 key must be 16 bytes".to_string())?;
        Ok(Self { mac })
    }

    /// Full 128-bit CMAC over the SecOC data-to-authenticator.
    pub fn authenticator(&self, data_id: u16, authentic: &[u8], freshness: u64) -> [u8; 16] {
        let mut mac = self.mac.clone();
        mac.update(&data_id.to_be_bytes());
        mac.update(authentic);
        mac.update(&freshness.to_be_bytes());
        mac.finalize().into_bytes().into()
    }
}

/// Write the truncated freshness value (`bits` LSBs, big-endian, left-aligned) into `out`.
pub fn write_truncated_freshness(freshness: u64, bits: u8, out: &mut [u8]) {
    let bytes = usize::from(bits).div_ceil(8);
    debug_assert_eq!(out.len(), bytes);
    if bytes == 0 {
        return;
    }
    let masked = if bits >= 64 {
        freshness
    } else {
        freshness & ((1u64 << bits) - 1)
    };
    // Left-align the value within the byte span (SecOC packs MSB first).
    let shifted = if bits.is_multiple_of(8) {
        masked
    } else {
        masked << (8 - bits % 8)
    };
    let be = shifted.to_be_bytes();
    out.copy_from_slice(&be[8 - bytes..]);
}

/// Read a truncated freshness value written by [`write_truncated_freshness`].
pub fn read_truncated_freshness(bytes: &[u8], bits: u8) -> u64 {
    let mut value = 0u64;
    for b in bytes {
        value = (value << 8) | u64::from(*b);
    }
    if bits.is_multiple_of(8) {
        value
    } else {
        value >> (8 - bits % 8)
    }
}

/// Copy the `bits` MSBs of the full MAC into `out` (last byte masked).
pub fn write_truncated_mac(full: &[u8; 16], bits: u16, out: &mut [u8]) {
    let bytes = usize::from(bits).div_ceil(8);
    debug_assert_eq!(out.len(), bytes);
    out.copy_from_slice(&full[..bytes]);
    if !bits.is_multiple_of(8) {
        if let Some(last) = out.last_mut() {
            *last &= 0xFFu8 << (8 - bits % 8);
        }
    }
}

/// Reconstruct the full freshness value from the receiver's latest value and the
/// received truncated bits (AUTOSAR FvM counter scheme: smallest value >= latest
/// whose low bits match).
pub fn reconstruct_freshness(latest: u64, truncated: u64, bits: u8) -> u64 {
    if bits >= 64 {
        return truncated;
    }
    let modulus = 1u64 << bits;
    let high = latest & !(modulus - 1);
    let candidate = high | truncated;
    if candidate >= latest {
        candidate
    } else {
        candidate.wrapping_add(modulus)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmac_matches_rfc4493_vectors_rb_006() {
        // RB-006: AES-CMAC test vectors (RFC 4493, example 2) via the same primitive.
        let key = [
            0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf,
            0x4f, 0x3c,
        ];
        let msg = [
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93,
            0x17, 0x2a,
        ];
        let mut mac = <Cmac<Aes128> as Mac>::new_from_slice(&key).unwrap();
        mac.update(&msg);
        let tag: [u8; 16] = mac.finalize().into_bytes().into();
        assert_eq!(
            tag,
            [
                0x07, 0x0a, 0x16, 0xb4, 0x6b, 0x4d, 0x41, 0x44, 0xf7, 0x9b, 0xdd, 0x9d, 0xd0, 0x4a,
                0x28, 0x7c
            ]
        );
    }

    #[test]
    fn authenticator_covers_data_id_payload_and_freshness_rb_006() {
        // RB-006
        let key = SecocKey::new(&[7u8; 16]).unwrap();
        let a = key.authenticator(0x10, &[1, 2, 3], 5);
        assert_ne!(a, key.authenticator(0x11, &[1, 2, 3], 5));
        assert_ne!(a, key.authenticator(0x10, &[1, 2, 4], 5));
        assert_ne!(a, key.authenticator(0x10, &[1, 2, 3], 6));
        assert_eq!(a, key.authenticator(0x10, &[1, 2, 3], 5));
    }

    #[test]
    fn truncation_round_trips_rb_006() {
        // RB-006
        let mut out = [0u8; 2];
        write_truncated_freshness(0x1_2345, 12, &mut out);
        assert_eq!(read_truncated_freshness(&out, 12), 0x345);
        let mut fv = [0u8; 1];
        write_truncated_freshness(0x1FF, 8, &mut fv);
        assert_eq!(fv, [0xFF]);
        let full = [0xAB; 16];
        let mut mac = [0u8; 3];
        write_truncated_mac(&full, 20, &mut mac);
        assert_eq!(mac, [0xAB, 0xAB, 0xA0]);
    }

    #[test]
    fn freshness_reconstruction_handles_wrap_rb_006() {
        // RB-006
        assert_eq!(reconstruct_freshness(0x1FE, 0xFF, 8), 0x1FF);
        assert_eq!(reconstruct_freshness(0x1FF, 0x00, 8), 0x200);
        assert_eq!(reconstruct_freshness(0x200, 0x01, 8), 0x201);
    }
}
