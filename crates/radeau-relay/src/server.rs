//! The relay side of a session (RB-031, RB-034..RB-036): one client at a time loads a
//! rest-bus config, and the relay runs the schedule on its own clock with the
//! same engine RadEAU uses, applying live edits as they arrive.

use std::io::{BufReader, BufWriter, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use radeau_restbus::{config::RestbusConfig, Engine};
use serde::{Deserialize, Serialize};

use crate::capture::{CaptureRequest, CaptureRunner};
use crate::net::{classify, Output, Policy};
use crate::wire::{self, ErrorCode, Kind, ReadError, Record};

/// Sleep at most this long between schedule checks, so edits and stop apply promptly.
const MAX_SLEEP: Duration = Duration::from_millis(5);
/// Below this remaining time the loop yields instead of sleeping (OS timer granularity).
#[cfg(windows)]
const SPIN_NS: u64 = 1_500_000;
// MO-001: macOS sleeps precisely once the loop has asked for precise
// wake-ups, and a longer spin would overrun its 0.5 ms computation budget.
#[cfg(not(windows))]
const SPIN_NS: u64 = 200_000;

type Writer = Arc<Mutex<BufWriter<TcpStream>>>;

/// Shared by every session of one relay process.
pub struct Relay {
    output: Arc<Mutex<Output>>,
    policy: Policy,
    description: String,
    /// One rest-bus client at a time (RB-035), claimed by its first `Load`.
    restbus_busy: AtomicBool,
    /// One capture client at a time (CP-030), claimed by `CaptureStart`.
    capture_busy: AtomicBool,
    sessions: std::sync::atomic::AtomicUsize,
    /// `--no-capture` turns remote capture off (CP-030).
    capture_allowed: bool,
    log: fn(&str),
}

/// Connections served at once: a rest-bus and a capture client, plus room for
/// a late one to be told the relay is busy.
const MAX_SESSIONS: usize = 4;

impl Relay {
    pub fn new(output: Output, policy: Policy, description: String, log: fn(&str)) -> Arc<Self> {
        Self::with_capture(output, policy, description, log, true)
    }

    /// Like [`new`](Self::new); `capture_allowed: false` refuses `CaptureStart`.
    pub fn with_capture(
        output: Output,
        policy: Policy,
        description: String,
        log: fn(&str),
        capture_allowed: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            output: Arc::new(Mutex::new(output)),
            policy,
            description,
            restbus_busy: AtomicBool::new(false),
            capture_busy: AtomicBool::new(false),
            sessions: std::sync::atomic::AtomicUsize::new(0),
            capture_allowed,
            log,
        })
    }

    /// Accepts clients until the listener fails. One rest-bus client and one
    /// capture client at a time: a second one gets a `Busy` error when it
    /// loads or starts capturing (RB-035, CP-030).
    pub fn serve(self: &Arc<Self>, listener: &TcpListener) -> std::io::Result<()> {
        loop {
            let (stream, peer) = listener.accept()?;
            if self.sessions.fetch_add(1, Ordering::AcqRel) >= MAX_SESSIONS {
                self.sessions.fetch_sub(1, Ordering::AcqRel);
                (self.log)(&format!("{peer}: refused, too many clients"));
                let mut w = BufWriter::new(stream);
                let _ = wire::write_record(
                    &mut w,
                    Kind::Error,
                    0,
                    &wire::error_body(ErrorCode::Busy, 0, "too many clients on the relay"),
                );
                let _ = w.flush();
                continue;
            }
            let relay = Arc::clone(self);
            std::thread::Builder::new()
                .name("relay-session".into())
                .spawn(move || {
                    (relay.log)(&format!("{peer}: connected"));
                    let reason = relay.session(stream, peer);
                    (relay.log)(&format!(
                        "{peer}: session ended ({reason}); schedule stopped"
                    ));
                    relay.sessions.fetch_sub(1, Ordering::AcqRel);
                })?;
        }
    }

    fn session(&self, stream: TcpStream, peer: SocketAddr) -> String {
        let _ = stream.set_nodelay(true);
        // RB-035: silence for IDLE_TIMEOUT stops the schedule (the client pings every second).
        let _ = stream.set_read_timeout(Some(Duration::from_millis(wire::IDLE_TIMEOUT_MS)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        let Ok(write_half) = stream.try_clone() else {
            return "socket clone failed".into();
        };
        let writer: Writer = Arc::new(Mutex::new(BufWriter::new(write_half)));
        let mut reader = BufReader::new(stream);
        let mut session = Session {
            relay: self,
            writer: Arc::clone(&writer),
            loaded: None,
            runner: None,
            holds_restbus: false,
            capture: None,
        };
        let reason = loop {
            match wire::read_record(&mut reader) {
                Ok(record) => {
                    if let Err(reason) = session.handle(&record, peer) {
                        break reason;
                    }
                }
                Err(ReadError::Closed) => break "client closed".into(),
                Err(ReadError::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    break format!("no record for {} ms", wire::IDLE_TIMEOUT_MS);
                }
                Err(ReadError::Io(e)) => break e.to_string(),
                Err(ReadError::Invalid { code, message }) => {
                    session.reply_error(0, code, &message);
                    break message;
                }
            }
        };
        session.stop_runner();
        session.stop_capture();
        if session.holds_restbus {
            self.restbus_busy.store(false, Ordering::Release);
        }
        reason
    }
}

struct Loaded {
    config: RestbusConfig,
    engine: Arc<Mutex<Engine>>,
}

struct Runner {
    stop: Arc<AtomicBool>,
    clock: Instant,
    threads: Vec<JoinHandle<()>>,
}

struct Session<'a> {
    relay: &'a Relay,
    writer: Writer,
    loaded: Option<Loaded>,
    runner: Option<Runner>,
    holds_restbus: bool,
    capture: Option<CaptureRunner>,
}

