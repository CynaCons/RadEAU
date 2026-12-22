//! DoIP diagnostic console from the trace (SRS_diagnostics §16, DG-049..054).
//!
//! Two consoles, both built by [`core::Console`] from captured frames:
//! - the **ring** console follows the capture session's frame ring from a
//!   thread of its own (never the capture reader), so requests are kept even
//!   when the ring wraps or nobody looks at the DoIP page;
//! - the **file** console reads a recording or Wireshark file whole, once,
//!   in the background, without playing it (the GR-017 pattern).
//!
//! `doip_trace_history` (DG-053) reads either; by default the recording the
//! Signals view reads when there is one, else the ring.

pub mod core;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use radeau_diagdb::DiagDb;
use serde::Deserialize;
use serde_json::{json, Value};

use self::core::{Console, Outcome, Row};
use crate::capture::CaptureState;
use crate::diagdb::DiagDbState;

/// Ring frames looked at per follower pass (bounded work under the lock).
const FOLLOW_BATCH: usize = 20_000;
const FOLLOW_PERIOD: Duration = Duration::from_millis(200);
const DEFAULT_LIMIT: usize = 500;
const MAX_LIMIT: usize = 20_000;
/// `wait` on a file returns by this, under radeau-mcp's 30 s.
const MAX_FILE_WAIT: Duration = Duration::from_secs(20);
const READ_CHUNK: usize = 64 * 1024;

#[derive(Default)]
pub struct DoipConsoleState {
    ring: Mutex<RingSide>,
    file: Mutex<Option<Arc<FileSide>>>,
    follower: OnceLock<()>,
    ids: AtomicU64,
}

#[derive(Default)]
struct RingSide {
    console: Console,
    /// Console identity, bumped at every reset: readers start over.
    id: u64,
    /// The ring's session (not its generation: a trace clear keeps rows).
    ring_generation: Option<u64>,
    cursor: Option<u64>,
    axis_zero_ns: Option<u64>,
    /// Frames evicted from the ring before the follower saw them.
    missed: u64,
}

struct FileSide {
    path: String,
    id: u64,
    console: Mutex<Console>,
    progress: Mutex<Progress>,
    cancel: AtomicBool,
}

#[derive(Default, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    frames: u64,
    bytes: u64,
    total_bytes: u64,
    done: bool,
    error: Option<String>,
    first_ts_ns: Option<u64>,
}

// ------------------------------------------------------------------ params

#[derive(Deserialize, Debug, Clone)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ConsoleFrom {
    Ring,
    File { path: String },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum NumRef {
    Num(u64),
    Text(String),
}

