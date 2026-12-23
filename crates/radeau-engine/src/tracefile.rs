//! Trace file mode (SRS_trace_view §3, TR-025, TR-026, AU-029): an opened
//! capture file listed whole, frames numbered from 1 as Wireshark numbers
//! them, read page by page from the file through the replay seek index (a
//! checkpoint every 256 frames), never through the 65,536-frame ring.
use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::capture::FrameBatch;
use crate::classify::classify_bus;
use crate::codes::*;
use crate::endpoints::{EndpointDto, EndpointTable};
use crate::frame::GenFrame;
use crate::host::Engine;
use crate::replay::{ReplayIndex, ReplayState, CHECKPOINT_FRAMES};

const READ_CHUNK: usize = 64 * 1024;
pub const MAX_PAGE: u32 = 1_000;
const EVENT_FILTER_PROGRESS: &str = "tracefile:filter";

/// The Trace's column filters (traceFilter.ts `TraceFilter`), run in the
/// core over the whole file. `None` = column not filtered; an empty list
/// matches nothing.
#[derive(Deserialize, Serialize, Default, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileFilter {
    pub services: Option<Vec<String>>,
    pub names: Option<Vec<String>>,
    /// Protocol classes; CAN FD rows are `CAN_FD_FILTER_ID`.
    pub protocols: Option<Vec<u16>>,
    pub dirs: Option<Vec<String>>,
    /// TR-027: the display filter expression, ANDed with the columns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expr: Option<String>,
}

impl FileFilter {
    fn is_empty(&self) -> bool {
        self.services.is_none()
            && self.names.is_none()
            && self.protocols.is_none()
            && self.dirs.is_none()
            && self.expr.as_deref().is_none_or(|e| e.trim().is_empty())
    }

    /// TR-027: the expression, parsed; a bad one names its position.
    fn compiled(&self) -> Result<Option<crate::filter_expr::FilterExpr>, String> {
        self.expr
            .as_deref()
            .filter(|e| !e.trim().is_empty())
            .map(crate::filter_expr::parse)
            .transpose()
            .map_err(|e| format!("filter: {e}"))
    }

    fn matches(&self, f: &GenFrame) -> bool {
        let has = |list: &Option<Vec<String>>, key: &str| {
            list.as_ref().is_none_or(|l| l.iter().any(|k| k == key))
        };
        self.protocols
            .as_ref()
            .is_none_or(|p| p.contains(&protocol_filter_id(f)))
            && has(&self.dirs, crate::rows::dir_label(f.dir))
            && has(&self.services, &service_filter_id(f))
            && has(&self.names, &name_filter_id(f))
    }
}

/// TR-027: the expression over a file frame; Name and Type are the core's
/// row texts (`trace_query` rows), read only when the expression uses them.
fn expr_matches(
    expr: Option<&crate::filter_expr::FilterExpr>,
    f: &GenFrame,
    catalog: Option<&radeau_catalog::Catalog>,
) -> bool {
    let Some(expr) = expr else {
        return true;
    };
    if expr.uses_text() {
        let row = crate::rows::frame_row_named(f, catalog);
        expr.matches(
            f,
            &crate::filter_expr::RowText {
                name: &row.name,
                info: &row.r#type,
            },
        )
    } else {
        expr.matches(f, &crate::filter_expr::RowText { name: "", info: "" })
    }
}

/// traceFilter.ts `nameFilterId`: the Name column's filter key.
/// traceFilter.ts `CAN_FD_FILTER_ID`.
const CAN_FD_FILTER_ID: u16 = 256 + PROTO_CAN as u16;

fn protocol_filter_id(f: &GenFrame) -> u16 {
    if f.proto == PROTO_CAN && f.msg_type & CAN_TY_FLAG_FD != 0 {
        CAN_FD_FILTER_ID
    } else {
        u16::from(f.proto)
    }
}

/// TR-008: the Service / ID filter's key, `--` for the classes whose column
/// shows `--` (`serviceMethodId` in traceFilter.ts does the same).
pub(crate) fn service_filter_id(f: &GenFrame) -> String {
    let none = match f.proto {
        PROTO_GPTP | PROTO_ARP | PROTO_ICMP | PROTO_IPV6 | PROTO_IPV4_OTHER | PROTO_OTHER
        | PROTO_MALFORMED | PROTO_ICMPV6 | PROTO_IGMP | PROTO_PTP | PROTO_LLDP | PROTO_AVTP
        | PROTO_MACSEC | PROTO_EAPOL => true,
        PROTO_DOIP => !matches!(
            f.msg_type,
            DOIP_TY_DIAG | DOIP_TY_DIAG_ACK | DOIP_TY_DIAG_NACK
        ),
        _ => false,
    };
    if none {
        "--".into()
    } else {
        format!("{}:{}", f.svc, f.method)
    }
}

pub(crate) fn name_filter_id(f: &GenFrame) -> String {
    match f.proto {
        PROTO_DOIP => format!("doip:{}", f.msg_type),
        PROTO_DNS | PROTO_HTTP | PROTO_TLS => format!("{}:{}:{}", f.proto, f.msg_type, f.session),
        PROTO_ICMPV6 | PROTO_IGMP | PROTO_DHCP | PROTO_NTP | PROTO_SSDP | PROTO_PTP
        | PROTO_LLDP | PROTO_AVTP | PROTO_MACSEC | PROTO_EAPOL | PROTO_SSH | PROTO_SCTP
        | PROTO_TFTP | PROTO_SNMP => format!("{}:{}", f.proto, f.msg_type),
        _ => format!("{}:{}", f.svc, f.method),
    }
}

struct FilterCache {
    path: String,
    frames: u64,
    filter: FileFilter,
    /// 0-based frame numbers that match, ascending (4 bytes a match).
    matches: Arc<Vec<u32>>,
}