/// A live edit, as RadEAU forwards it (RB-034).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Edit {
    #[serde(rename_all = "camelCase")]
    Update {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        enabled: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cycle_ms: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pdu: Option<usize>,
    },
    Send {
        name: String,
    },
    /// RB-020 on a relay: set one signal by physical value or value-table label.
    #[serde(rename_all = "camelCase")]
    Signal {
        name: String,
        signal: String,
        value: radeau_restbus::SignalInput,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pdu: Option<usize>,
    },
}

/// Per-message counters the relay pushes in `Status` records, in config order.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Counters {
    pub sent: u64,
    pub errors: u64,
    pub missed: u64,
    pub late_max_us: f64,
    pub late_mean_us: f64,
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StatusBody {
    pub elapsed_s: f64,
    pub messages: Vec<Counters>,
}

fn status_body(engine: &Mutex<Engine>, clock: Instant) -> Vec<u8> {
    let status = engine.lock().map(|e| e.status()).ok();
    let messages = status
        .into_iter()
        .flatten()
        .map(|m| Counters {
            sent: m.sent,
            errors: m.errors,
            missed: m.missed,
            late_max_us: m.late_max_us,
            late_mean_us: m.late_mean_us,
            last_error: m.last_error,
        })
        .collect();
    serde_json::to_vec(&StatusBody {
        elapsed_s: clock.elapsed().as_secs_f64(),
        messages,
    })
    .unwrap_or_default()
}

fn send_record(writer: &Writer, kind: Kind, seq: u32, body: &[u8]) -> bool {
    let Ok(mut w) = writer.lock() else {
        return false;
    };
    wire::write_record(&mut *w, kind, seq, body).is_ok() && w.flush().is_ok()
}

fn elapsed_ns(origin: Instant) -> u64 {
    origin.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
}

/// The relay's timing loop: sleep until shortly before the next deadline, then
/// yield-spin, then send everything due (same shape as RadEAU's RB-015 loop).
fn run_loop(engine: &Mutex<Engine>, output: &Mutex<Output>, stop: &AtomicBool, clock: Instant) {
    // MO-001: macOS coalesces the timers of ordinary threads.
    radeau_restbus::timing::precise_wakeups();
    while !stop.load(Ordering::Relaxed) {
        let now = elapsed_ns(clock);
        let due = engine.lock().ok().and_then(|e| e.next_due());
        match due {
            Some(due) if due <= now => {
                if let (Ok(mut e), Ok(mut out)) = (engine.lock(), output.lock()) {
                    e.poll(now, |frame| out.send(frame));
                }
            }
            Some(due) => {
                let remaining = due - now;
                if remaining > SPIN_NS {
                    std::thread::sleep(
                        Duration::from_nanos(remaining - SPIN_NS / 2).min(MAX_SLEEP),
                    );
                } else {
                    std::thread::yield_now();
                }
            }
            None => std::thread::sleep(MAX_SLEEP),
        }
    }
}