impl NumRef {
    fn value(&self, what: &str, max: u64) -> Result<u64, String> {
        let v = match self {
            NumRef::Num(n) => Some(*n),
            NumRef::Text(t) => {
                let t = t.trim();
                match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                    Some(h) => u64::from_str_radix(h, 16).ok(),
                    None => t.parse().ok().or_else(|| u64::from_str_radix(t, 16).ok()),
                }
            }
        };
        v.filter(|v| *v <= max)
            .ok_or_else(|| format!("invalid params: {what} is not a number up to 0x{max:X}"))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HistoryParams {
    #[serde(default)]
    from: Option<ConsoleFrom>,
    #[serde(default)]
    ecu: Option<NumRef>,
    #[serde(default)]
    tester: Option<NumRef>,
    #[serde(default)]
    sid: Option<NumRef>,
    #[serde(default)]
    outcome: Option<String>,
    #[serde(default)]
    text: Option<String>,
    /// Connection events (DG-054) as rows of their own; off by default.
    #[serde(default)]
    events: Option<bool>,
    #[serde(default)]
    after_seq: Option<u64>,
    /// Rows changed (new, answered, timed out) since this revision.
    #[serde(default)]
    changed_since: Option<u64>,
    #[serde(default)]
    limit: Option<usize>,
    /// File source: wait until the file is read whole (at most 20 s).
    #[serde(default)]
    wait: Option<bool>,
    /// Drop `messages` from the rows (smaller answers for agents).
    #[serde(default)]
    brief: Option<bool>,
}

/// DG-053: `doip_trace_history`, for automation clients and the DoIP page.
/// Read-only, so not behind the remote-diagnostics switch (DG-007).
pub fn trace_history(app: &crate::host::Engine, params: Value) -> Result<Value, String> {
    DoipConsoleState::ensure_follower(app);
    app.state::<DoipConsoleState>().history(
        params,
        app.state::<CaptureState>().inner(),
        app.state::<DiagDbState>().inner(),
        app.state::<crate::signals::SignalSourceState>().file_path(),
    )
}

// ------------------------------------------------------------------ state

impl DoipConsoleState {
    /// Starts the ring follower once per process (DG-051).
    pub fn ensure_follower(app: &crate::host::Engine) {
        let state = app.state::<DoipConsoleState>();
        state.follower.get_or_init(|| {
            let app = app.clone();
            let _ = std::thread::Builder::new()
                .name("doip-console".into())
                .spawn(move || loop {
                    std::thread::sleep(FOLLOW_PERIOD);
                    let state = app.state::<DoipConsoleState>();
                    let capture = app.state::<CaptureState>();
                    let diagdb = app.state::<DiagDbState>();
                    // Catch up in passes, each bounded under the ring lock.
                    for _ in 0..16 {
                        if !state.follow_ring(&capture, &diagdb) {
                            break;
                        }
                    }
                });
        });
    }

    #[cfg(test)]
    pub(crate) fn ring_rows_for_test(&self) -> usize {
        self.ring.lock().map_or(0, |side| side.console.rows().len())
    }

    /// One bounded pass over new ring frames. Returns true when more wait.
    pub(crate) fn follow_ring(&self, capture: &CaptureState, diagdb: &DiagDbState) -> bool {
        let cursor = self.ring.lock().ok().and_then(|r| r.cursor);
        let known = self.ring.lock().ok().and_then(|r| r.ring_generation);
        let Ok((generation, axis, frames, last_t, first_idx, visited)) =
            capture.with_frame_ring(|ring| {
                let generation = ring.session();
                let after = if Some(generation) == known {
                    cursor
                } else {
                    None
                };
                let mut frames: Vec<(u64, u64, Vec<u8>)> = Vec::new();
                let mut last_t = None;
                let mut first_idx = None;
                let mut visited = 0usize;
                ring.visit_after(after, FOLLOW_BATCH, |f| {
                    visited += 1;
                    first_idx.get_or_insert(f.idx);
                    let t_ns = secs_to_ns(f.t_s);
                    last_t = Some((f.idx, t_ns));
                    if f.frame.bus.is_ethernet() && core::is_doip_frame(&f.wire) {
                        frames.push((f.idx, t_ns, f.wire.clone()));
                    }
                });
                (
                    generation,
                    ring.axis_zero_ns,
                    frames,
                    last_t,
                    first_idx,
                    visited,
                )
            })
        else {
            return false;
        };
        let Ok(mut side) = self.ring.lock() else {
            return false;
        };
        if side.ring_generation != Some(generation) {
            // A new session (or a replay seek): a new console.
            side.console = Console::default();
            side.id = self.ids.fetch_add(1, Ordering::Relaxed) + 1;
            side.ring_generation = Some(generation);
            side.cursor = None;
            side.missed = 0;
        }
        side.axis_zero_ns = axis;
        if let (Some(first), Some(c)) = (first_idx, side.cursor) {
            side.missed += first.saturating_sub(c + 1);
        }
        set_timings(&mut side.console, diagdb.snapshot());
        for (idx, t_ns, wire) in &frames {
            side.console.push_frame(*idx, *t_ns, wire);
        }
        if let Some((idx, t_ns)) = last_t {
            side.console.advance(t_ns);
            side.cursor = Some(idx);
        }
        visited == FOLLOW_BATCH
    }

