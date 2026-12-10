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

use crate::host::State;
use radeau_catalog::{Catalog, Signal};
use radeau_proto::someip;
use serde::{Deserialize, Serialize};

use crate::someip_stream::SomeIpStreams;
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
    /// GR-017: the recording the values come from, when the source is a
    /// file (opened for replay or replaying) rather than the frame ring.
    /// File mode reads the whole file, not only what the ring retains.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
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

/// Appends one row per SOME/IP message of `frame` that carries a requested
/// signal. Shared by the ring scan and the file scan so both decode alike.
fn decode_frame(
    streams: &mut SomeIpStreams,
    frame: &crate::frame::GenFrame,
    wire: &[u8],
    resolved: &[Option<Resolved>],
    t: &mut Vec<f64>,
    values: &mut [Vec<Option<f64>>],
) {
    if SomeIpStreams::wants(frame) {
        // SP-033, SP-034: TP segments and TCP segments go through the
        // reassembly; their messages decode where they became whole.
        let ev = streams.feed(frame.idx, crate::someip_stream::t_ns(frame.t_s), wire);
        for m in &ev.messages {
            decode_message(frame.t_s, &m.header, &m.payload, resolved, t, values);
        }
        // A datagram's other, whole messages still decode below.
        if frame.proto != crate::codes::PROTO_SOMEIP
            || frame.msg_type & crate::codes::SOMEIP_TY_FLAG_TCP != 0
        {
            return;
        }
    }
    if frame.proto != crate::codes::PROTO_SOMEIP {
        return;
    }
    let Some(mut rest) = wire.get(frame.payload_off as usize..) else {
        return;
    };
    // A datagram may carry several SOME/IP messages back to back.
    while let Ok((header, payload)) = someip::parse(rest) {
        if !someip::is_tp(header.message_type) {
            decode_message(frame.t_s, &header, payload, resolved, t, values);
        }
        let size = 8usize.saturating_add(header.length as usize);
        match rest.get(size..) {
            Some(next) if !next.is_empty() => rest = next,
            _ => break,
        }
    }
}

