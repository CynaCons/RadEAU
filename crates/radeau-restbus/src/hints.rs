//! Decode hints derived from a rest-bus config (SP-023..SP-025).
//!
//! UdpNm and SoAd PDU containers have no well-known port, and SecOC lengths and
//! keys live in the system description, not on the wire. A loaded rest-bus
//! config tells the trace view which UDP ports carry NM and PDU containers and
//! how each secured PDU is laid out, so frames on the bus — our own or the real
//! ECUs' — decode fully. A config with every message disabled is a decode-only
//! profile.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::config::{
    parse_hex, MessageKind, NmLayout, RestbusConfig, SecocConfig, SECOC_DEFAULT_FRESHNESS_BITS,
    SECOC_DEFAULT_MAC_BITS,
};
use crate::secoc::{
    read_truncated_freshness, reconstruct_freshness, write_truncated_mac, SecocKey,
};

/// Where a SecOC layout applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecocScope {
    /// A PDU inside a SoAd PDU container, by PDU id.
    Pdu(u32),
    /// A SOME/IP event payload.
    Someip { service: u16, method: u16 },
    /// A plain UDP payload on this destination port.
    UdpPort(u16),
}

#[derive(Debug)]
pub struct SecocHint {
    pub scope: SecocScope,
    pub data_id: u16,
    pub freshness_bits: u8,
    pub mac_bits: u16,
    key: Option<SecocKey>,
    /// Highest freshness verified so far; seeds reconstruction of the next one.
    latest: AtomicU64,
}

/// A secured PDU split into its parts, with the MAC check result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecocSplit {
    pub authentic_len: usize,
    pub freshness_len: usize,
    pub mac_len: usize,
    pub truncated_freshness: u64,
    /// `Some(full freshness)` when the MAC verified; `None` when it did not or no key is known.
    pub verified_freshness: Option<u64>,
    pub key_known: bool,
}

/// How far past the last verified freshness a search looks before giving up.
const FRESHNESS_SEARCH_WINDOWS: u64 = 1024;

impl SecocHint {
    fn from_config(scope: SecocScope, s: &SecocConfig) -> Self {
        Self {
            scope,
            data_id: s.data_id.0 as u16,
            freshness_bits: s.freshness_bits.unwrap_or(SECOC_DEFAULT_FRESHNESS_BITS),
            mac_bits: s.mac_bits.unwrap_or(SECOC_DEFAULT_MAC_BITS),
            key: parse_hex(&s.key).ok().and_then(|k| SecocKey::new(&k).ok()),
            latest: AtomicU64::new(s.freshness_start.map_or(0, |f| f.0)),
        }
    }

    pub fn overhead(&self) -> usize {
        usize::from(self.freshness_bits).div_ceil(8) + usize::from(self.mac_bits).div_ceil(8)
    }

    /// Split a secured PDU and try to verify its MAC (SP-025).
    pub fn split_and_verify(&self, secured: &[u8]) -> Option<SecocSplit> {
        let fv_len = usize::from(self.freshness_bits).div_ceil(8);
        let mac_len = usize::from(self.mac_bits).div_ceil(8);
        let authentic_len = secured.len().checked_sub(fv_len + mac_len)?;
        let authentic = &secured[..authentic_len];
        let truncated = read_truncated_freshness(
            &secured[authentic_len..authentic_len + fv_len],
            self.freshness_bits,
        );
        let mac = &secured[authentic_len + fv_len..];
        let mut split = SecocSplit {
            authentic_len,
            freshness_len: fv_len,
            mac_len,
            truncated_freshness: truncated,
            verified_freshness: None,
            key_known: self.key.is_some(),
        };
        let Some(key) = &self.key else {
            return Some(split);
        };
        let matches = |freshness: u64| {
            let full = key.authenticator(self.data_id, authentic, freshness);
            let mut expected = [0u8; 16];
            write_truncated_mac(&full, self.mac_bits, &mut expected[..mac_len]);
            expected[..mac_len] == *mac
        };
        let latest = self.latest.load(Ordering::Relaxed);
        let first = reconstruct_freshness(latest, truncated, self.freshness_bits);
        let mut found = matches(first).then_some(first);
        if found.is_none() && self.freshness_bits < 64 {
            // Frames are dissected on demand and out of order: search the low windows.
            found = (0..FRESHNESS_SEARCH_WINDOWS)
                .map(|k| (k << self.freshness_bits) | truncated)
                .find(|&candidate| matches(candidate));
        }
        if let Some(f) = found {
            self.latest.fetch_max(f, Ordering::Relaxed);
        }
        split.verified_freshness = found;
        Some(split)
    }
}