impl Session<'_> {
    fn reply_error(&self, seq: u32, code: ErrorCode, message: &str) {
        send_record(
            &self.writer,
            Kind::Error,
            seq,
            &wire::error_body(code, 0, message),
        );
    }

    fn ack(&self, seq: u32, body: &[u8]) {
        send_record(&self.writer, Kind::Ack, seq, body);
    }

    fn handle(&mut self, record: &Record, peer: SocketAddr) -> Result<(), String> {
        let seq = record.seq;
        match record.kind {
            Kind::Hello => {
                let name = String::from_utf8_lossy(&record.body);
                (self.relay.log)(&format!("{peer}: hello from {name}"));
                let mode = self
                    .relay
                    .output
                    .lock()
                    .map(|o| o.mode())
                    .map_err(|_| "poisoned")?;
                send_record(
                    &self.writer,
                    Kind::HelloAck,
                    seq,
                    &wire::hello_ack_body(mode, &self.relay.description),
                );
            }
            Kind::Load if !self.claim_restbus() => {
                self.reply_error(
                    seq,
                    ErrorCode::Busy,
                    "another client holds the relay's rest-bus",
                );
            }
            Kind::Load => match self.load(&record.body) {
                Ok(body) => self.ack(seq, &body),
                Err((code, message)) => {
                    (self.relay.log)(&format!("{peer}: load refused: {message}"));
                    self.reply_error(seq, code, &message);
                }
            },
            Kind::Start => match self.start() {
                Ok(()) => {
                    (self.relay.log)(&format!("{peer}: schedule started"));
                    self.ack(seq, &[]);
                }
                Err(message) => self.reply_error(seq, ErrorCode::State, &message),
            },
            Kind::Stop => {
                self.stop_runner();
                (self.relay.log)(&format!("{peer}: schedule stopped"));
                self.ack(seq, &[]);
            }
            Kind::Edit => {
                if let Err(message) = self.edit(&record.body) {
                    self.reply_error(seq, ErrorCode::Edit, &message);
                }
            }
            Kind::Ping => {}
            Kind::CaptureStart => match self.start_capture(&record.body) {
                Ok(body) => {
                    (self.relay.log)(&format!("{peer}: capture started"));
                    self.ack(seq, &body);
                }
                Err((code, message)) => {
                    (self.relay.log)(&format!("{peer}: capture refused: {message}"));
                    self.reply_error(seq, code, &message);
                }
            },
            Kind::CaptureStop => {
                self.stop_capture();
                (self.relay.log)(&format!("{peer}: capture stopped"));
                self.ack(seq, &[]);
            }
            Kind::HelloAck
            | Kind::Ack
            | Kind::Status
            | Kind::Error
            | Kind::Packets
            | Kind::CaptureStatus => {
                let message = format!("unexpected {:?} record from the client", record.kind);
                self.reply_error(seq, ErrorCode::BadRecord, &message);
                return Err(message);
            }
        }
        Ok(())
    }

    fn claim_restbus(&mut self) -> bool {
        if !self.holds_restbus && !self.relay.restbus_busy.swap(true, Ordering::AcqRel) {
            self.holds_restbus = true;
        }
        self.holds_restbus
    }

    /// CP-030: start capturing on the relay's interface for this client.
    fn start_capture(&mut self, body: &[u8]) -> Result<Vec<u8>, (ErrorCode, String)> {
        if !self.relay.capture_allowed {
            return Err((
                ErrorCode::Capture,
                "remote capture is turned off on this relay (--no-capture)".into(),
            ));
        }
        if self.capture.is_some() {
            return Err((ErrorCode::State, "capture already running".into()));
        }
        let request: CaptureRequest = serde_json::from_slice(body)
            .map_err(|e| (ErrorCode::Capture, format!("bad capture request: {e}")))?;
        if self.relay.capture_busy.swap(true, Ordering::AcqRel) {
            return Err((
                ErrorCode::Busy,
                "another client is capturing through the relay".into(),
            ));
        }
        match CaptureRunner::start(&request, Arc::clone(&self.writer), self.relay.log) {
            Ok((runner, started)) => {
                self.capture = Some(runner);
                Ok(serde_json::to_vec(&started).unwrap_or_default())
            }
            Err(e) => {
                self.relay.capture_busy.store(false, Ordering::Release);
                Err(e)
            }
        }
    }

    fn stop_capture(&mut self) {
        if let Some(runner) = self.capture.take() {
            runner.stop();
            self.relay.capture_busy.store(false, Ordering::Release);
        }
    }

    /// RB-031/RB-036: compile the config with the shared engine, refuse group
    /// destinations the operator did not allow, open the UDP sockets.
    fn load(&mut self, body: &[u8]) -> Result<Vec<u8>, (ErrorCode, String)> {
        if self.runner.is_some() {
            return Err((
                ErrorCode::State,
                "stop the schedule before loading another config".into(),
            ));
        }
        let text = std::str::from_utf8(body)
            .map_err(|_| (ErrorCode::Config, "config is not UTF-8".into()))?;
        let joined = |problems: Vec<radeau_restbus::Problem>| {
            problems
                .iter()
                .map(|p| format!("{}: {}", p.path, p.message))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let config = radeau_restbus::parse(text).map_err(|p| (ErrorCode::Config, joined(p)))?;
        let engine = Engine::new(&config).map_err(|p| (ErrorCode::Config, joined(p)))?;
        let names: Vec<String> = engine.messages().map(|m| m.name.clone()).collect();
        let mut refused: Option<(ErrorCode, Vec<String>, &str)> = None;
        for (idx, name) in names.iter().enumerate() {
            let Some(info) = classify(engine.frame(idx)) else {
                continue;
            };
            if let Some((code, why)) = self.relay.policy.refusal(&info) {
                let entry = refused.get_or_insert((code, Vec::new(), why));
                if entry.0 == code {
                    entry.1.push(name.clone());
                }
            }
        }
        if let Some((code, list, why)) = refused {
            return Err((code, format!("{why}: {}", list.join(", "))));
        }
        let warnings = self
            .relay
            .output
            .lock()
            .map_err(|_| (ErrorCode::State, "output poisoned".into()))?
            .prepare(
                names
                    .iter()
                    .enumerate()
                    .map(|(i, n)| (n.as_str(), engine.frame(i))),
            );
        let ack = serde_json::json!({ "messages": names.len(), "warnings": warnings });
        self.loaded = Some(Loaded {
            config,
            engine: Arc::new(Mutex::new(engine)),
        });
        Ok(serde_json::to_vec(&ack).unwrap_or_default())
    }

    fn start(&mut self) -> Result<(), String> {
        if self.runner.is_some() {
            return Err("schedule already running".into());
        }
        let loaded = self
            .loaded
            .as_ref()
            .ok_or("load a config before starting")?;
        let engine = Arc::clone(&loaded.engine);
        engine.lock().map_err(|_| "engine poisoned")?.start(0);
        let clock = Instant::now();
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        {
            let (engine, output, stop) = (
                Arc::clone(&engine),
                Arc::clone(&self.relay.output),
                Arc::clone(&stop),
            );
            threads.push(
                std::thread::Builder::new()
                    .name("relay-tx".into())
                    .spawn(move || run_loop(&engine, &output, &stop, clock))
                    .map_err(|e| e.to_string())?,
            );
        }
        {
            let (engine, writer, stop) = (
                Arc::clone(&engine),
                Arc::clone(&self.writer),
                Arc::clone(&stop),
            );
            threads.push(
                std::thread::Builder::new()
                    .name("relay-status".into())
                    .spawn(move || {
                        while !stop.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(wire::STATUS_INTERVAL_MS));
                            if !send_record(&writer, Kind::Status, 0, &status_body(&engine, clock))
                            {
                                break;
                            }
                        }
                    })
                    .map_err(|e| e.to_string())?,
            );
        }
        self.runner = Some(Runner {
            stop,
            clock,
            threads,
        });
        Ok(())
    }

    fn stop_runner(&mut self) {
        if let Some(runner) = self.runner.take() {
            runner.stop.store(true, Ordering::Relaxed);
            for t in runner.threads {
                let _ = t.join();
            }
            if let Some(loaded) = &self.loaded {
                if let Ok(mut e) = loaded.engine.lock() {
                    e.stop();
                }
                // A final status so the client sees the last counters.
                send_record(
                    &self.writer,
                    Kind::Status,
                    0,
                    &status_body(&loaded.engine, runner.clock),
                );
            }
        }
    }

    /// RB-034: the same live edits as the local rest-bus, applied on the relay's clock.
    fn edit(&mut self, body: &[u8]) -> Result<(), String> {
        let edit: Edit = serde_json::from_slice(body).map_err(|e| format!("bad edit: {e}"))?;
        let loaded = self.loaded.as_ref().ok_or("no config loaded")?;
        let now = self.runner.as_ref().map_or(0, |r| elapsed_ns(r.clock));
        let mut e = loaded.engine.lock().map_err(|_| "engine poisoned")?;
        match edit {
            Edit::Update {
                name,
                enabled,
                cycle_ms,
                payload,
                pdu,
            } => {
                let idx = e
                    .index_of(&name)
                    .ok_or_else(|| format!("no message named '{name}'"))?;
                if let Some(payload) = payload {
                    e.set_payload(&loaded.config, idx, pdu, &payload)?;
                }
                if let Some(cycle) = cycle_ms {
                    e.set_cycle(idx, cycle, now)?;
                }
                if let Some(enabled) = enabled {
                    e.set_enabled(idx, enabled, now);
                }
            }
            Edit::Signal {
                name,
                signal,
                value,
                pdu,
            } => {
                let idx = e
                    .index_of(&name)
                    .ok_or_else(|| format!("no message named '{name}'"))?;
                e.set_signal(&loaded.config, idx, pdu, &signal, &value)?;
            }
            Edit::Send { name } => {
                if self.runner.is_none() {
                    return Err("start the schedule first".into());
                }
                let idx = e
                    .index_of(&name)
                    .ok_or_else(|| format!("no message named '{name}'"))?;
                e.trigger(idx, now);
            }
        }
        Ok(())
    }
}