    /// CP-043: `path` now reads differently (a set opened alone or as one):
    /// its console is read again when next asked for.
    pub fn forget_file(&self, path: &str) {
        if let Ok(mut guard) = self.file.lock() {
            if guard.as_ref().is_some_and(|f| f.path == path) {
                if let Some(f) = guard.take() {
                    f.cancel.store(true, Ordering::Relaxed);
                }
            }
        }
    }

    /// The file console for `path`, started if it is not the current one.
    fn file_side(&self, path: &str, diagdb: &DiagDbState) -> Result<Arc<FileSide>, String> {
        let mut guard = self.file.lock().map_err(|_| "console state poisoned")?;
        if let Some(f) = guard.as_ref() {
            if f.path == path {
                return Ok(f.clone());
            }
            f.cancel.store(true, Ordering::Relaxed);
        }
        let total_bytes = std::fs::metadata(path)
            .map_err(|e| format!("open {path}: {e}"))?
            .len();
        let side = Arc::new(FileSide {
            path: path.to_string(),
            id: self.ids.fetch_add(1, Ordering::Relaxed) + 1,
            console: Mutex::new(Console::default()),
            progress: Mutex::new(Progress {
                total_bytes,
                ..Progress::default()
            }),
            cancel: AtomicBool::new(false),
        });
        let task = side.clone();
        let db = diagdb.snapshot();
        std::thread::Builder::new()
            .name("doip-console-file".into())
            .spawn(move || read_file(&task, db))
            .map_err(|e| e.to_string())?;
        *guard = Some(side.clone());
        Ok(side)
    }