/// One row for a message that carries a requested signal.
fn decode_message(
    t_s: f64,
    header: &someip::SomeIpHeader,
    payload: &[u8],
    resolved: &[Option<Resolved>],
    t: &mut Vec<f64>,
    values: &mut [Vec<Option<f64>>],
) {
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
            t.push(t_s);
            for c in values.iter_mut() {
                c.push(None);
            }
            t.len() - 1
        });
        values[col][at] = v.is_finite().then_some(v);
    }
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
    // SP-033, SP-034: messages in flight at the cursor are rebuilt from the
    // frames just before it, which emit nothing again.
    let mut streams = SomeIpStreams::default();
    if any {
        if let Some(a) = after {
            if let Some(at) = ring.frame_t_s(a) {
                for f in ring.lookback(a + 1, at) {
                    streams.feed(f.idx, crate::someip_stream::t_ns(f.t_s), &f.wire);
                }
            }
        }
    }
    let last = ring.visit_after(after, SCAN_LIMIT, |frame| {
        visited += 1;
        if any {
            decode_frame(
                &mut streams,
                &frame.frame,
                &frame.wire,
                &resolved,
                &mut t,
                &mut values,
            );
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
        file: None,
    }
}

// ---------------------------------------------------------------- file mode

/// Frames read from a recording per call. The file is read outside every
/// capture lock, so the batch can be larger than the ring's.
const FILE_SCAN_LIMIT: usize = 50_000;
/// File generations live far above ring generations (which count sessions
/// from 0) and stay exact as JavaScript numbers.
const FILE_GENERATION_BASE: u64 = 1 << 40;
/// The reader holds at most one record plus a header; feed it in chunks
/// well below that (a larger push is taken as a cut file).
const READ_CHUNK: usize = 64 * 1024;

/// GR-017: where the Signals view reads from. A recording opened for replay
/// (or replaying) is read from its file, start to end, so every signal of a
/// recording can be analysed whatever its length, without playing it. A
/// capture from any other source clears it and the ring is used again.
#[derive(Default)]
pub struct SignalSourceState {
    inner: std::sync::Mutex<SourceInner>,
}

#[derive(Default)]
struct SourceInner {
    file: Option<FileSource>,
    generations: u64,
}

struct FileSource {
    path: String,
    generation: u64,
    cursor: Option<FileCursor>,
}

/// A reader left where the previous call stopped, so successive calls
/// stream the file once instead of re-reading it from the start.
struct FileCursor {
    file: crate::capfile::CapFile,
    reader: radeau_pcap::PcapReader,
    /// Index of the next frame `next_record` returns.
    next_frame: u64,
    first_ts: Option<u64>,
    endpoints: crate::endpoints::EndpointTable,
    /// SP-033, SP-034: messages in flight, carried from call to call.
    streams: SomeIpStreams,
    ended: bool,
}

impl FileCursor {
    /// GR-019: any capture file the reader takes (Wireshark link types,
    /// gzip through `capfile`), not only RadEAU's own recordings.
    fn open(path: &str) -> Result<Self, String> {
        Ok(Self {
            file: crate::capfile::open(path)?,
            reader: radeau_pcap::PcapReader::new(),
            next_frame: 0,
            first_ts: None,
            endpoints: crate::endpoints::EndpointTable::default(),
            streams: SomeIpStreams::default(),
            ended: false,
        })
    }

    fn next(&mut self, path: &str) -> Result<Option<radeau_pcap::Record>, String> {
        use std::io::Read;
        let mut buf = vec![0u8; READ_CHUNK];
        loop {
            match self.reader.next_record() {
                Ok(Some(record)) => return Ok(Some(record)),
                Ok(None) => {
                    let n = self
                        .file
                        .read(&mut buf)
                        .map_err(|e| format!("read {path}: {e}"))?;
                    if n == 0 {
                        self.reader.finish();
                    } else {
                        self.reader.push(&buf[..n]);
                    }
                }
                // A cut file still yields every whole frame before the cut.
                Err(radeau_pcap::PcapError::Ended { .. }) => {
                    self.ended = true;
                    return Ok(None);
                }
                Err(e) => return Err(format!("{path}: {e}")),
            }
        }
    }
}

impl SignalSourceState {
    /// A recording becomes the source: `replay_open`, or a capture session
    /// replaying a file. Re-opening the same file keeps its generation, so
    /// the plot is not read again for nothing.
    pub fn set_file(&self, path: &str) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        if inner.file.as_ref().is_some_and(|f| f.path == path) {
            return;
        }
        inner.generations += 1;
        let generation = FILE_GENERATION_BASE + inner.generations;
        inner.file = Some(FileSource {
            path: path.to_string(),
            generation,
            cursor: None,
        });
    }

    /// DG-051: the recording that is the source, if any (the DoIP console
    /// reads the same file).
    pub fn file_path(&self) -> Option<String> {
        self.inner
            .lock()
            .ok()?
            .file
            .as_ref()
            .map(|f| f.path.clone())
    }

    /// CP-043: `path` now reads differently (a set opened alone or as one):
    /// the next `set_file` reads it again.
    pub fn forget_file(&self, path: &str) {
        if let Ok(mut inner) = self.inner.lock() {
            if inner.file.as_ref().is_some_and(|f| f.path == path) {
                inner.file = None;
            }
        }
    }

    /// Any other capture source: back to the frame ring.
    pub fn clear_file(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.file = None;
        }
    }

    /// `None` when no recording is the source (use the ring).
    pub(crate) fn scan_file(
        &self,
        query: &SignalQuery,
        catalog: Option<&Catalog>,
    ) -> Option<Result<SignalBatch, String>> {
        let mut inner = self.inner.lock().ok()?;
        let source = inner.file.as_mut()?;
        Some(scan_file(source, query, catalog))
    }
}