#[derive(Default)]
pub struct TraceFileState {
    filter: Mutex<Option<FilterCache>>,
}

/// One frame read from the file.
pub(crate) struct FileFrame {
    /// 0-based frame number.
    pub n: u64,
    pub record: radeau_pcap::Record,
}

/// Sequential reader over a file that repositions through the checkpoints
/// whenever the next wanted frame is behind it or more than one checkpoint
/// gap ahead.
pub(crate) struct FileCursor<'a> {
    path: &'a str,
    index: &'a ReplayIndex,
    file: Option<crate::capfile::CapFile>,
    reader: radeau_pcap::PcapReader,
    next: u64,
    scratch: Vec<u8>,
    eof: bool,
}

impl<'a> FileCursor<'a> {
    pub(crate) fn channels(&self) -> Vec<crate::capture::ChannelDto> {
        crate::capture::channel_dtos(crate::channel::channel_list(&self.reader))
    }

    pub(crate) fn new(path: &'a str, index: &'a ReplayIndex) -> Self {
        Self {
            path,
            index,
            file: None,
            reader: radeau_pcap::PcapReader::new(),
            next: 0,
            scratch: vec![0; READ_CHUNK],
            eof: false,
        }
    }

    fn reposition(&mut self, n: u64) -> Result<(), String> {
        let at = (n / CHECKPOINT_FRAMES) as usize;
        let checkpoint = self.index.checkpoints.get(at);
        let (file, reader) = crate::replay::reader_at(self.path, checkpoint)?;
        self.file = Some(file);
        self.reader = reader;
        self.next = checkpoint.map_or(0, |cp| cp.frame);
        self.eof = false;
        Ok(())
    }

    /// The next frame in file order, `None` at the end.
    pub(crate) fn next_frame(&mut self) -> Result<Option<FileFrame>, String> {
        if self.file.is_none() {
            self.reposition(self.next)?;
        }
        loop {
            match self.reader.next_record() {
                Ok(Some(record)) => {
                    let n = self.next;
                    self.next += 1;
                    return Ok(Some(FileFrame { n, record }));
                }
                Ok(None) if self.eof => return Ok(None),
                Ok(None) => {
                    let file = self.file.as_mut().expect("positioned");
                    let count = file
                        .read(&mut self.scratch)
                        .map_err(|e| format!("read {}: {e}", self.path))?;
                    if count == 0 {
                        self.reader.finish();
                        self.eof = true;
                    } else {
                        self.reader.push(&self.scratch[..count]);
                    }
                }
                Err(radeau_pcap::PcapError::Ended { .. }) => return Ok(None),
                Err(e) => return Err(format!("{}: {e}", self.path)),
            }
        }
    }

    /// Frame `n` (0-based), reading forward when it is close ahead.
    pub(crate) fn frame(&mut self, n: u64) -> Result<Option<FileFrame>, String> {
        let close = self.file.is_some() && n >= self.next && n - self.next < CHECKPOINT_FRAMES;
        if !close {
            self.reposition(n)?;
        }
        while let Some(frame) = self.next_frame()? {
            if frame.n == n {
                return Ok(Some(frame));
            }
        }
        Ok(None)
    }
}

fn t_s(index: &ReplayIndex, ts_ns: u64) -> f64 {
    ts_ns.saturating_sub(index.info.first_ts_ns) as f64 / 1_000_000_000.0
}