#[derive(Debug, Default)]
pub struct DecodeHints {
    pub name: Option<String>,
    pub nm_ports: Vec<u16>,
    /// UdpNm byte layout per port (RB-021, SP-023); the first config wins.
    pub nm_layouts: Vec<(u16, NmLayout)>,
    pub pdu_ports: Vec<u16>,
    pub secoc: Vec<SecocHint>,
}

impl DecodeHints {
    pub fn from_config(config: &RestbusConfig) -> Self {
        let mut hints = Self {
            name: config.name.clone(),
            ..Self::default()
        };
        for m in &config.messages {
            let port = m.dst.port;
            match &m.kind {
                MessageKind::UdpNm {
                    nid_position,
                    cbv_position,
                    ..
                } => {
                    push_unique(&mut hints.nm_ports, port);
                    if let Some(p) = port {
                        if !hints.nm_layouts.iter().any(|(q, _)| *q == p) {
                            hints
                                .nm_layouts
                                .push((p, NmLayout::new(*nid_position, *cbv_position)));
                        }
                    }
                }
                MessageKind::PduContainer { pdus } => {
                    push_unique(&mut hints.pdu_ports, port);
                    for pdu in pdus {
                        if let Some(s) = &pdu.secoc {
                            hints
                                .secoc
                                .push(SecocHint::from_config(SecocScope::Pdu(pdu.id.0 as u32), s));
                        }
                    }
                }
                MessageKind::SomeipEvent {
                    service_id,
                    event_id,
                    ..
                } => {
                    if let Some(s) = &m.secoc {
                        hints.secoc.push(SecocHint::from_config(
                            SecocScope::Someip {
                                service: service_id.0 as u16,
                                method: event_id.0 as u16,
                            },
                            s,
                        ));
                    }
                }
                MessageKind::Udp { .. } => {
                    if let (Some(s), Some(p)) = (&m.secoc, port) {
                        hints
                            .secoc
                            .push(SecocHint::from_config(SecocScope::UdpPort(p), s));
                    }
                }
                MessageKind::Raw { .. } | MessageKind::SomeipSdOffer { .. } => {}
            }
        }
        hints
    }

    pub fn is_nm_port(&self, src: u16, dst: u16) -> bool {
        self.nm_ports.contains(&dst) || self.nm_ports.contains(&src)
    }

    /// The UdpNm layout configured for a port pair (default: node id byte 0, CBV byte 1).
    pub fn nm_layout(&self, src: u16, dst: u16) -> NmLayout {
        self.nm_layouts
            .iter()
            .find(|(p, _)| *p == dst)
            .or_else(|| self.nm_layouts.iter().find(|(p, _)| *p == src))
            .map_or(NmLayout::new(None, None), |(_, l)| *l)
    }

    pub fn is_pdu_port(&self, src: u16, dst: u16) -> bool {
        self.pdu_ports.contains(&dst) || self.pdu_ports.contains(&src)
    }

    pub fn secoc_for(&self, scope: SecocScope) -> Option<&SecocHint> {
        self.secoc.iter().find(|h| h.scope == scope)
    }
}

fn push_unique(list: &mut Vec<u16>, port: Option<u16>) {
    if let Some(p) = port {
        if !list.contains(&p) {
            list.push(p);
        }
    }
}

/// One PDU of a SoAd PDU container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContainedPdu<'a> {
    pub offset: usize,
    pub id: u32,
    pub data: &'a [u8],
}

