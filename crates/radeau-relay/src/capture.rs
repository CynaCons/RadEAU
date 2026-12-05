//! Remote capture (CP-030..CP-032): the relay captures on its host's interface
//! and streams the packets to RadEAU, after the reduction rules of
//! [`crate::reduce`] dropped or cut them.
//!
//! Relay side: a capture thread reads packets without copying them, applies
//! the rules and fills batches of up to [`BATCH_BYTES`]; a sender thread
//! writes the batches as `Packets` records. Between them sits a bounded queue
//! of [`QUEUE_BATCHES`] batches (about 16 MiB): it absorbs bursts and short
//! link stalls, and when the link stays slower than the reduced stream the
//! newest batches are dropped and counted, never silently lost. The capture
//! never blocks on the network, so the kernel buffer cannot overflow because
//! of a slow link.
//!
//! RadEAU side: [`CaptureClient`] reads with a timeout through a
//! [`wire::Deframer`], so its reader can notice a stop between packets.

use std::io::{BufWriter, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::reduce::{self, Rule, Verdict};
use crate::wire::{self, ErrorCode, Kind};

/// A batch is sent once it holds this many bytes, or after [`BATCH_AGE`].
pub const BATCH_BYTES: usize = 64 * 1024;
/// Longest a captured packet waits in a part-filled batch.
pub const BATCH_AGE: Duration = Duration::from_millis(5);
/// Batches the queue between capture and sender holds (× 64 KiB).
pub const QUEUE_BATCHES: usize = 256;
/// Kernel capture buffer the relay asks for.
pub const KERNEL_BUFFER: u32 = 64 * 1024 * 1024;

/// `CaptureStart` body.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CaptureRequest {
    /// Interface on the relay host (as `radeau-relay --list-interfaces` shows).
    pub interface: String,
    /// BPF capture filter; empty or absent captures everything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// Reduction rules, one per entry (see [`crate::reduce`]).
    #[serde(default)]
    pub rules: Vec<String>,
}

/// Counters for one rule.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RuleCounters {
    pub rule: String,
    pub packets: u64,
    /// Length on the wire of the packets it matched.
    pub wire_bytes: u64,
}

/// `CaptureStatus` body (CP-032).
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CaptureCounters {
    pub elapsed_s: f64,
    /// Packets the relay read from the interface, and their length on the wire.
    pub captured: u64,
    pub captured_bytes: u64,
    /// Packets sent to RadEAU (whole or cut) and their captured bytes;
    /// `captured = forwarded + dropped_by_rule + queue_dropped` once the
    /// capture stopped.
    pub forwarded: u64,
    pub forwarded_bytes: u64,
    /// Packets left out by a `drop` rule (chosen, not lost).
    pub dropped_by_rule: u64,
    /// Packets cut by a `headers` or `keep` rule.
    pub cut: u64,
    /// Lost: batches the link could not carry in time.
    pub queue_dropped: u64,
    /// Lost: the kernel's capture buffer overflowed (`ps_drop`).
    pub kernel_dropped: u64,
    /// Lost: the interface or driver dropped (`ps_ifdrop`).
    pub if_dropped: u64,
    /// Bytes written to the TCP connection, record headers included.
    pub link_bytes: u64,
    /// Rates over the last second, and the highest such rate so far, in
    /// Mbit/s: length on the wire of what was captured, and bytes on the link.
    #[serde(default)]
    pub wire_mbps: f64,
    #[serde(default)]
    pub wire_mbps_peak: f64,
    #[serde(default)]
    pub link_mbps: f64,
    #[serde(default)]
    pub link_mbps_peak: f64,
    #[serde(default)]
    pub rules: Vec<RuleCounters>,
    /// Set once, when the capture failed on the relay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl CaptureCounters {
    /// Every packet lost on the relay side.
    pub fn lost(&self) -> u64 {
        self.queue_dropped + self.kernel_dropped + self.if_dropped
    }
}

#[derive(Default)]
struct Shared {
    captured: AtomicU64,
    captured_bytes: AtomicU64,
    forwarded: AtomicU64,
    forwarded_bytes: AtomicU64,
    dropped_by_rule: AtomicU64,
    cut: AtomicU64,
    queue_dropped: AtomicU64,
    kernel_dropped: AtomicU64,
    if_dropped: AtomicU64,
    link_bytes: AtomicU64,
    rule_packets: Vec<AtomicU64>,
    rule_bytes: Vec<AtomicU64>,
    error: Mutex<Option<String>>,
}

