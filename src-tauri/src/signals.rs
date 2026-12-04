//! Signal time series for the Signals view (GR-009).
//!
//! The chart asks for the decoded values of a few catalog signals; this module
//! walks the retained frame ring once, splits every UDP payload into its
//! SOME/IP messages, and decodes the requested signals of each matching event
//! with `radeau_catalog::decode_scaled`. The reply is columnar — one time
//! array, one value column per requested signal — and incremental: the caller
//! passes back `next` and receives only frames retained since.
//!
//! A row is emitted per matching SOME/IP message. A column holds `null` where
//! that message does not carry the signal; the chart fills those by
//! zero-order hold, because a decoded signal holds its value between frames.

use radeau_catalog::{Catalog, Signal};
use radeau_proto::someip;
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::{capture::CaptureState, catalog::CatalogState, dissect::FrameRing};

/// Frames visited per call. Bounds the time the ring lock is held so the
/// capture reader never waits long; the caller loops while `more` is set.
const SCAN_LIMIT: usize = 20_000;
/// Hard cap on requested signals per call.
const MAX_KEYS: usize = 64;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SignalKey {
    pub service: u16,
    pub event: u16,
    pub signal: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalQuery {
    pub keys: Vec<SignalKey>,
    /// Last frame index already consumed, from the previous reply's `next`.
    #[serde(default)]
    pub after: Option<u64>,
    /// Ring generation the cursor belongs to, from the previous reply.
    #[serde(default)]
    pub generation: Option<u64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SignalBatch {
    /// Session time in seconds, non-decreasing.
    pub t: Vec<f64>,
    /// One column per requested key, index-aligned with `t`.
    pub values: Vec<Vec<Option<f64>>>,
    /// Cursor for the next call: the last frame index visited.
    pub next: Option<u64>,
    pub generation: u64,
    /// True when the caller's cursor belonged to an earlier session: the
    /// caller must drop what it holds before appending this batch.
    pub reset: bool,
    /// True when the scan stopped at `SCAN_LIMIT` with frames still pending.
    pub more: bool,
    /// Indexes of keys that the active catalog does not define.
    pub unknown: Vec<usize>,
}

struct Resolved {
    service: u16,
    event: u16,
    signal: Signal,
}

fn resolve(keys: &[SignalKey], catalog: Option<&Catalog>) -> (Vec<Option<Resolved>>, Vec<usize>) {
    let mut unknown = Vec::new();
    let resolved = keys
        .iter()
        .enumerate()
        .map(|(i, key)| {
            let found = catalog
                .and_then(|c| c.event(key.service, key.event))
                .and_then(|ev| ev.signals.iter().find(|s| s.name == key.signal))
                .map(|signal| Resolved {
                    service: key.service,
                    event: key.event,
                    signal: signal.clone(),
                });
            if found.is_none() {
                unknown.push(i);
            }
            found
        })
        .collect();
    (resolved, unknown)
}

/// Pure scan over a ring; the command wraps it with the locks.
pub(crate) fn scan(
    ring: &FrameRing,
    query: &SignalQuery,
    catalog: Option<&Catalog>,
) -> SignalBatch {
    let keys = &query.keys[..query.keys.len().min(MAX_KEYS)];
    let (resolved, unknown) = resolve(keys, catalog);
    let generation = ring.generation();
    let reset = query.generation.is_some_and(|g| g != generation);
    let after = if reset { None } else { query.after };
    let mut t = Vec::new();
    let mut values: Vec<Vec<Option<f64>>> = vec![Vec::new(); keys.len()];
    let any = resolved.iter().any(Option::is_some);
    let mut visited = 0usize;
    let last = ring.visit_after(after, SCAN_LIMIT, |frame| {
        visited += 1;
        if !any || frame.frame.proto != crate::codes::PROTO_SOMEIP {
            return;
        }
        let Some(mut rest) = frame.wire.get(frame.frame.payload_off as usize..) else {
            return;
        };
        // A datagram may carry several SOME/IP messages back to back.
        while let Ok((header, payload)) = someip::parse(rest) {
            let mut row: Option<usize> = None;
            for (col, r) in resolved.iter().enumerate() {
                let Some(r) = r else { continue };
                if r.service != header.service_id || r.event != header.method_id {
                    continue;
                }
                let Some(v) = radeau_catalog::decode_scaled(&r.signal, payload) else {
                    continue;
                };
                let at = *row.get_or_insert_with(|| {
                    t.push(frame.t_s);
                    for c in values.iter_mut() {
                        c.push(None);
                    }
                    t.len() - 1
                });
                values[col][at] = v.is_finite().then_some(v);
            }
            let size = 8usize.saturating_add(header.length as usize);
            match rest.get(size..) {
                Some(next) if !next.is_empty() => rest = next,
                _ => break,
            }
        }
    });
    SignalBatch {
        t,
        values,
        next: last.or(after),
        generation,
        reset,
        more: visited == SCAN_LIMIT,
        unknown,
    }
}

#[tauri::command]
pub async fn signal_samples(
    capture: State<'_, CaptureState>,
    catalog: State<'_, CatalogState>,
    query: SignalQuery,
) -> Result<SignalBatch, String> {
    catalog.with_active(|active| capture.with_frame_ring(|ring| scan(ring, &query, active)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::GenFrame;
    use radeau_catalog::{BaseType, Event, EventKind, Service};
    use std::collections::BTreeMap;

    fn catalog() -> Catalog {
        let sig = |name: &str, off: usize, base: BaseType, factor: f64| Signal {
            name: name.into(),
            byte_offset: off,
            byte_len: base.byte_len(),
            base,
            factor,
            offset: 0.0,
            unit: String::new(),
            value_table: BTreeMap::new(),
            byte_order: radeau_catalog::ByteOrder::Big,
            bitfield: Vec::new(),
        };
        Catalog {
            services: vec![Service {
                service_id: 0x1104,
                name: "VehicleDynamics".into(),
                instance_id: 1,
                major_version: 1,
                minor_version: 0,
                events: vec![
                    Event {
                        event_id: 0x8001,
                        name: "Motion".into(),
                        kind: EventKind::Event,
                        signals: vec![
                            sig("speed", 0, BaseType::U16, 0.1),
                            sig("yaw", 2, BaseType::S16, 0.01),
                        ],
                        byte_order: radeau_catalog::ByteOrder::Big,
                        payload_length: 4,
                        layout_complete: true,
                        e2e: None,
                    },
                    Event {
                        event_id: 0x8002,
                        name: "Steering".into(),
                        kind: EventKind::Event,
                        signals: vec![sig("angle", 0, BaseType::S16, 1.0)],
                        byte_order: radeau_catalog::ByteOrder::Big,
                        payload_length: 2,
                        layout_complete: true,
                        e2e: None,
                    },
                ],
                methods: vec![],
            }],
        }
    }

    fn someip_msg(service: u16, method: u16, payload: &[u8]) -> Vec<u8> {
        let mut m = Vec::new();
        m.extend_from_slice(&service.to_be_bytes());
        m.extend_from_slice(&method.to_be_bytes());
        m.extend_from_slice(&(8 + payload.len() as u32).to_be_bytes());
        m.extend_from_slice(&[0, 0, 0, 1, 1, 1, 2, 0]);
        m.extend_from_slice(payload);
        m
    }

    fn push(ring: &mut FrameRing, idx: u64, t_s: f64, udp_payload: Vec<u8>) {
        let mut wire = vec![0u8; 42];
        wire.extend_from_slice(&udp_payload);
        let frame = GenFrame {
            idx,
            t_s,
            dir: crate::codes::DIR_UNKNOWN,
            src_ep: 0,
            proto: crate::codes::PROTO_SOMEIP,
            svc: 0,
            method: 0,
            msg_type: 0,
            session: -1,
            wire_len: wire.len() as u32,
            snap: [0; crate::frame::SNAP_LEN],
            src_ip: 0,
            dst_ip: 0,
            src_mac: 0,
            vlan: -1,
            payload_off: 42,
        };
        ring.push(frame, wire);
    }

    fn key(event: u16, signal: &str) -> SignalKey {
        SignalKey {
            service: 0x1104,
            event,
            signal: signal.into(),
        }
    }

    #[test]
    fn decodes_requested_signals_columnar_gr_009() {
        // GR-009
        let mut ring = FrameRing::default();
        push(
            &mut ring,
            0,
            0.5,
            someip_msg(0x1104, 0x8001, &[0, 100, 0xff, 0x9c]),
        );
        push(&mut ring, 1, 0.6, someip_msg(0x1104, 0x8002, &[0, 7]));
        push(&mut ring, 2, 0.7, someip_msg(0x1105, 0x8001, &[0, 1, 0, 1]));
        let q = SignalQuery {
            keys: vec![
                key(0x8001, "speed"),
                key(0x8001, "yaw"),
                key(0x8002, "angle"),
            ],
            after: None,
            generation: None,
        };
        let b = scan(&ring, &q, Some(&catalog()));
        assert_eq!(b.t, vec![0.5, 0.6]);
        assert_eq!(b.values[0], vec![Some(10.0), None]);
        assert_eq!(b.values[1], vec![Some(-1.0), None]);
        assert_eq!(b.values[2], vec![None, Some(7.0)]);
        assert_eq!(b.next, Some(2));
        assert!(!b.reset && !b.more && b.unknown.is_empty());
    }

    #[test]
    fn incremental_cursor_and_session_reset_gr_009() {
        // GR-009
        let mut ring = FrameRing::default();
        push(&mut ring, 0, 0.1, someip_msg(0x1104, 0x8002, &[0, 1]));
        let cat = catalog();
        let mut q = SignalQuery {
            keys: vec![key(0x8002, "angle"), key(0x8002, "nope")],
            after: None,
            generation: None,
        };
        let first = scan(&ring, &q, Some(&cat));
        assert_eq!(first.t, vec![0.1]);
        assert_eq!(first.unknown, vec![1]);
        push(&mut ring, 1, 0.2, someip_msg(0x1104, 0x8002, &[0, 2]));
        q.after = first.next;
        q.generation = Some(first.generation);
        let second = scan(&ring, &q, Some(&cat));
        assert_eq!(second.t, vec![0.2]);
        assert_eq!(second.values[0], vec![Some(2.0)]);
        // New session: indexes restart below the cursor.
        ring.clear();
        push(&mut ring, 0, 0.05, someip_msg(0x1104, 0x8002, &[0, 9]));
        q.after = second.next;
        q.generation = Some(second.generation);
        let third = scan(&ring, &q, Some(&cat));
        assert!(third.reset);
        assert_eq!(third.values[0], vec![Some(9.0)]);
    }

    #[test]
    fn several_messages_in_one_datagram_gr_009() {
        // GR-009
        let mut ring = FrameRing::default();
        let mut payload = someip_msg(0x1104, 0x8002, &[0, 3]);
        payload.extend(someip_msg(0x1104, 0x8002, &[0, 4]));
        push(&mut ring, 0, 1.0, payload);
        let q = SignalQuery {
            keys: vec![key(0x8002, "angle")],
            after: None,
            generation: None,
        };
        let b = scan(&ring, &q, Some(&catalog()));
        assert_eq!(b.t, vec![1.0, 1.0]);
        assert_eq!(b.values[0], vec![Some(3.0), Some(4.0)]);
    }

    #[test]
    fn no_catalog_returns_no_rows_but_advances_gr_009() {
        // GR-009
        let mut ring = FrameRing::default();
        push(&mut ring, 0, 1.0, someip_msg(0x1104, 0x8002, &[0, 3]));
        let q = SignalQuery {
            keys: vec![key(0x8002, "angle")],
            after: None,
            generation: None,
        };
        let b = scan(&ring, &q, None);
        assert!(b.t.is_empty());
        assert_eq!(b.unknown, vec![0]);
        assert_eq!(b.next, Some(0));
    }
}