/// Parse a SoAd PDU-header container (SP-024): repeated `id(4) | length(4) | data`
/// filling the datagram exactly. `None` when the headers do not tile the bytes.
pub fn parse_pdu_container(bytes: &[u8]) -> Option<Vec<ContainedPdu<'_>>> {
    let mut pdus = Vec::new();
    let mut at = 0usize;
    while at < bytes.len() {
        let header = bytes.get(at..at + 8)?;
        let id = u32::from_be_bytes(header[0..4].try_into().ok()?);
        let len = u32::from_be_bytes(header[4..8].try_into().ok()?) as usize;
        let data = bytes.get(at + 8..(at + 8).checked_add(len)?)?;
        pdus.push(ContainedPdu {
            offset: at,
            id,
            data,
        });
        at += 8 + len;
        if pdus.len() > 256 {
            return None;
        }
    }
    (!pdus.is_empty()).then_some(pdus)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse;
    use crate::engine::Engine;

    #[test]
    fn container_parse_tiles_exactly_sp_024() {
        // SP-024
        let bytes = [0, 0, 1, 0, 0, 0, 0, 2, 0xAA, 0xBB, 0, 0, 1, 1, 0, 0, 0, 0];
        let pdus = parse_pdu_container(&bytes).unwrap();
        assert_eq!(pdus.len(), 2);
        assert_eq!(pdus[0].id, 0x100);
        assert_eq!(pdus[0].data, &[0xAA, 0xBB]);
        assert_eq!(pdus[1].offset, 10);
        assert_eq!(pdus[1].data, &[] as &[u8]);
        assert!(parse_pdu_container(&bytes[..17]).is_none());
        assert!(parse_pdu_container(&[]).is_none());
        assert!(parse_pdu_container(&[0, 0, 0, 1, 0xFF, 0xFF, 0xFF, 0xFF]).is_none());
    }

    #[test]
    fn hints_verify_frames_the_engine_sends_sp_025() {
        // SP-025, RB-006: what the engine secures, the trace verifies.
        let cfg = parse(
            r#"{"version":1,"nodes":[{"name":"A","mac":"02:00:00:00:00:01","ip":"10.0.0.1"}],
            "messages":[
              {"name":"c","node":"A","cycleMs":10,"dst":{"ip":"239.0.0.1","port":42000},"type":"pduContainer",
               "pdus":[{"id":"0x123","payload":"01 02 03 04","counters":[{"offset":0,"bits":8}],
                        "secoc":{"dataId":"0x55","freshnessBits":8,"macBits":28,"key":"000102030405060708090a0b0c0d0e0f"}}]},
              {"name":"nm","node":"A","cycleMs":100,"dst":{"ip":"239.0.0.2","port":42001},"type":"udpNm","nodeId":5}
            ]}"#,
        )
        .unwrap();
        let hints = DecodeHints::from_config(&cfg);
        assert!(hints.is_pdu_port(1, 42000));
        assert!(hints.is_nm_port(42001, 1));
        let hint = hints.secoc_for(SecocScope::Pdu(0x123)).unwrap();
        let mut engine = Engine::new(&cfg).unwrap();
        engine.start(0);
        let mut frames = Vec::new();
        for t in 0..300u64 {
            engine.poll(t * 10_000_000, |f| {
                frames.push(f.to_vec());
                Ok(())
            });
        }
        // Freshness has wrapped the 8-bit window; verification still finds it.
        let container_frames: Vec<_> = frames.iter().filter(|f| f.len() > 50).collect();
        assert!(container_frames.len() >= 290);
        for (n, f) in container_frames.iter().enumerate().skip(280) {
            let app = &f[42..];
            let pdus = parse_pdu_container(app).unwrap();
            let split = hint.split_and_verify(pdus[0].data).unwrap();
            assert_eq!(split.authentic_len, 4);
            assert_eq!(split.verified_freshness, Some(n as u64), "frame {n}");
        }
        // A corrupted byte fails verification.
        let mut bad = container_frames[5][42..].to_vec();
        bad[9] ^= 1;
        let pdus = parse_pdu_container(&bad).unwrap();
        assert_eq!(
            hint.split_and_verify(pdus[0].data)
                .unwrap()
                .verified_freshness,
            None
        );
    }
}