impl Shared {
    fn snapshot(&self, rules: &[Rule], started: Instant) -> CaptureCounters {
        let load = |a: &AtomicU64| a.load(Ordering::Relaxed);
        CaptureCounters {
            elapsed_s: started.elapsed().as_secs_f64(),
            captured: load(&self.captured),
            captured_bytes: load(&self.captured_bytes),
            forwarded: load(&self.forwarded),
            forwarded_bytes: load(&self.forwarded_bytes),
            dropped_by_rule: load(&self.dropped_by_rule),
            cut: load(&self.cut),
            queue_dropped: load(&self.queue_dropped),
            kernel_dropped: load(&self.kernel_dropped),
            if_dropped: load(&self.if_dropped),
            link_bytes: load(&self.link_bytes),
            wire_mbps: 0.0,
            wire_mbps_peak: 0.0,
            link_mbps: 0.0,
            link_mbps_peak: 0.0,
            rules: rules
                .iter()
                .enumerate()
                .map(|(i, r)| RuleCounters {
                    rule: r.text.clone(),
                    packets: load(&self.rule_packets[i]),
                    wire_bytes: load(&self.rule_bytes[i]),
                })
                .collect(),
            error: self.error.lock().ok().and_then(|e| e.clone()),
        }
    }
}

struct Batch {
    body: Vec<u8>,
    packets: u64,
    /// Captured bytes of the packets (the body without per-packet headers).
    bytes: u64,
}

/// A running capture on the relay; dropping it stops it.
pub struct CaptureRunner {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

/// What `CaptureStart` answers with.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CaptureStarted {
    pub link_type: i32,
    pub warnings: Vec<String>,
}

type Writer = Arc<Mutex<BufWriter<TcpStream>>>;

fn send_record(writer: &Writer, kind: Kind, body: &[u8], link: &AtomicU64) -> bool {
    let Ok(mut w) = writer.lock() else {
        return false;
    };
    let ok = wire::write_record(&mut *w, kind, 0, body).is_ok() && w.flush().is_ok();
    if ok {
        link.fetch_add((wire::HEADER_LEN + body.len()) as u64, Ordering::Relaxed);
    }
    ok
}

impl CaptureRunner {
    /// Parses the rules, opens the interface and starts streaming to `writer`.
    pub fn start(
        request: &CaptureRequest,
        writer: Writer,
        log: fn(&str),
    ) -> Result<(Self, CaptureStarted), (ErrorCode, String)> {
        let rules = reduce::parse_rules(&request.rules).map_err(|e| (ErrorCode::Capture, e))?;
        let filter = request
            .filter
            .as_deref()
            .map(str::trim)
            .filter(|f| !f.is_empty());
        let capture = radeau_livecap::LiveCapture::open_bulk(
            &request.interface,
            filter,
            Some(KERNEL_BUFFER),
            false,
        )
        .map_err(|e| {
            (
                ErrorCode::Capture,
                format!(
                    "capture on '{}': {} ({})",
                    request.interface,
                    e.message(),
                    e.remedy()
                ),
            )
        })?;
        let link_type = capture.datalink();
        if let radeau_livecap::LinkType::Other(v) = capture.link_type {
            return Err((
                ErrorCode::Capture,
                format!("unsupported data link {v} on '{}'", request.interface),
            ));
        }
        let started = CaptureStarted {
            link_type,
            warnings: capture.warnings.clone(),
        };
        let shared = Arc::new(Shared {
            rule_packets: rules.iter().map(|_| AtomicU64::new(0)).collect(),
            rule_bytes: rules.iter().map(|_| AtomicU64::new(0)).collect(),
            ..Shared::default()
        });
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel::<Batch>(QUEUE_BATCHES);
        let clock = Instant::now();
        let rules = Arc::new(rules);
        let mut threads = Vec::new();
        {
            let (shared, stop, rules) =
                (Arc::clone(&shared), Arc::clone(&stop), Arc::clone(&rules));
            threads.push(
                std::thread::Builder::new()
                    .name("relay-capture".into())
                    .spawn(move || capture_loop(capture, &rules, &shared, &stop, &tx, log))
                    .map_err(|e| (ErrorCode::Capture, e.to_string()))?,
            );
        }
        {
            let shared = Arc::clone(&shared);
            threads.push(
                std::thread::Builder::new()
                    .name("relay-capture-tx".into())
                    .spawn(move || sender_loop(&rx, &writer, &shared, &rules, clock))
                    .map_err(|e| (ErrorCode::Capture, e.to_string()))?,
            );
        }
        Ok((Self { stop, threads }, started))
    }