/// Classifies a file frame; its row index is the 1-based frame number.
pub(crate) fn classify(
    index: &ReplayIndex,
    frame: &FileFrame,
    endpoints: &mut EndpointTable,
) -> GenFrame {
    classify_bus(
        crate::frame::Bus::of_record(&frame.record),
        &frame.record.wire,
        frame.record.orig_len,
        frame.n + 1,
        t_s(index, frame.record.ts_ns),
        frame.record.dir,
        endpoints,
    )
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FilePageQuery {
    pub path: String,
    /// First row (0-based position in the listed, possibly filtered, rows).
    pub start: u64,
    pub count: u32,
    pub filter: Option<FileFilter>,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FilePage {
    pub path: String,
    /// Frames in the file.
    pub frames: u64,
    /// Rows listed: `frames`, or the matches of the filter.
    pub total: u64,
    pub start: u64,
    /// Same columns as the live `frames:batch`; `i` is the frame number from 1.
    pub(crate) batch: FrameBatch,
    /// The endpoint table of this page (the batch's `s` column indexes it).
    pub endpoints: Vec<EndpointDto>,
    /// CN-010: names of the CAN channels read for this page.
    pub channels: Vec<crate::capture::ChannelDto>,
    pub first_ts_ns: u64,
}

impl TraceFileState {
    /// The matches of `filter` over the whole file, computed once per
    /// (file, filter) and kept for paging.
    fn matches(
        &self,
        path: &str,
        index: &ReplayIndex,
        filter: &FileFilter,
        app: Option<&Engine>,
    ) -> Result<Arc<Vec<u32>>, String> {
        if let Some(cache) = self
            .filter
            .lock()
            .map_err(|_| "file filter poisoned")?
            .as_ref()
        {
            if cache.path == path && cache.filter == *filter && cache.frames == index.info.frames {
                return Ok(Arc::clone(&cache.matches));
            }
        }
        let expr = filter.compiled()?;
        let mut cursor = FileCursor::new(path, index);
        let mut endpoints = EndpointTable::default();
        let mut matches = Vec::new();
        let total = index.info.frames;
        let mut last_progress = Instant::now();
        while let Some(frame) = cursor.next_frame()? {
            if endpoints.len() > 200 {
                endpoints = EndpointTable::default();
            }
            let classified = classify(index, &frame, &mut endpoints);
            let named = app.map(|app| app.state::<crate::catalog::CatalogState>());
            // SP-040: a packet matches when any of its messages does.
            let passes = std::iter::once(classified.clone())
                .chain(classified.siblings())
                .any(|message| {
                    filter.matches(&message)
                        && match &named {
                            Some(catalog) => {
                                catalog.with_active(|c| expr_matches(expr.as_ref(), &message, c))
                            }
                            None => expr_matches(expr.as_ref(), &message, None),
                        }
                });
            if passes {
                matches.push(frame.n as u32);
            }
            if let Some(app) = app {
                if last_progress.elapsed() >= Duration::from_millis(250) {
                    let _ = app.emit(
                        EVENT_FILTER_PROGRESS,
                        serde_json::json!({ "path": path, "done": frame.n + 1, "total": total }),
                    );
                    last_progress = Instant::now();
                }
            }
        }
        let matches = Arc::new(matches);
        *self.filter.lock().map_err(|_| "file filter poisoned")? = Some(FilterCache {
            path: path.to_string(),
            frames: index.info.frames,
            filter: filter.clone(),
            matches: Arc::clone(&matches),
        });
        Ok(matches)
    }
}

/// TR-025: one page of rows of an opened file.
pub fn trace_file_page(
    replay: &ReplayState,
    files: &TraceFileState,
    app: Option<&Engine>,
    q: &FilePageQuery,
) -> Result<FilePage, String> {
    if !(1..=MAX_PAGE).contains(&q.count) {
        return Err(format!("count must be 1..={MAX_PAGE}"));
    }
    let index = replay.index_for(&q.path)?;
    let filter = q.filter.as_ref().filter(|f| !f.is_empty());
    let matches = filter
        .map(|f| files.matches(&q.path, &index, f, app))
        .transpose()?;
    let total = matches
        .as_ref()
        .map_or(index.info.frames, |m| m.len() as u64);
    let end = q.start.saturating_add(u64::from(q.count)).min(total);
    let mut batch = FrameBatch::with_capacity((end.saturating_sub(q.start)) as usize);
    let mut endpoints = EndpointTable::default();
    let mut cursor = FileCursor::new(&q.path, &index);
    for row in q.start..end {
        let n = matches.as_ref().map_or(row, |m| u64::from(m[row as usize]));
        let Some(frame) = cursor.frame(n)? else {
            break;
        };
        batch.push(&classify(&index, &frame, &mut endpoints));
    }
    Ok(FilePage {
        path: q.path.clone(),
        frames: index.info.frames,
        total,
        start: q.start,
        batch,
        endpoints: endpoints.to_dtos(),
        channels: cursor.channels(),
        first_ts_ns: index.info.first_ts_ns,
    })
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileDistinctQuery {
    pub path: String,
    /// `service`, `name`, `protocol` or `dir` (traceFilter.ts columns).
    pub column: String,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FileDistinct {
    /// One frame per distinct value, in first-seen order.
    pub(crate) batch: FrameBatch,
    pub counts: Vec<u64>,
    pub endpoints: Vec<EndpointDto>,
    pub channels: Vec<crate::capture::ChannelDto>,
}

/// The filter popover's options over the whole file.
pub fn trace_file_distinct(
    replay: &ReplayState,
    q: &FileDistinctQuery,
) -> Result<FileDistinct, String> {
    let key: fn(&GenFrame) -> String = match q.column.as_str() {
        "service" => service_filter_id,
        "name" => name_filter_id,
        "protocol" => |f| protocol_filter_id(f).to_string(),
        "dir" => |f| crate::rows::dir_label(f.dir).to_string(),
        other => return Err(format!("unknown column {other}")),
    };
    let index = replay.index_for(&q.path)?;
    let mut cursor = FileCursor::new(&q.path, &index);
    let mut endpoints = EndpointTable::default();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut batch = FrameBatch::with_capacity(64);
    let mut counts = Vec::new();
    let mut scratch = EndpointTable::default();
    while let Some(frame) = cursor.next_frame()? {
        let classified = classify(&index, &frame, &mut scratch);
        if scratch.len() > 200 {
            scratch = EndpointTable::default();
        }
        // SP-040: each message of a packet offers its own value.
        let messages = std::iter::once(classified.clone()).chain(classified.siblings());
        for (place, message) in messages.enumerate() {
            let k = key(&message);
            if let Some(&at) = seen.get(&k) {
                counts[at] += 1;
                continue;
            }
            if seen.len() >= 2_000 {
                continue;
            }
            seen.insert(k, counts.len());
            counts.push(1);
            // Re-classified with the page table so `s` indexes `endpoints`.
            let mut again = classify(&index, &frame, &mut endpoints);
            if place > 0 {
                let sibling = again.siblings().nth(place - 1);
                again = sibling.unwrap_or(again);
            }
            again.more = None;
            batch.push(&again);
        }
    }
    Ok(FileDistinct {
        batch,
        counts,
        endpoints: endpoints.to_dtos(),
        channels: cursor.channels(),
    })
}

/// Frames a file frame's detail replays before it (SP-033, SP-034).
const FILE_LOOKBACK_FRAMES: u64 = 4096;

/// TR-025: the detail of frame `frame` (from 1) of a file: the ring's
/// dissection, plus a first layer naming the capture's link type when the
/// Ethernet header was synthesised (CP-038) and the frame comment (CP-039).
pub fn trace_file_frame(
    replay: &ReplayState,
    path: &str,
    frame: u64,
    catalog: Option<&radeau_catalog::Catalog>,
) -> Result<crate::dissect::FrameDetail, String> {
    if frame == 0 {
        return Err("frames are numbered from 1".into());
    }
    let index = replay.index_for(path)?;
    let mut cursor = FileCursor::new(path, &index);
    let read = cursor.frame(frame - 1)?.ok_or_else(|| {
        format!(
            "frame {frame} is past the end of the file ({} frames)",
            index.info.frames
        )
    })?;
    let record = &read.record;
    let mut detail = crate::dissect::dissect_bus(
        crate::frame::Bus::of_record(record),
        frame,
        t_s(&index, record.ts_ns),
        &record.wire,
        record.orig_len as usize,
        catalog,
    );
    let classified = classify(&index, &read, &mut EndpointTable::default());
    if crate::someip_stream::SomeIpStreams::wants(&classified) {
        // SP-033, SP-034: replay the frames before it (bounded) so the
        // detail shows the message this frame completes or continues.
        let first = (frame - 1).saturating_sub(FILE_LOOKBACK_FRAMES);
        let from_ns = record.ts_ns.saturating_sub(2_000_000_000);
        let mut prior = Vec::new();
        if first < frame - 1 {
            let mut back = FileCursor::new(path, &index);
            if let Some(f) = back.frame(first)? {
                let mut next = Some(f);
                while let Some(f) = next.take() {
                    if f.n + 1 >= frame {
                        break;
                    }
                    if f.record.ts_ns >= from_ns {
                        prior.push((f.n + 1, t_s(&index, f.record.ts_ns), f.record.wire));
                    }
                    next = back.next_frame()?;
                }
            }
        }
        crate::someip_stream::annotate(
            &mut detail,
            prior.iter().map(|(n, t, w)| (*n, *t, w.as_slice())),
            &record.wire,
            catalog,
        );
    }
    let mut extra = Vec::new();
    // A CAN record is shown as it is: nothing was added in front of it.
    if record.link_type != radeau_pcap::LINKTYPE_ETHERNET
        && record.link_type != radeau_pcap::LINKTYPE_SOCKETCAN
    {
        extra.push(crate::dissect::FrameLayer {
            protocol: "Link".into(),
            summary: format!(
                "{} · Ethernet header synthesised",
                radeau_pcap::link_name(record.link_type)
            ),
            fields: vec![crate::dissect::FrameField {
                name: "Link type".into(),
                value: record.link_type.to_string(),
                offset: 0,
                len: 0,
            }],
        });
    }
    if let Some(comment) = &record.comment {
        extra.push(crate::dissect::FrameLayer {
            protocol: "Comment".into(),
            summary: comment.clone(),
            fields: Vec::new(),
        });
    }
    detail.layers.splice(0..0, extra);
    Ok(detail)
}

/// Desktop commands: file reads run off the main thread.
pub async fn trace_file_page_cmd(app: Engine, query: FilePageQuery) -> Result<FilePage, String> {
    crate::host::spawn_blocking(move || {
        trace_file_page(
            app.state::<ReplayState>().inner(),
            app.state::<TraceFileState>().inner(),
            Some(&app),
            &query,
        )
    })
    .await?
}

pub async fn trace_file_distinct_cmd(
    app: Engine,
    query: FileDistinctQuery,
) -> Result<FileDistinct, String> {
    crate::host::spawn_blocking(move || {
        trace_file_distinct(app.state::<ReplayState>().inner(), &query)
    })
    .await?
}

pub async fn trace_file_frame_cmd(
    app: Engine,
    path: String,
    frame: u64,
) -> Result<crate::dissect::FrameDetail, String> {
    crate::host::spawn_blocking(move || {
        app.state::<crate::catalog::CatalogState>()
            .with_active(|catalog| {
                trace_file_frame(app.state::<ReplayState>().inner(), &path, frame, catalog)
            })
    })
    .await?
}

/// AU-029: `trace_query` over a file: the same rows and filters as over the
/// ring, `idx` the frame number from 1, `ring` the file's span.
pub fn trace_query_file(
    replay: &ReplayState,
    path: &str,
    q: &crate::rows::TraceQuery,
    catalog: Option<&radeau_catalog::Catalog>,
) -> Result<crate::rows::TraceQueryResult, String> {
    let limit = q.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err("limit must be 1..=500".into());
    }
    let index = replay.index_for(path)?;
    let filters = crate::rows::QueryFilters::new(q)?;
    let mut cursor = FileCursor::new(path, &index);
    if let Some(after) = q.after_idx.filter(|a| *a > 0) {
        if cursor.frame(after - 1)?.is_none() {
            cursor = FileCursor::new(path, &index);
        }
    }
    let mut endpoints = EndpointTable::default();
    let (mut rows, mut total, mut next_idx) = (Vec::new(), 0u64, None);
    while let Some(frame) = cursor.next_frame()? {
        if endpoints.len() > 200 {
            endpoints = EndpointTable::default();
        }
        let classified = classify(&index, &frame, &mut endpoints);
        let mut row = crate::rows::frame_row_named(&classified, catalog);
        if !filters.matches(&row, &classified, q) {
            continue;
        }
        total += 1;
        if rows.len() < limit as usize {
            row.utc = Some(crate::rows::utc_string(frame.record.ts_ns));
            rows.push(row);
        } else if next_idx.is_none() {
            next_idx = rows.last().map(|r: &crate::rows::FrameRow| r.idx);
        }
    }
    let info = &index.info;
    Ok(crate::rows::TraceQueryResult {
        rows,
        total,
        next_idx,
        ring: crate::rows::RingSpan {
            first_idx: (info.frames > 0).then_some(1),
            last_idx: (info.frames > 0).then_some(info.frames),
            frames: info.frames,
            first_t_ns: (info.frames > 0).then_some(0),
            last_t_ns: (info.frames > 0).then_some(info.duration_ns),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_without_a_service_share_one_filter_key() {
        let mut frame = crate::frame::GenFrame {
            bus: Default::default(),
            idx: 0,
            t_s: 0.0,
            dir: crate::codes::DIR_RX,
            src_ep: 0,
            proto: crate::codes::PROTO_ARP,
            svc: 7,
            method: 0,
            msg_type: 0,
            session: -1,
            wire_len: 60,
            snap: [0; crate::frame::SNAP_LEN],
            src_ip: 0,
            dst_ip: 0,
            src_mac: 0,
            vlan: -1,
            payload_off: 14,
            rc: -1,
            more: None,
        };
        assert_eq!(super::service_filter_id(&frame), "--");
        frame.proto = crate::codes::PROTO_UDP;
        assert_eq!(super::service_filter_id(&frame), "7:0");
    }

    fn fixture(name: &str) -> String {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/pcap")
            .join(name)
            .to_str()
            .unwrap()
            .to_string()
    }

    /// A temp copy of the 5 s fixture looped `times`, timestamps shifted.
    fn looped(times: u64) -> String {
        let src = std::fs::read(fixture("sensor-fusion-5s.pcap")).unwrap();
        let mut reader = radeau_pcap::PcapReader::new();
        reader.push(&src);
        reader.finish();
        let mut records = Vec::new();
        while let Ok(Some(r)) = reader.next_record() {
            records.push(r);
        }
        let mut w = radeau_pcap::PcapngWriter::new(Vec::new()).unwrap();
        for k in 0..times {
            for r in &records {
                w.write_record(r.ts_ns + k * 6_000_000_000, r.dir, &r.wire)
                    .unwrap();
            }
        }
        let path = std::env::temp_dir().join(format!(
            "radeau-tracefile-{}-{times}.pcapng",
            std::process::id()
        ));
        std::fs::write(&path, w.into_inner()).unwrap();
        path.to_str().unwrap().to_string()
    }

    /// Every row of a file, paged as the Trace file mode reads it.
    fn all_rows(replay: &ReplayState, path: &str) -> Vec<serde_json::Value> {
        let files = TraceFileState::default();
        let frames = replay.index_for(path).unwrap().info.frames;
        let mut rows = Vec::new();
        let mut start = 0;
        while start < frames {
            let page = trace_file_page(
                replay,
                &files,
                None,
                &FilePageQuery {
                    path: path.to_string(),
                    start,
                    count: MAX_PAGE,
                    filter: None,
                },
            )
            .unwrap();
            rows.push(serde_json::to_value(&page.batch).unwrap());
            start += u64::from(MAX_PAGE);
        }
        rows
    }

    #[test]
    fn cp_043_a_three_part_set_lists_and_seeks_as_the_unrotated_recording() {
        // CP-043: a recording rotated into 3 parts, opened from any part,
        // lists the same rows (frame numbers, times, decode) as the same
        // frames recorded unrotated, and seeks across a part boundary.
        let (whole, parts) = crate::capfile::test_rotated_recording();
        let whole = whole.to_str().unwrap();
        let replay = ReplayState::default();
        let want = replay.index_for(whole).unwrap();
        let want_rows = all_rows(&replay, whole);
        let mut analysed = Vec::new();
        crate::analysis::for_each_file_frame(whole, |f, w| {
            analysed.push((f.idx, f.t_s, w.to_vec()))
        })
        .unwrap();
        for part in parts {
            let path = part.to_str().unwrap();
            let index = replay.index_for(path).unwrap();
            assert_eq!(index.info.frames, want.info.frames);
            assert_eq!(index.info.first_ts_ns, want.info.first_ts_ns);
            assert_eq!(index.info.duration_ns, want.info.duration_ns);
            assert_eq!(index.info.interfaces, want.info.interfaces);
            let set = index.info.set.as_ref().unwrap();
            assert_eq!(set.parts.len(), 3);
            assert!(set.gaps.is_empty());
            assert_eq!(
                set.parts.iter().map(|p| p.frames).sum::<u64>(),
                want.info.frames
            );
            assert!(all_rows(&replay, path) == want_rows, "{path}");
            // The whole-file readers (analysis, SD and PTP state) too.
            let mut got = Vec::new();
            crate::analysis::for_each_file_frame(path, |f, w| got.push((f.idx, f.t_s, w.to_vec())))
                .unwrap();
            assert!(got == analysed, "{path}");
        }
        // Seek to the first frame of part 2 and to the frame before it.
        let path = parts[0].to_str().unwrap();
        let index = replay.index_for(path).unwrap();
        let boundary = index.info.set.as_ref().unwrap().parts[1].first_frame;
        assert!(boundary > 0);
        let mut reader = radeau_pcap::PcapReader::new();
        reader.push(&std::fs::read(whole).unwrap());
        reader.finish();
        let ts: Vec<u64> = std::iter::from_fn(|| reader.next_record().ok().flatten())
            .map(|r| r.ts_ns - index.info.first_ts_ns)
            .collect();
        for frame in [boundary - 1, boundary, boundary + 1] {
            let t_ns = ts[frame as usize];
            // The first frame at or after the target (equal times: the first).
            let expect = ts.partition_point(|t| *t < t_ns) as u64;
            let seek = crate::replay::open_at(path, &index, t_ns).unwrap();
            assert_eq!(seek.frame, expect, "frame {frame}");
            let record = seek.pending.unwrap();
            assert_eq!(record.wire, analysed[expect as usize].2, "frame {frame}");
            assert_eq!(record.ts_ns - index.info.first_ts_ns, t_ns, "frame {frame}");
        }
    }

    #[test]
    fn tr_025_pages_list_every_frame_numbered_from_1() {
        // TR-025: every frame, numbered from 1, paged from the file.
        let path = looped(3);
        let replay = ReplayState::default();
        let files = TraceFileState::default();
        let index = replay.index_for(&path).unwrap();
        let frames = index.info.frames;
        assert!(frames > 65_536 / 64, "{frames}");
        // Whole file, paged: every number once, in order, same as a
        // sequential classification.
        let mut seen = Vec::new();
        let mut start = 0;
        while start < frames {
            let page = trace_file_page(
                &replay,
                &files,
                None,
                &FilePageQuery {
                    path: path.clone(),
                    start,
                    count: 777,
                    filter: None,
                },
            )
            .unwrap();
            assert_eq!((page.frames, page.total), (frames, frames));
            seen.extend(page.batch.i.iter().copied());
            start += 777;
        }
        assert_eq!(seen, (1..=frames).collect::<Vec<_>>());
        // A page in the middle equals the frames read straight through.
        let page = trace_file_page(
            &replay,
            &files,
            None,
            &FilePageQuery {
                path: path.clone(),
                start: 1_000,
                count: 3,
                filter: None,
            },
        )
        .unwrap();
        let mut cursor = FileCursor::new(&path, &index);
        let mut table = EndpointTable::default();
        let straight: Vec<_> = std::iter::from_fn(|| cursor.next_frame().unwrap())
            .skip(1_000)
            .take(3)
            .map(|f| classify(&index, &f, &mut table))
            .collect();
        assert_eq!(page.batch.i, vec![1_001, 1_002, 1_003]);
        let json = serde_json::to_value(&page.batch).unwrap();
        assert_eq!(json["p"][0], straight[0].proto);
        assert_eq!(json["l"][2], straight[2].wire_len);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn tr_025_filters_run_over_the_whole_file() {
        // TR-025: column filters run in the core over the whole file.
        let path = looped(2);
        let replay = ReplayState::default();
        let files = TraceFileState::default();
        let index = replay.index_for(&path).unwrap();
        let mut cursor = FileCursor::new(&path, &index);
        let mut table = EndpointTable::default();
        let mut sd = Vec::new();
        while let Some(f) = cursor.next_frame().unwrap() {
            if classify(&index, &f, &mut table).proto == PROTO_SD {
                sd.push(f.n + 1);
            }
        }
        assert!(!sd.is_empty());
        let filter = FileFilter {
            protocols: Some(vec![u16::from(PROTO_SD)]),
            ..FileFilter::default()
        };
        let page = trace_file_page(
            &replay,
            &files,
            None,
            &FilePageQuery {
                path: path.clone(),
                start: 0,
                count: 1_000,
                filter: Some(filter),
            },
        )
        .unwrap();
        assert_eq!(page.total, sd.len() as u64);
        assert_eq!(page.batch.i, sd[..sd.len().min(1_000)]);
        let none = FileFilter {
            dirs: Some(vec![]),
            ..FileFilter::default()
        };
        let page = trace_file_page(
            &replay,
            &files,
            None,
            &FilePageQuery {
                path: path.clone(),
                start: 0,
                count: 10,
                filter: Some(none),
            },
        )
        .unwrap();
        assert_eq!(page.total, 0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn tr_027_expression_filters_a_200k_frame_file() {
        // TR-027 / TR-028: the expression runs in the core over a whole
        // 200,000-frame file, ANDed with the column filters, and
        // `trace_query {from: file, filter}` lists the same frames.
        let per_loop = {
            let replay = ReplayState::default();
            replay
                .index_for(&fixture("sensor-fusion-5s.pcap"))
                .unwrap()
                .info
                .frames
        };
        let path = looped(200_000u64.div_ceil(per_loop));
        let replay = ReplayState::default();
        let files = TraceFileState::default();
        let index = replay.index_for(&path).unwrap();
        assert!(index.info.frames >= 200_000, "{}", index.info.frames);
        let src = "(someip || sd) && someip.service == 0xFFFF || udp && len > 100";
        let expr = crate::filter_expr::parse(src).unwrap();
        let mut cursor = FileCursor::new(&path, &index);
        let mut table = EndpointTable::default();
        let (mut want, mut want_rx) = (Vec::new(), 0u64);
        while let Some(f) = cursor.next_frame().unwrap() {
            let g = classify(&index, &f, &mut table);
            if expr_matches(Some(&expr), &g, None) {
                want.push(f.n + 1);
                want_rx += u64::from(g.dir == DIR_RX);
            }
        }
        assert!(!want.is_empty() && (want.len() as u64) < index.info.frames);
        let page = |filter: FileFilter| {
            trace_file_page(
                &replay,
                &files,
                None,
                &FilePageQuery {
                    path: path.clone(),
                    start: 0,
                    count: 1_000,
                    filter: Some(filter),
                },
            )
            .unwrap()
        };
        let t = Instant::now();
        let listed = page(FileFilter {
            expr: Some(src.into()),
            ..FileFilter::default()
        });
        println!(
            "TR-027: expression over {} frames in {:.2} s, {} matches",
            index.info.frames,
            t.elapsed().as_secs_f64(),
            listed.total
        );
        assert_eq!(listed.total, want.len() as u64);
        assert_eq!(listed.batch.i, want[..want.len().min(1_000)]);
        // ANDed with a column filter.
        let anded = page(FileFilter {
            dirs: Some(vec!["rx".into()]),
            expr: Some(src.into()),
            ..FileFilter::default()
        });
        assert_eq!(anded.total, want_rx);
        // A bad expression is refused with its position.
        let bad = trace_file_page(
            &replay,
            &files,
            None,
            &FilePageQuery {
                path: path.clone(),
                start: 0,
                count: 10,
                filter: Some(FileFilter {
                    expr: Some("len >".into()),
                    ..FileFilter::default()
                }),
            },
        )
        .unwrap_err();
        assert_eq!(bad, "filter: expected a value after '>' at column 6");
        // TR-028: trace_query over the file gives the same frames.
        let q: crate::rows::TraceQuery = serde_json::from_value(serde_json::json!({
            "filter": src, "limit": 500
        }))
        .unwrap();
        let rows = trace_query_file(&replay, &path, &q, None).unwrap();
        assert_eq!(rows.total, want.len() as u64);
        let idx: Vec<u64> = rows.rows.iter().map(|r| r.idx).collect();
        assert_eq!(idx, want[..want.len().min(500)]);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn au_029_trace_query_and_frame_over_a_file() {
        // AU-029: trace_query / trace_frame with from {kind:"file"}.
        let path = fixture("sensor-fusion-5s.pcap");
        let replay = ReplayState::default();
        let q: crate::rows::TraceQuery =
            serde_json::from_value(serde_json::json!({ "protocols": ["SD"], "limit": 2 })).unwrap();
        let first = trace_query_file(&replay, &path, &q, None).unwrap();
        assert_eq!(first.rows.len(), 2);
        assert!(first.total > 2);
        assert_eq!(first.ring.first_idx, Some(1));
        assert!(first.rows[0].utc.as_deref().unwrap().ends_with('Z'));
        let q2: crate::rows::TraceQuery = serde_json::from_value(serde_json::json!({
            "protocols": ["SD"], "limit": 500, "afterIdx": first.rows[1].idx
        }))
        .unwrap();
        let rest = trace_query_file(&replay, &path, &q2, None).unwrap();
        assert_eq!(rest.total, first.total - 2);
        let detail = trace_file_frame(&replay, &path, first.rows[0].idx, None).unwrap();
        assert_eq!(detail.idx, first.rows[0].idx);
        assert!(detail.layers.iter().any(|l| l.protocol.contains("SD")));
        assert!(trace_file_frame(&replay, &path, 0, None).is_err());
        assert!(trace_file_frame(&replay, &path, 10_000_000, None).is_err());
    }

    /// (proto, svc, method, msg_type, session, wire_len, vlan) of every frame.
    type Row = (u8, u16, u16, u8, i32, u32, i16);

    fn rows_of(
        path: &str,
    ) -> (
        Vec<Row>,
        Vec<radeau_pcap::Record>,
        crate::replay::ReplayInfo,
    ) {
        let replay = ReplayState::default();
        let index = replay.index_for(path).unwrap();
        let mut cursor = FileCursor::new(path, &index);
        let mut table = EndpointTable::default();
        let (mut rows, mut records) = (Vec::new(), Vec::new());
        while let Some(f) = cursor.next_frame().unwrap() {
            let g = classify(&index, &f, &mut table);
            rows.push((
                g.proto, g.svc, g.method, g.msg_type, g.session, g.wire_len, g.vlan,
            ));
            records.push(f.record);
        }
        assert_eq!(rows.len() as u64, index.info.frames, "{path}");
        (rows, records, index.info.clone())
    }

    fn wireshark(name: &str) -> String {
        fixture(&format!("wireshark/{name}"))
    }

    #[test]
    fn cp_041_wireshark_fixtures_decode_like_the_ethernet_original() {
        // CP-041 / CP-038 / CP-039 / CP-040: real Wireshark files decode to
        // the rows of the Ethernet original.
        let (eth, eth_records, eth_info) = rows_of(&wireshark("eth-veth.pcapng"));
        assert_eq!(eth.len(), 487);
        assert!(eth.iter().any(|r| r.0 == PROTO_SOMEIP) && eth.iter().any(|r| r.0 == PROTO_SD));
        assert_eq!(eth_info.summary.format, "pcapng");
        assert_eq!(eth_info.summary.links[0].name, "vws0");
        // Linux "any" in SLL2 loses the 802.1Q tag (Wireshark shows none
        // either); libpcap puts it back in SLL v1.
        let untag = |rows: &[Row]| -> Vec<Row> {
            rows.iter()
                .map(|r| {
                    if r.6 >= 0 {
                        (r.0, r.1, r.2, r.3, r.4, r.5 - 4, -1)
                    } else {
                        *r
                    }
                })
                .collect()
        };
        assert_eq!(eth.iter().filter(|r| r.6 == 10).count(), 18);
        // Same frames, same rows: cooked v1 and v2, gzip, nanosecond pcap.
        for (name, link, compressed, tags_kept) in [
            ("any-sll2.pcapng", 276, false, false),
            ("any-sll.pcap", 113, false, true),
            ("any-sll2.pcapng.gz", 276, true, false),
            ("eth-veth-ns.pcap", 1, false, true),
        ] {
            let (rows, records, info) = rows_of(&wireshark(name));
            let expected = if tags_kept { eth.clone() } else { untag(&eth) };
            assert_eq!(rows, expected, "{name}");
            assert!(records.iter().all(|r| r.link_type == link), "{name}");
            assert_eq!(info.summary.links[0].link_type, link, "{name}");
            assert_eq!(info.summary.compressed, compressed, "{name}");
            assert!(info.summary.skipped.is_empty(), "{name}");
        }
        // The cooked header's source MAC becomes the synthesised one.
        let (_, sll2, _) = rows_of(&wireshark("any-sll2.pcapng"));
        assert_eq!(sll2[0].wire[6..], eth_records[0].wire[6..]);
        // VLAN 10: same messages, tagged, 4 bytes longer.
        let (vlan, _, _) = rows_of(&wireshark("vlan10.pcapng"));
        assert!(vlan.iter().all(|r| r.6 == 10));
        // Frames already tagged 10 were sent double-tagged (outer 10).
        assert_eq!(untag(&vlan).iter().filter(|r| r.5 > 0).count(), eth.len());
        // Raw IP from a tun device: the IPv4 frames of the original.
        let (raw, raw_records, raw_info) = rows_of(&wireshark("tun-rawip.pcapng"));
        let ipv4: Vec<Row> = eth
            .iter()
            .zip(&eth_records)
            .filter(|(_, r)| {
                r.wire[12..14] == [0x08, 0x00]
                    || (r.wire[12..14] == [0x81, 0x00] && r.wire[16..18] == [0x08, 0x00])
            })
            .map(|(row, _)| *row)
            .collect();
        let expected_raw = untag(&ipv4);
        let first_diff = raw.iter().zip(&expected_raw).position(|(a, b)| a != b);
        assert_eq!(
            (raw.len(), first_diff),
            (expected_raw.len(), None),
            "{:?}",
            first_diff.map(|i| (raw[i], expected_raw[i]))
        );
        assert!(raw_records
            .iter()
            .all(|r| r.link_type == 101 && r.wire[..12] == [0; 12]));
        assert_eq!(raw_info.summary.links[0].link_name, "Raw IP");
        // Two interfaces; mergecap of an Ethernet and an SLL2 interface.
        let (two, two_records, two_info) = rows_of(&wireshark("two-interfaces.pcapng"));
        assert_eq!(two.len(), 672);
        assert_eq!(two_info.summary.links.len(), 2);
        assert!(two_records.iter().any(|r| r.interface == 1));
        let (merged, merged_records, merged_info) = rows_of(&wireshark("merged-eth-sll2.pcapng"));
        assert_eq!(merged.len(), 974);
        let links: Vec<u16> = merged_info
            .summary
            .links
            .iter()
            .map(|l| l.link_type)
            .collect();
        assert_eq!(links, [1, 276]);
        for link in [1u16, 276] {
            let part: Vec<Row> = merged
                .iter()
                .zip(&merged_records)
                .filter(|(_, r)| r.link_type == link)
                .map(|(row, _)| *row)
                .collect();
            let expected = if link == 1 { eth.clone() } else { untag(&eth) };
            assert_eq!(part, expected, "merged link {link}");
        }
    }

    #[test]
    fn cp_041_link_layer_named_in_the_file_detail() {
        // CP-038 / TR-025: the detail names the original link type.
        let replay = ReplayState::default();
        let detail = trace_file_frame(&replay, &wireshark("any-sll2.pcapng"), 1, None).unwrap();
        assert_eq!(detail.layers[0].protocol, "Link");
        assert!(detail.layers[0].summary.contains("SLL2"));
        let eth = trace_file_frame(&replay, &wireshark("eth-veth.pcapng"), 1, None).unwrap();
        assert_ne!(eth.layers[0].protocol, "Link");
        assert_eq!(detail.layers[1..].len(), eth.layers.len());
        // gzip: a page from the middle of the compressed file.
        let page = trace_file_page(
            &replay,
            &TraceFileState::default(),
            None,
            &FilePageQuery {
                path: wireshark("any-sll2.pcapng.gz"),
                start: 300,
                count: 5,
                filter: None,
            },
        )
        .unwrap();
        assert_eq!(page.batch.i, vec![301, 302, 303, 304, 305]);
    }

    /// TR-026 bench (release build): `cargo test --release -p radeau-engine
    /// --lib tr_026 -- --ignored --nocapture`. Writes a 2,000,000-frame
    /// pcapng (the 5 s fixture looped) to the temp folder.
    #[test]
    #[ignore = "bench: writes ~300 MB"]
    fn tr_026_two_million_frames_bench() {
        // TR-026: 2 M frames, time to first rows, index bytes per frame.
        let src = std::fs::read(fixture("sensor-fusion-5s.pcap")).unwrap();
        let mut reader = radeau_pcap::PcapReader::new();
        reader.push(&src);
        reader.finish();
        let mut records = Vec::new();
        while let Ok(Some(r)) = reader.next_record() {
            records.push(r);
        }
        let path = std::env::temp_dir().join("radeau-tr026-2m.pcapng");
        if !path.exists() {
            let file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
            let mut w = radeau_pcap::PcapngWriter::new(file).unwrap();
            let mut n = 0u64;
            'outer: for k in 0.. {
                for r in &records {
                    w.write_record(r.ts_ns + k * 6_000_000_000, r.dir, &r.wire)
                        .unwrap();
                    n += 1;
                    if n == 2_000_000 {
                        break 'outer;
                    }
                }
            }
            w.flush().unwrap();
        }
        let path = path.to_str().unwrap().to_string();
        let bytes = std::fs::metadata(&path).unwrap().len();
        let replay = ReplayState::default();
        let files = TraceFileState::default();
        let t0 = Instant::now();
        let index = replay.index_for(&path).unwrap();
        let prepared = t0.elapsed();
        let page = |start| {
            trace_file_page(
                &replay,
                &files,
                None,
                &FilePageQuery {
                    path: path.clone(),
                    start,
                    count: 200,
                    filter: None,
                },
            )
            .unwrap()
        };
        let first = page(0);
        let to_first_rows = t0.elapsed();
        let t1 = Instant::now();
        let mut worst = Duration::ZERO;
        for k in 0..100u64 {
            let at = Instant::now();
            let p = page(k * 19_997);
            worst = worst.max(at.elapsed());
            assert_eq!(p.batch.i[0], k * 19_997 + 1);
        }
        let paging = t1.elapsed();
        let index_bytes =
            index.checkpoints.len() * std::mem::size_of::<crate::replay::ReplayCheckpoint>();
        let t2 = Instant::now();
        let filtered = trace_file_page(
            &replay,
            &files,
            None,
            &FilePageQuery {
                path: path.clone(),
                start: 0,
                count: 200,
                filter: Some(FileFilter {
                    protocols: Some(vec![u16::from(PROTO_SD)]),
                    ..FileFilter::default()
                }),
            },
        )
        .unwrap();
        println!(
            "TR-026: {} frames, {:.0} MB; index {:.2} s; first rows {:.2} s; 100 random pages {:.2} s (worst {} ms); index {} bytes ({:.3} B/frame); filter SD over the file {:.2} s, {} matches",
            first.frames,
            bytes as f64 / 1e6,
            prepared.as_secs_f64(),
            to_first_rows.as_secs_f64(),
            paging.as_secs_f64(),
            worst.as_millis(),
            index_bytes,
            index_bytes as f64 / first.frames as f64,
            t2.elapsed().as_secs_f64(),
            filtered.total,
        );
        assert_eq!(first.frames, 2_000_000);
    }
}