    pub fn history(
        &self,
        params: Value,
        capture: &CaptureState,
        diagdb: &DiagDbState,
        signal_file: Option<String>,
    ) -> Result<Value, String> {
        let p: HistoryParams = if params.is_null() {
            serde_json::from_value(json!({}))
        } else {
            serde_json::from_value(params)
        }
        .map_err(|e| format!("invalid params: {e}"))?;
        let filter = Filter::new(&p)?;
        let limit = p.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
        let from = p.from.clone().unwrap_or(match signal_file {
            Some(path) => ConsoleFrom::File { path },
            None => ConsoleFrom::Ring,
        });
        let db = diagdb.snapshot();
        match from {
            ConsoleFrom::Ring => {
                // Bring the console up to the ring's head before answering.
                for _ in 0..64 {
                    if !self.follow_ring(capture, diagdb) {
                        break;
                    }
                }
                let side = self.ring.lock().map_err(|_| "console state poisoned")?;
                let mut out = answer(
                    &side.console,
                    &p,
                    &filter,
                    limit,
                    db.as_deref(),
                    side.axis_zero_ns,
                );
                out["source"] = json!({ "kind": "ring", "running": capture.is_running() });
                out["generation"] = json!(side.id);
                out["counters"]["missedFrames"] = json!(side.missed);
                Ok(out)
            }
            ConsoleFrom::File { path } => {
                let side = self.file_side(&path, diagdb)?;
                if p.wait.unwrap_or(false) {
                    let start = Instant::now();
                    while start.elapsed() < MAX_FILE_WAIT {
                        if side.progress.lock().map(|g| g.done).unwrap_or(true) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
                let progress = side.progress.lock().map(|g| g.clone()).unwrap_or_default();
                let console = side.console.lock().map_err(|_| "console state poisoned")?;
                let mut out = answer(
                    &console,
                    &p,
                    &filter,
                    limit,
                    db.as_deref(),
                    progress.first_ts_ns,
                );
                out["source"] = json!({ "kind": "file", "path": side.path });
                out["generation"] = json!(side.id);
                out["progress"] = serde_json::to_value(&progress).unwrap_or(Value::Null);
                Ok(out)
            }
        }
    }
}

fn secs_to_ns(t_s: f64) -> u64 {
    if t_s.is_finite() && t_s > 0.0 {
        (t_s * 1_000_000_000.0).round() as u64
    } else {
        0
    }
}

/// DG-048 timings by target for the `noResponse` verdict.
fn set_timings(console: &mut Console, db: Option<Arc<DiagDb>>) {
    let cache: Mutex<HashMap<u16, Option<u64>>> = Mutex::new(HashMap::new());
    console.set_p2_star(Box::new(move |addr| {
        let db = db.as_ref()?;
        let mut c = cache.lock().ok()?;
        *c.entry(addr).or_insert_with(|| {
            db.timings_for_address(addr)
                .and_then(|t| t.p2_star_ms)
                .filter(|ms| ms.is_finite() && *ms > 0.0)
                .map(|ms| (ms * 1_000_000.0) as u64)
        })
    }));
}

/// Reads a capture file whole into its console (DG-051), in the background.
fn read_file(side: &FileSide, db: Option<Arc<DiagDb>>) {
    use std::io::Read;
    let fail = |e: String| {
        if let Ok(mut p) = side.progress.lock() {
            p.error = Some(e);
            p.done = true;
        }
    };
    // CP-040: a gzip capture is read through its inflated copy.
    let mut file = match crate::capfile::open(&side.path) {
        Ok(f) => f,
        Err(e) => return fail(e),
    };
    // Progress counts the bytes read, so the total is the inflated size.
    if let Ok(mut p) = side.progress.lock() {
        p.total_bytes = file.len();
    }
    if let Ok(mut c) = side.console.lock() {
        set_timings(&mut c, db);
    }
    let mut reader = radeau_pcap::PcapReader::new();
    let mut buf = vec![0u8; READ_CHUNK];
    let mut idx = 0u64;
    let mut bytes = 0u64;
    let mut first: Option<u64> = None;
    let mut batch: Vec<(u64, u64, Vec<u8>)> = Vec::new();
    let mut last_t = 0u64;
    let flush = |batch: &mut Vec<(u64, u64, Vec<u8>)>,
                 idx: u64,
                 bytes: u64,
                 first: Option<u64>,
                 last_t: u64| {
        if let Ok(mut c) = side.console.lock() {
            for (i, t, w) in batch.drain(..) {
                c.push_frame(i, t, &w);
            }
            c.advance(last_t);
            c.counters.frames = idx;
        }
        if let Ok(mut p) = side.progress.lock() {
            p.frames = idx;
            p.bytes = bytes;
            p.first_ts_ns = first;
        }
    };
    loop {
        if side.cancel.load(Ordering::Relaxed) {
            return;
        }
        match reader.next_record() {
            Ok(Some(record)) => {
                let f = *first.get_or_insert(record.ts_ns);
                let t_ns = record.ts_ns.saturating_sub(f);
                last_t = last_t.max(t_ns);
                if crate::frame::Bus::of_link(record.link_type).is_ethernet()
                    && core::is_doip_frame(&record.wire)
                {
                    batch.push((idx, t_ns, record.wire));
                }
                idx += 1;
                if idx.is_multiple_of(5_000) {
                    flush(&mut batch, idx, bytes, first, last_t);
                }
            }
            Ok(None) => match file.read(&mut buf) {
                Ok(0) => reader.finish(),
                Ok(n) => {
                    bytes += n as u64;
                    reader.push(&buf[..n]);
                }
                Err(e) => return fail(format!("read {}: {e}", side.path)),
            },
            // A cut file still yields every whole frame before the cut.
            Err(radeau_pcap::PcapError::Ended { .. }) => break,
            Err(e) => {
                flush(&mut batch, idx, bytes, first, last_t);
                return fail(format!("{}: {e}", side.path));
            }
        }
    }
    flush(&mut batch, idx, bytes, first, last_t);
    if let Ok(mut c) = side.console.lock() {
        c.finish();
    }
    if let Ok(mut p) = side.progress.lock() {
        p.done = true;
    }
}

// ------------------------------------------------------------------ query

struct Filter {
    ecu: Option<u16>,
    tester: Option<u16>,
    sid: Option<u8>,
    outcomes: Vec<String>,
    text: Vec<String>,
    events: bool,
}

impl Filter {
    fn new(p: &HistoryParams) -> Result<Self, String> {
        let outcomes: Vec<String> = p
            .outcome
            .as_deref()
            .map(|o| {
                o.split([',', '|'])
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        const KNOWN: [&str; 8] = [
            "positive",
            "negative",
            "pending",
            "noResponse",
            "superseded",
            "nack",
            "suppressed",
            "open",
        ];
        if let Some(bad) = outcomes.iter().find(|o| !KNOWN.contains(&o.as_str())) {
            return Err(format!(
                "invalid params: outcome {bad:?} is not one of {}",
                KNOWN.join(", ")
            ));
        }
        Ok(Self {
            ecu: p
                .ecu
                .as_ref()
                .map(|v| v.value("ecu", 0xffff))
                .transpose()?
                .map(|v| v as u16),
            tester: p
                .tester
                .as_ref()
                .map(|v| v.value("tester", 0xffff))
                .transpose()?
                .map(|v| v as u16),
            sid: p
                .sid
                .as_ref()
                .map(|v| v.value("sid", 0xff))
                .transpose()?
                .map(|v| v as u8),
            outcomes,
            text: p
                .text
                .as_deref()
                .unwrap_or("")
                .split_whitespace()
                .map(str::to_lowercase)
                .collect(),
            events: p.events.unwrap_or(false),
        })
    }

    fn keep(&self, row: &Row, service: Option<&str>, detail: &str) -> bool {
        if row.kind == "event" && !self.events {
            return false;
        }
        if let Some(e) = self.ecu {
            if row.target != Some(e) && !row.responders.contains(&e) {
                return false;
            }
        }
        if self.tester.is_some() && row.tester != self.tester {
            return false;
        }
        if self.sid.is_some() && row.sid != self.sid {
            return false;
        }
        if !self.outcomes.is_empty() {
            let o = row.outcome.map(Outcome::as_str).unwrap_or("");
            let hit = self
                .outcomes
                .iter()
                .any(|w| w == o || (w == "open" && row.open));
            if !hit {
                return false;
            }
        }
        if !self.text.is_empty() {
            let hay = format!(
                "{} {} {} {} {} {} {}",
                row.request_hex,
                service.unwrap_or(""),
                detail,
                row.event.as_deref().unwrap_or(""),
                row.conn,
                row.target.map(|t| format!("0x{t:04x}")).unwrap_or_default(),
                row.nrc.map(radeau_doip::names::nrc_name).unwrap_or(""),
            )
            .to_lowercase();
            if !self.text.iter().all(|w| hay.contains(w.as_str())) {
                return false;
            }
        }
        true
    }
}

fn service_name(row: &Row, db: Option<&DiagDb>) -> (Option<String>, Option<String>) {
    if row.kind != "request" {
        return (None, None);
    }
    if let Some((ecu, name)) = db.and_then(|db| db.match_request(row.target, &row.request_bytes)) {
        return (Some(name), Some(ecu));
    }
    let name = row
        .sid
        .and_then(radeau_proto::doip::uds_sid_name)
        .map(str::to_string)
        .or_else(|| row.sid.map(|s| format!("Service 0x{s:02X}")));
    (name, None)
}

struct RowDecoded {
    /// The answer's decoded content in one line (the request's when there
    /// is no answer): DIDs with values, DTCs, session timings (DG-055/057).
    detail: String,
    messages: Vec<Option<crate::uds_decode::UdsDecoded>>,
}

fn unhex(text: &str) -> Vec<u8> {
    text.split_whitespace()
        .filter_map(|t| u8::from_str_radix(t, 16).ok())
        .collect()
}

/// DG-055, DG-057: each UDS message of a row decoded, answers with their
/// request as context (a multi-DID read splits by the DIDs asked for).
fn decode_row(row: &Row, db: Option<&DiagDb>) -> RowDecoded {
    use crate::uds_decode::{decode, Ctx};
    let mut out = RowDecoded {
        detail: String::new(),
        messages: Vec::with_capacity(row.messages.len()),
    };
    if row.kind != "request" {
        return out;
    }
    let mut request_detail = String::new();
    let mut answer_detail: Option<String> = None;
    for m in &row.messages {
        let bytes = unhex(&m.hex);
        // Messages kept short (transfer blocks) are not decoded.
        if !matches!(m.kind, "request" | "positive" | "negative" | "pending")
            || bytes.len() != m.len
            || bytes.is_empty()
        {
            out.messages.push(None);
            continue;
        }
        let request = m.kind == "request";
        let d = decode(
            &bytes,
            &Ctx {
                db,
                ecu: if request { row.target } else { m.source },
                request: (!request).then_some(row.request_bytes.as_slice()),
            },
        );
        if request && request_detail.is_empty() {
            request_detail = d.detail.clone();
        } else if m.kind == "positive" && answer_detail.is_none() && !d.detail.is_empty() {
            answer_detail = Some(d.detail.clone());
        }
        out.messages.push(Some(d));
    }
    out.detail = if row.transfer.is_some() {
        request_detail
    } else {
        answer_detail.unwrap_or(request_detail)
    };
    out
}

fn answer(
    console: &Console,
    p: &HistoryParams,
    filter: &Filter,
    limit: usize,
    db: Option<&DiagDb>,
    zero_ns: Option<u64>,
) -> Value {
    let brief = p.brief.unwrap_or(false);
    let mut rows = Vec::new();
    let mut matched = 0usize;
    let mut more = false;
    for row in console.rows() {
        if p.after_seq.is_some_and(|a| row.seq <= a) {
            continue;
        }
        if p.changed_since.is_some_and(|r| row.rev <= r) {
            continue;
        }
        let (service, ecu_name) = service_name(row, db);
        let decoded = decode_row(row, db);
        if !filter.keep(row, service.as_deref(), &decoded.detail) {
            continue;
        }
        matched += 1;
        if rows.len() >= limit {
            more = true;
            continue;
        }
        let mut v = serde_json::to_value(row).unwrap_or(Value::Null);
        if let Some(o) = v.as_object_mut() {
            if let Some(s) = service {
                o.insert("service".into(), json!(s));
            }
            if let Some(e) = ecu_name {
                o.insert("ecuName".into(), json!(e));
            }
            if let Some(n) = row.nrc {
                let name = if row.outcome == Some(Outcome::Nack) {
                    radeau_doip::names::diag_nack_name(n)
                } else {
                    radeau_doip::names::nrc_name(n)
                };
                o.insert("nrcName".into(), json!(name));
            }
            if let Some(z) = zero_ns {
                o.insert("epochNs".into(), json!(z.saturating_add(row.t_ns)));
            }
            if !decoded.detail.is_empty() {
                o.insert("detail".into(), json!(decoded.detail));
            }
            if brief {
                o.remove("messages");
            } else if let Some(Value::Array(ms)) = o.get_mut("messages") {
                for (m, d) in ms.iter_mut().zip(decoded.messages) {
                    if let (Some(m), Some(d)) = (m.as_object_mut(), d) {
                        m.insert(
                            "decoded".into(),
                            serde_json::to_value(d).unwrap_or(Value::Null),
                        );
                    }
                }
            }
        }
        rows.push(v);
    }
    let next_seq = rows
        .last()
        .and_then(|r| r.get("seq"))
        .and_then(Value::as_u64)
        .or(p.after_seq);
    json!({
        "rows": rows,
        "matched": matched,
        "more": more,
        "nextSeq": next_seq,
        "rev": console.rev(),
        "total": console.rows().len(),
        "counters": console.counters,
        "lastTNs": console.last_t_ns,
    })
}

#[cfg(test)]
mod tests;