    /// Stops capturing, sends what was captured and a final status.
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for CaptureRunner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn capture_loop(
    mut capture: radeau_livecap::LiveCapture,
    rules: &[Rule],
    shared: &Shared,
    stop: &AtomicBool,
    tx: &SyncSender<Batch>,
    log: fn(&str),
) {
    let null_loopback = capture.link_type == radeau_livecap::LinkType::NullLoopback;
    let mut batch = Batch {
        body: Vec::with_capacity(BATCH_BYTES + 70_000),
        packets: 0,
        bytes: 0,
    };
    let mut batch_born = Instant::now();
    let mut last_stats = Instant::now();
    let mut converted = Vec::new();
    let flush = |batch: &mut Batch| {
        if batch.packets == 0 {
            return;
        }
        let full = std::mem::replace(
            batch,
            Batch {
                body: Vec::with_capacity(BATCH_BYTES + 70_000),
                packets: 0,
                bytes: 0,
            },
        );
        let n = full.packets;
        match tx.try_send(full) {
            Ok(()) => {}
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                shared.queue_dropped.fetch_add(n, Ordering::Relaxed);
            }
        }
    };
    while !stop.load(Ordering::Relaxed) {
        let got = capture.next_with(|ts_ns, orig_len, bytes| {
            let frame: &[u8] = if null_loopback {
                converted = radeau_livecap::null_loopback_to_ethernet(bytes.to_vec());
                &converted
            } else {
                bytes
            };
            // The loopback rewrite changes the captured length, not what was cut.
            let orig_len =
                (frame.len() as u32).saturating_add(orig_len.saturating_sub(bytes.len() as u32));
            shared.captured.fetch_add(1, Ordering::Relaxed);
            shared
                .captured_bytes
                .fetch_add(u64::from(orig_len), Ordering::Relaxed);
            match reduce::decide(rules, frame, orig_len) {
                Verdict::Drop { rule } => {
                    shared.dropped_by_rule.fetch_add(1, Ordering::Relaxed);
                    shared.rule_packets[rule].fetch_add(1, Ordering::Relaxed);
                    shared.rule_bytes[rule].fetch_add(u64::from(orig_len), Ordering::Relaxed);
                }
                Verdict::Send { len, rule } => {
                    if let Some(rule) = rule {
                        shared.rule_packets[rule].fetch_add(1, Ordering::Relaxed);
                        shared.rule_bytes[rule].fetch_add(u64::from(orig_len), Ordering::Relaxed);
                        if len < frame.len() {
                            shared.cut.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    let len = len.min(usize::from(u16::MAX));
                    wire::encode_packet(&mut batch.body, ts_ns, orig_len, &frame[..len]);
                    batch.packets += 1;
                    batch.bytes += len as u64;
                }
            }
        });
        match got {
            Ok(Some(())) => {
                if batch.packets == 1 {
                    batch_born = Instant::now();
                }
                if batch.body.len() >= BATCH_BYTES || batch_born.elapsed() >= BATCH_AGE {
                    flush(&mut batch);
                }
            }
            Ok(None) => flush(&mut batch),
            Err(e) => {
                log(&format!("capture failed: {e}"));
                if let Ok(mut slot) = shared.error.lock() {
                    *slot = Some(format!(
                        "{e} ({})",
                        radeau_livecap::capture_error_remedy(&e)
                    ));
                }
                break;
            }
        }
        if last_stats.elapsed() >= Duration::from_millis(wire::STATUS_INTERVAL_MS / 2) {
            last_stats = Instant::now();
            if let Ok(s) = capture.stats() {
                shared.kernel_dropped.store(s.drop, Ordering::Relaxed);
                shared.if_dropped.store(s.ifdrop, Ordering::Relaxed);
            }
        }
    }
    flush(&mut batch);
    if let Ok(s) = capture.stats() {
        shared.kernel_dropped.store(s.drop, Ordering::Relaxed);
        shared.if_dropped.store(s.ifdrop, Ordering::Relaxed);
    }
}

fn sender_loop(
    rx: &Receiver<Batch>,
    writer: &Writer,
    shared: &Shared,
    rules: &[Rule],
    started: Instant,
) {
    let status_every = Duration::from_millis(wire::STATUS_INTERVAL_MS);
    let mut last_status = Instant::now();
    let mut link_up = true;
    let mut rates = Rates::default();
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(batch) => {
                if link_up && !send_record(writer, Kind::Packets, &batch.body, &shared.link_bytes) {
                    link_up = false;
                }
                if link_up {
                    shared.forwarded.fetch_add(batch.packets, Ordering::Relaxed);
                    shared
                        .forwarded_bytes
                        .fetch_add(batch.bytes, Ordering::Relaxed);
                } else {
                    shared
                        .queue_dropped
                        .fetch_add(batch.packets, Ordering::Relaxed);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // The capture thread ended and every batch was sent.
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if link_up && last_status.elapsed() >= status_every {
            last_status = Instant::now();
            let mut snapshot = shared.snapshot(rules, started);
            rates.apply(&mut snapshot);
            let body = serde_json::to_vec(&snapshot).unwrap_or_default();
            link_up = send_record(writer, Kind::CaptureStatus, &body, &shared.link_bytes);
        }
    }
    if link_up {
        let mut snapshot = shared.snapshot(rules, started);
        rates.apply(&mut snapshot);
        snapshot.wire_mbps = 0.0;
        snapshot.link_mbps = 0.0;
        let body = serde_json::to_vec(&snapshot).unwrap_or_default();
        send_record(writer, Kind::CaptureStatus, &body, &shared.link_bytes);
    }
}

/// Rates over a sliding window of status snapshots (about one second).
#[derive(Default)]
struct Rates {
    /// (elapsed s, captured bytes, link bytes), oldest first.
    window: std::collections::VecDeque<(f64, u64, u64)>,
    wire_peak: f64,
    link_peak: f64,
}

impl Rates {
    #[allow(clippy::cast_precision_loss)] // byte counts far below 2^52
    fn apply(&mut self, c: &mut CaptureCounters) {
        self.window
            .push_back((c.elapsed_s, c.captured_bytes, c.link_bytes));
        while self.window.len() > 5 {
            self.window.pop_front();
        }
        if let (Some(first), Some(last)) = (self.window.front(), self.window.back()) {
            let dt = last.0 - first.0;
            if dt > 0.0 {
                c.wire_mbps = (last.1 - first.1) as f64 * 8.0 / dt / 1e6;
                c.link_mbps = (last.2 - first.2) as f64 * 8.0 / dt / 1e6;
            }
        }
        self.wire_peak = self.wire_peak.max(c.wire_mbps);
        self.link_peak = self.link_peak.max(c.link_mbps);
        c.wire_mbps_peak = self.wire_peak;
        c.link_mbps_peak = self.link_peak;
    }
}

/// One thing [`CaptureClient::next`] returns.
#[derive(Debug)]
pub enum CaptureEvent {
    Packet {
        ts_ns: u64,
        orig_len: u32,
        data: Vec<u8>,
    },
    /// Nothing arrived within the wait.
    Idle,
    /// The session is over (relay closed, error, stop answered).
    Ended(String),
}

/// RadEAU's end of a remote capture (CP-030): one connection, read with a
/// timeout, pings sent from the reading thread.
pub struct CaptureClient {
    address: String,
    stream: TcpStream,
    deframer: wire::Deframer,
    scratch: Vec<u8>,
    batch: Vec<u8>,
    at: usize,
    counters: Option<CaptureCounters>,
    last_ping: Instant,
    ended: Option<String>,
    started: CaptureStarted,
}

impl CaptureClient {
    /// Connects, says hello and starts the capture; errors are readable.
    pub fn start(
        address: &str,
        client_name: &str,
        request: &CaptureRequest,
        timeout: Duration,
    ) -> Result<Self, String> {
        // Fail on bad rules before touching the network.
        reduce::parse_rules(&request.rules)?;
        let addr = address
            .to_socket_addrs()
            .map_err(|e| format!("relay address '{address}': {e}"))?
            .next()
            .ok_or_else(|| format!("relay address '{address}' resolves to nothing"))?;
        let stream = TcpStream::connect_timeout(&addr, timeout).map_err(|e| {
            format!("connect to relay at {address}: {e} — is radeau-relay running there (or the SSH tunnel up)?")
        })?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|e| e.to_string())?;
        let mut client = Self {
            address: address.to_string(),
            stream,
            deframer: wire::Deframer::default(),
            scratch: vec![0; 256 * 1024],
            batch: Vec::new(),
            at: 0,
            counters: None,
            last_ping: Instant::now(),
            ended: None,
            started: CaptureStarted::default(),
        };
        client.write(Kind::Hello, 1, client_name.as_bytes())?;
        let hello = client.wait_answer(1, timeout)?;
        if hello.0 == Kind::Error {
            return Err(format!("relay refused: {}", hello.1));
        }
        let body = serde_json::to_vec(request).map_err(|e| e.to_string())?;
        client.write(Kind::CaptureStart, 2, &body)?;
        let (kind, text) = client.wait_answer(2, timeout)?;
        if kind == Kind::Error {
            return Err(format!("relay capture: {text}"));
        }
        client.started = serde_json::from_str(&text).unwrap_or_default();
        client
            .stream
            .set_read_timeout(Some(Duration::from_millis(100)))
            .map_err(|e| e.to_string())?;
        Ok(client)
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn started(&self) -> &CaptureStarted {
        &self.started
    }

    /// The latest counters the relay pushed.
    pub fn counters(&self) -> Option<&CaptureCounters> {
        self.counters.as_ref()
    }

    fn write(&mut self, kind: Kind, seq: u32, body: &[u8]) -> Result<(), String> {
        let mut out = Vec::with_capacity(wire::HEADER_LEN + body.len());
        wire::write_record(&mut out, kind, seq, body).map_err(|e| e.to_string())?;
        self.stream
            .write_all(&out)
            .map_err(|e| format!("relay at {}: {e}", self.address))
    }

    /// Waits for the `HelloAck`/`Ack`/`Error` answering `seq`, keeping
    /// anything else that arrives.
    fn wait_answer(&mut self, seq: u32, timeout: Duration) -> Result<(Kind, String), String> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.deframer.next_record() {
                Ok(Some(r)) => match r.kind {
                    Kind::HelloAck | Kind::Ack if r.seq == seq => {
                        let text = if r.kind == Kind::HelloAck {
                            String::from_utf8_lossy(r.body.get(1..).unwrap_or_default())
                                .into_owned()
                        } else {
                            String::from_utf8_lossy(&r.body).into_owned()
                        };
                        return Ok((r.kind, text));
                    }
                    Kind::Error => {
                        let e = wire::parse_error_body(&r.body);
                        return Ok((Kind::Error, e.message));
                    }
                    _ => continue,
                },
                Ok(None) => {}
                Err(e) => return Err(format!("relay: {e}")),
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "relay at {} did not answer in {timeout:?}",
                    self.address
                ));
            }
            match self.stream.read(&mut self.scratch) {
                Ok(0) => return Err(format!("relay at {} closed the connection", self.address)),
                Ok(n) => self.deframer.push(&self.scratch[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => return Err(format!("relay at {}: {e}", self.address)),
            }
        }
    }

    /// The next packet, waiting at most about 100 ms; pings the relay as a
    /// side effect so the session stays alive.
    pub fn next_event(&mut self) -> CaptureEvent {
        if let Some(reason) = &self.ended {
            return CaptureEvent::Ended(reason.clone());
        }
        if self.last_ping.elapsed() >= Duration::from_millis(wire::PING_INTERVAL_MS) {
            self.last_ping = Instant::now();
            if let Err(e) = self.write(Kind::Ping, 0, &[]) {
                return self.end(e);
            }
        }
        loop {
            if self.at < self.batch.len() {
                let next = wire::decode_packets(&self.batch[self.at..])
                    .next()
                    .map(|p| p.map(|p| (p.ts_ns, p.orig_len, p.data.to_vec())));
                return match next {
                    Some(Ok((ts_ns, orig_len, data))) => {
                        self.at += wire::PACKET_HEADER_LEN + data.len();
                        CaptureEvent::Packet {
                            ts_ns,
                            orig_len,
                            data,
                        }
                    }
                    Some(Err(e)) => self.end(format!("relay sent a bad batch: {e}")),
                    None => {
                        self.at = self.batch.len();
                        continue;
                    }
                };
            }
            match self.deframer.next_record() {
                Ok(Some(r)) => match r.kind {
                    Kind::Packets => {
                        self.batch = r.body;
                        self.at = 0;
                    }
                    Kind::CaptureStatus => {
                        if let Ok(c) = serde_json::from_slice::<CaptureCounters>(&r.body) {
                            if let Some(error) = &c.error {
                                let error = error.clone();
                                self.counters = Some(c);
                                return self.end(format!("relay capture failed: {error}"));
                            }
                            self.counters = Some(c);
                        }
                    }
                    Kind::Error => {
                        let e = wire::parse_error_body(&r.body);
                        return self.end(format!("relay: {}", e.message));
                    }
                    _ => {}
                },
                Ok(None) => match self.stream.read(&mut self.scratch) {
                    Ok(0) => {
                        return self.end(format!("relay at {} closed the connection", self.address))
                    }
                    Ok(n) => self.deframer.push(&self.scratch[..n]),
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        return CaptureEvent::Idle
                    }
                    Err(e) => return self.end(format!("relay at {}: {e}", self.address)),
                },
                Err(e) => return self.end(format!("relay: {e}")),
            }
        }
    }