fn scan_file(
    source: &mut FileSource,
    query: &SignalQuery,
    catalog: Option<&Catalog>,
) -> Result<SignalBatch, String> {
    let keys = &query.keys[..query.keys.len().min(MAX_KEYS)];
    let (resolved, unknown) = resolve(keys, catalog);
    let generation = source.generation;
    let reset = query.generation.is_some_and(|g| g != generation);
    let after = if reset { None } else { query.after };
    let start = after.map_or(0, |a| a + 1);
    // Continue the open reader when the caller asks for the frame after the
    // last one returned; anything else (a new plot, a reset) reads again.
    if source.cursor.as_ref().map(|c| c.next_frame) != Some(start) {
        let mut cursor = FileCursor::open(&source.path)?;
        while cursor.next_frame < start {
            let Some(record) = cursor.next(&source.path)? else {
                break;
            };
            let first = *cursor.first_ts.get_or_insert(record.ts_ns);
            // Messages in flight at `start` need the frames before it.
            if start - cursor.next_frame <= crate::someip_stream::LOOKBACK_FRAMES as u64 {
                cursor.streams.feed(
                    cursor.next_frame,
                    record.ts_ns.saturating_sub(first),
                    &record.wire,
                );
            }
            cursor.next_frame += 1;
        }
        source.cursor = Some(cursor);
    }
    let cursor = source.cursor.as_mut().expect("set above");
    let mut t = Vec::new();
    let mut values: Vec<Vec<Option<f64>>> = vec![Vec::new(); keys.len()];
    let any = resolved.iter().any(Option::is_some);
    let mut visited = 0usize;
    let mut last = None;
    while visited < FILE_SCAN_LIMIT {
        let Some(record) = cursor.next(&source.path)? else {
            break;
        };
        let idx = cursor.next_frame;
        cursor.next_frame += 1;
        visited += 1;
        last = Some(idx);
        if !any {
            continue;
        }
        // Same time base as a replay session: seconds since the first frame.
        let first = *cursor.first_ts.get_or_insert(record.ts_ns);
        let t_s = record.ts_ns.saturating_sub(first) as f64 / 1_000_000_000.0;
        let frame = crate::classify::classify_captured(
            &record.wire,
            record.orig_len,
            idx,
            t_s,
            record.dir,
            &mut cursor.endpoints,
        );
        decode_frame(
            &mut cursor.streams,
            &frame,
            &record.wire,
            &resolved,
            &mut t,
            &mut values,
        );
    }
    Ok(SignalBatch {
        t,
        values,
        next: last.or(after),
        generation,
        reset,
        more: visited == FILE_SCAN_LIMIT && !cursor.ended,
        unknown,
        file: Some(source.path.clone()),
    })
}

/// GR-009 / GR-017: decoded values of catalog signals, from the recording
/// when one is the source, else from the frame ring.
pub(crate) fn samples(
    capture: &CaptureState,
    catalog: &CatalogState,
    source: &SignalSourceState,
    query: &SignalQuery,
) -> Result<SignalBatch, String> {
    catalog.with_active(|active| match source.scan_file(query, active) {
        Some(batch) => batch,
        None => capture.with_frame_ring(|ring| scan(ring, query, active)),
    })
}