    fn end(&mut self, reason: String) -> CaptureEvent {
        self.ended = Some(reason.clone());
        CaptureEvent::Ended(reason)
    }

    /// Asks the relay to stop and reads until its final counters arrive (at
    /// most `wait`), dropping packets still in flight.
    pub fn stop(&mut self, wait: Duration) {
        if self.ended.is_some() || self.write(Kind::CaptureStop, 3, &[]).is_err() {
            return;
        }
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            match self.deframer.next_record() {
                Ok(Some(r)) => match r.kind {
                    Kind::CaptureStatus => {
                        if let Ok(c) = serde_json::from_slice(&r.body) {
                            self.counters = Some(c);
                        }
                    }
                    Kind::Ack if r.seq == 3 => break,
                    Kind::Error => break,
                    _ => {}
                },
                Ok(None) => match self.stream.read(&mut self.scratch) {
                    Ok(n) if n > 0 => self.deframer.push(&self.scratch[..n]),
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    _ => break,
                },
                Err(_) => break,
            }
        }
        self.ended = Some("stopped".into());
    }
}

impl Drop for CaptureClient {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // CP-032: rates over the last second, peaks kept after the rate falls.
    #[test]
    #[allow(clippy::cast_sign_loss)]
    fn cp032_rates_follow_the_last_second_and_keep_the_peak() {
        let mut rates = Rates::default();
        let mut last = CaptureCounters::default();
        // 50 MB/s on the wire (400 Mbit/s), 6.25 MB/s on the link (50 Mbit/s).
        for i in 0..=8u32 {
            let t = f64::from(i) * 0.25;
            last = CaptureCounters {
                elapsed_s: t,
                captured_bytes: (t * 50e6) as u64,
                link_bytes: (t * 6.25e6) as u64,
                ..CaptureCounters::default()
            };
            rates.apply(&mut last);
        }
        assert!((last.wire_mbps - 400.0).abs() < 0.5, "{}", last.wire_mbps);
        assert!((last.link_mbps - 50.0).abs() < 0.5, "{}", last.link_mbps);
        // Traffic stops: the rate falls to 0 within a second, the peak stays.
        for i in 9..=13u32 {
            last = CaptureCounters {
                elapsed_s: f64::from(i) * 0.25,
                captured_bytes: last.captured_bytes,
                link_bytes: last.link_bytes,
                ..CaptureCounters::default()
            };
            rates.apply(&mut last);
        }
        assert!(last.wire_mbps.abs() < 1e-9);
        assert!((last.wire_mbps_peak - 400.0).abs() < 0.5);
    }
}