pub async fn signal_samples(
    capture: State<'_, CaptureState>,
    catalog: State<'_, CatalogState>,
    source: State<'_, SignalSourceState>,
    query: SignalQuery,
) -> Result<SignalBatch, String> {
    samples(&capture, &catalog, &source, &query)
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
            bits: None,
            steps: Vec::new(),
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
            rc: -1,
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

    /// Ethernet + IPv4 + UDP (port 30501) around `udp_payload`.
    fn udp_frame(udp_payload: &[u8]) -> Vec<u8> {
        let mut f = vec![2, 0, 0, 0, 0, 1, 2, 0, 0, 0, 0, 2, 0x08, 0x00];
        let total = 20 + 8 + udp_payload.len();
        f.extend_from_slice(&[
            0x45,
            0,
            (total >> 8) as u8,
            total as u8,
            0,
            1,
            0,
            0,
            64,
            17,
            0,
            0,
        ]);
        f.extend_from_slice(&[10, 0, 0, 1, 10, 0, 0, 2]);
        let udp_len = 8 + udp_payload.len();
        f.extend_from_slice(&30501u16.to_be_bytes());
        f.extend_from_slice(&30501u16.to_be_bytes());
        f.extend_from_slice(&[(udp_len >> 8) as u8, udp_len as u8, 0, 0]);
        f.extend_from_slice(udp_payload);
        f
    }

    /// `n` frames, 1 ms apart from t = 5 s, carrying angle = i mod 1000.
    fn recording(name: &str, n: u64) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "radeau-signals-{name}-{}.pcapng",
            std::process::id()
        ));
        let mut w = radeau_pcap::PcapngWriter::new(Vec::new()).unwrap();
        for i in 0..n {
            let angle = ((i % 1000) as u16).to_be_bytes();
            let frame = udp_frame(&someip_msg(0x1104, 0x8002, &angle));
            w.write_record(5_000_000_000 + i * 1_000_000, radeau_pcap::DIR_RX, &frame)
                .unwrap();
        }
        std::fs::write(&path, w.into_inner()).unwrap();
        path
    }

    fn read_all(state: &SignalSourceState, cat: &Catalog) -> (Vec<f64>, Vec<Option<f64>>, u32) {
        let mut q = SignalQuery {
            keys: vec![key(0x8002, "angle")],
            after: None,
            generation: None,
        };
        let (mut t, mut v, mut pages) = (Vec::new(), Vec::new(), 0);
        loop {
            let b = state.scan_file(&q, Some(cat)).unwrap().unwrap();
            pages += 1;
            t.extend(b.t);
            v.extend(b.values[0].iter().copied());
            q.after = b.next;
            q.generation = Some(b.generation);
            if !b.more {
                return (t, v, pages);
            }
        }
    }

    #[test]
    fn whole_recording_is_read_from_its_file_gr_017() {
        // GR-017: more frames than the ring retains, all of them plotted,
        // without playing the file; time from the first frame.
        let n = crate::dissect::FRAME_RING_CAP as u64 + 4_465;
        let path = recording("whole", n);
        let state = SignalSourceState::default();
        let cat = catalog();
        assert!(state
            .scan_file(
                &SignalQuery {
                    keys: vec![],
                    after: None,
                    generation: None
                },
                Some(&cat)
            )
            .is_none());
        state.set_file(path.to_str().unwrap());
        let (t, v, pages) = read_all(&state, &cat);
        assert_eq!(t.len() as u64, n);
        assert_eq!(pages, 2);
        assert_eq!(t[0], 0.0);
        assert!((t[t.len() - 1] - (n - 1) as f64 / 1000.0).abs() < 1e-9);
        assert_eq!(v[1234], Some(234.0));
        assert_eq!(v[v.len() - 1], Some(((n - 1) % 1000) as f64));

        // Polling at the end returns nothing new and stays on the file.
        let q = SignalQuery {
            keys: vec![key(0x8002, "angle")],
            after: Some(n - 1),
            generation: Some(FILE_GENERATION_BASE + 1),
        };
        let b = state.scan_file(&q, Some(&cat)).unwrap().unwrap();
        assert!(b.t.is_empty() && !b.more && !b.reset);
        assert_eq!(b.file.as_deref(), path.to_str());

        // Opening it again keeps the plot; another file resets it.
        state.set_file(path.to_str().unwrap());
        let b = state.scan_file(&q, Some(&cat)).unwrap().unwrap();
        assert!(!b.reset);
        let other = recording("other", 10);
        state.set_file(other.to_str().unwrap());
        let b = state.scan_file(&q, Some(&cat)).unwrap().unwrap();
        assert!(b.reset);
        assert_eq!(b.t.len(), 10);

        // A live source goes back to the ring.
        state.clear_file();
        assert!(state.scan_file(&q, Some(&cat)).is_none());
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(other);
    }

    #[test]
    fn file_cursor_resumes_from_any_frame_gr_017() {
        // GR-017: a caller restarting mid-file (another key set) gets the
        // frames after its cursor, read again from the file.
        let path = recording("resume", 100);
        let state = SignalSourceState::default();
        state.set_file(path.to_str().unwrap());
        let q = SignalQuery {
            keys: vec![key(0x8002, "angle")],
            after: Some(89),
            generation: Some(FILE_GENERATION_BASE + 1),
        };
        let b = state.scan_file(&q, Some(&catalog())).unwrap().unwrap();
        assert_eq!(b.values[0].len(), 10);
        assert_eq!(b.values[0][0], Some(90.0));
        assert!((b.t[0] - 0.090).abs() < 1e-9);
        assert_eq!(b.next, Some(99));
        let _ = std::fs::remove_file(path);
    }

    /// Every sample of VehicleSpeed (VehicleDynamics → DynamicsState) in a file.
    fn vehicle_speed(path: &str, cat: &Catalog) -> (Vec<f64>, Vec<Option<f64>>) {
        let (service, event) = cat
            .services
            .iter()
            .find_map(|s| {
                s.events
                    .iter()
                    .find(|e| e.signals.iter().any(|g| g.name == "VehicleSpeed"))
                    .map(|e| (s.service_id, e.event_id))
            })
            .expect("VehicleSpeed in the catalog");
        let state = SignalSourceState::default();
        state.set_file(path);
        let mut q = SignalQuery {
            keys: vec![SignalKey {
                service,
                event,
                signal: "VehicleSpeed".into(),
            }],
            after: None,
            generation: None,
        };
        let (mut t, mut v) = (Vec::new(), Vec::new());
        loop {
            let b = state.scan_file(&q, Some(cat)).unwrap().unwrap();
            t.extend(b.t);
            v.extend(b.values[0].iter().copied());
            q.after = b.next;
            q.generation = Some(b.generation);
            if !b.more {
                return (t, v);
            }
        }
    }

    #[test]
    fn cp_043_a_rotated_set_plots_as_the_unrotated_recording() {
        // CP-043: the Signals whole-file read of any part of a 3-part set
        // gives the samples of the same frames recorded unrotated.
        let (cat, _) =
            radeau_catalog::from_arxml(include_str!("../../../catalog/sensor-fusion.arxml"))
                .unwrap();
        let (whole, parts) = crate::capfile::test_rotated_recording();
        let want = vehicle_speed(whole.to_str().unwrap(), &cat);
        assert!(want.0.len() > 1_000, "{}", want.0.len());
        for part in parts {
            assert_eq!(vehicle_speed(part.to_str().unwrap(), &cat), want);
        }
    }

    #[test]
    fn gr_019_wireshark_files_plot_the_same_samples_without_playing() {
        // GR-019: a Wireshark capture opened and not played shows its
        // signals; each link type gives the samples of the Ethernet original.
        let (cat, _) =
            radeau_catalog::from_arxml(include_str!("../../../catalog/sensor-fusion.arxml"))
                .unwrap();
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/pcap/wireshark");
        let path = |name: &str| dir.join(name).to_str().unwrap().to_string();
        let (_, eth) = vehicle_speed(&path("eth-veth.pcapng"), &cat);
        let eth: Vec<f64> = eth.into_iter().flatten().collect();
        assert!(eth.len() > 20, "{}", eth.len());
        for name in [
            "any-sll2.pcapng",
            "any-sll.pcap",
            "any-sll2.pcapng.gz",
            "eth-veth-ns.pcap",
            "vlan10.pcapng",
            "tun-rawip.pcapng",
        ] {
            let (t, v) = vehicle_speed(&path(name), &cat);
            let v: Vec<f64> = v.into_iter().flatten().collect();
            assert_eq!(v, eth, "{name}");
            assert!(t.windows(2).all(|w| w[0] <= w[1]), "{name}");
        }
    }

    #[test]
    fn vector_elements_and_members_behind_them_sample_per_message_sp_035() {
        // SP-035 through signal_samples: the synthetic extract's Tracks
        // vector (2 then 0 elements) shifts Tail per message; an element a
        // message does not carry is a gap, not a stale or partial value.
        let xml = include_str!("../../../fixtures/arxml/adaptive-variable-size.arxml");
        let (cat, _) = radeau_catalog::from_arxml(xml).unwrap();
        let hex = |s: &str| -> Vec<u8> {
            let s: String = s.split_whitespace().collect();
            (0..s.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
                .collect()
        };
        let two = hex("0007 001C 000A 0064 FF38 07 EFBBBF 636172 00 \
             000B 012C 0032 07 EFBBBF 706564 00 05 09 EFBBBF 66726F6E74 00 0000 DEADBEEF");
        let none = hex("0008 0000 05 09 EFBBBF 66726F6E74 00 0000 00000010");
        let mut ring = FrameRing::default();
        push(&mut ring, 0, 0.1, someip_msg(0x5A01, 0x8001, &two));
        push(&mut ring, 1, 0.2, someip_msg(0x5A01, 0x8001, &none));
        let k = |signal: &str| SignalKey {
            service: 0x5A01,
            event: 0x8001,
            signal: signal.into(),
        };
        let q = SignalQuery {
            keys: vec![k("Tracks[1].Pos.X"), k("Tail"), k("Spare[63]")],
            after: None,
            generation: None,
        };
        let b = scan(&ring, &q, Some(&cat));
        assert!(b.unknown.is_empty(), "{:?}", b.unknown);
        assert_eq!(b.t, vec![0.1, 0.2]);
        assert_eq!(b.values[0], vec![Some(3.0), None]);
        assert_eq!(b.values[1], vec![Some(3_735_928_559.0), Some(16.0)]);
        assert_eq!(b.values[2], vec![None, None]);
    }
}
