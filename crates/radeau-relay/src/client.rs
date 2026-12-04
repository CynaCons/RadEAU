//! RadEAU's end of a relay session (RB-037): connect, load, start, forward
//! edits, and read back counters and errors.

use std::collections::HashMap;
use std::io::{BufReader, BufWriter, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::server::{Edit, StatusBody};
use crate::wire::{self, Kind, Mode, ReadError, RelayError};

/// How long a request waits for the relay's answer.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// A request's answer: `None` until it arrives.
type Answer = Option<Result<Vec<u8>, RelayError>>;

#[derive(Default)]
struct Shared {
    /// Answers to requests in flight, by seq.
    answers: Mutex<HashMap<u32, Answer>>,
    answered: Condvar,
    status: Mutex<Option<StatusBody>>,
    connected: AtomicBool,
    disconnect: Mutex<Option<String>>,
    /// Errors the relay reported outside any request (failed edits), plus suppressed ones.
    errors: AtomicU64,
    last_error: Mutex<Option<String>>,
}

pub struct RelayClient {
    address: String,
    mode: Mode,
    description: String,
    writer: Arc<Mutex<BufWriter<TcpStream>>>,
    stream: TcpStream,
    seq: AtomicU32,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

fn describe(e: &RelayError) -> String {
    let code = e
        .code
        .map_or_else(|| format!("code {}", e.raw_code), |c| format!("{c:?}"));
    if e.suppressed > 0 {
        format!("{} ({code}, +{} more)", e.message, e.suppressed)
    } else {
        format!("{} ({code})", e.message)
    }
}

impl RelayClient {
    /// Connects and says hello; fails with an explanation a user can act on.
    pub fn connect(address: &str, client_name: &str, timeout: Duration) -> Result<Self, String> {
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
        let mut writer = BufWriter::new(stream.try_clone().map_err(|e| e.to_string())?);
        wire::write_record(&mut writer, Kind::Hello, 0, client_name.as_bytes())
            .and_then(|()| writer.flush())
            .map_err(|e| format!("relay hello: {e}"))?;
        let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|e| e.to_string())?;
        let first = wire::read_record(&mut reader).map_err(|e| format!("relay hello: {e}"))?;
        let (mode, description) = match first.kind {
            Kind::HelloAck => {
                let mode = first
                    .body
                    .first()
                    .copied()
                    .and_then(Mode::from_u8)
                    .ok_or("relay hello: unknown mode")?;
                (mode, String::from_utf8_lossy(&first.body[1..]).into_owned())
            }
            Kind::Error => {
                return Err(format!(
                    "relay refused: {}",
                    describe(&wire::parse_error_body(&first.body))
                ))
            }
            other => return Err(format!("relay hello: unexpected {other:?}")),
        };
        stream.set_read_timeout(None).map_err(|e| e.to_string())?;

        let shared = Arc::new(Shared::default());
        shared.connected.store(true, Ordering::Release);
        let stop = Arc::new(AtomicBool::new(false));
        let writer = Arc::new(Mutex::new(writer));
        let mut threads = Vec::new();
        {
            let shared = Arc::clone(&shared);
            threads.push(
                std::thread::Builder::new()
                    .name("relay-client-rx".into())
                    .spawn(move || read_loop(&mut reader, &shared))
                    .map_err(|e| e.to_string())?,
            );
        }
        {
            let (shared, writer, stop) =
                (Arc::clone(&shared), Arc::clone(&writer), Arc::clone(&stop));
            threads.push(
                std::thread::Builder::new()
                    .name("relay-client-ping".into())
                    .spawn(move || {
                        let tick = Duration::from_millis(50);
                        let mut last = Instant::now();
                        while !stop.load(Ordering::Relaxed)
                            && shared.connected.load(Ordering::Acquire)
                        {
                            std::thread::sleep(tick);
                            if last.elapsed() >= Duration::from_millis(wire::PING_INTERVAL_MS) {
                                last = Instant::now();
                                let ok = writer.lock().is_ok_and(|mut w| {
                                    wire::write_record(&mut *w, Kind::Ping, 0, &[]).is_ok()
                                        && w.flush().is_ok()
                                });
                                if !ok {
                                    break;
                                }
                            }
                        }
                    })
                    .map_err(|e| e.to_string())?,
            );
        }
        Ok(Self {
            address: address.to_string(),
            mode,
            description,
            writer,
            stream,
            seq: AtomicU32::new(1),
            shared,
            stop,
            threads,
        })
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn connected(&self) -> bool {
        self.shared.connected.load(Ordering::Acquire)
    }

    /// Why the session ended, once it has.
    pub fn disconnect_reason(&self) -> Option<String> {
        self.shared.disconnect.lock().ok().and_then(|g| g.clone())
    }

    pub fn errors(&self) -> u64 {
        self.shared.errors.load(Ordering::Relaxed)
    }

    pub fn last_error(&self) -> Option<String> {
        self.shared.last_error.lock().ok().and_then(|g| g.clone())
    }

    /// The latest counters the relay pushed.
    pub fn status(&self) -> Option<StatusBody> {
        self.shared.status.lock().ok().and_then(|g| g.clone())
    }

    fn send(&self, kind: Kind, body: &[u8]) -> Result<(), String> {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        self.write(kind, seq, body)
    }

    fn write(&self, kind: Kind, seq: u32, body: &[u8]) -> Result<(), String> {
        if !self.connected() {
            return Err(format!(
                "relay at {} disconnected: {}",
                self.address,
                self.disconnect_reason().unwrap_or_default()
            ));
        }
        let mut w = self.writer.lock().map_err(|_| "relay writer poisoned")?;
        wire::write_record(&mut *w, kind, seq, body)
            .and_then(|()| w.flush())
            .map_err(|e| format!("relay at {}: {e}", self.address))
    }

    fn request(&self, kind: Kind, body: &[u8]) -> Result<Vec<u8>, String> {
        // Register before sending so a fast answer is not mistaken for unsolicited.
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        self.shared
            .answers
            .lock()
            .map_err(|_| "poisoned")?
            .insert(seq, None);
        if let Err(e) = self.write(kind, seq, body) {
            if let Ok(mut a) = self.shared.answers.lock() {
                a.remove(&seq);
            }
            return Err(e);
        }
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let mut answers = self.shared.answers.lock().map_err(|_| "poisoned")?;
        loop {
            if let Some(Some(_)) = answers.get(&seq) {
                return match answers.remove(&seq).flatten() {
                    Some(Ok(body)) => Ok(body),
                    Some(Err(e)) => Err(format!("relay: {}", describe(&e))),
                    None => Err("relay: lost answer".into()),
                };
            }
            if !self.connected() {
                answers.remove(&seq);
                return Err(format!(
                    "relay at {} disconnected: {}",
                    self.address,
                    self.disconnect_reason().unwrap_or_default()
                ));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                answers.remove(&seq);
                return Err(format!(
                    "relay at {} did not answer {kind:?} in {REQUEST_TIMEOUT:?}",
                    self.address
                ));
            }
            answers = self
                .shared
                .answered
                .wait_timeout(answers, left.min(Duration::from_millis(100)))
                .map_err(|_| "poisoned")?
                .0;
        }
    }

    /// Loads a config; returns the relay's warnings (messages it cannot send in its mode, …).
    pub fn load(&self, config_json: &str) -> Result<Vec<String>, String> {
        let body = self.request(Kind::Load, config_json.as_bytes())?;
        let ack: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        Ok(ack["warnings"]
            .as_array()
            .map(|w| {
                w.iter()
                    .filter_map(|s| s.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default())
    }

    pub fn start(&self) -> Result<(), String> {
        if let Ok(mut s) = self.shared.status.lock() {
            *s = None;
        }
        self.request(Kind::Start, &[]).map(drop)
    }

    pub fn stop(&self) -> Result<(), String> {
        self.request(Kind::Stop, &[]).map(drop)
    }

    /// Forwards a live edit; a failure comes back asynchronously as an error count.
    pub fn edit(&self, edit: &Edit) -> Result<(), String> {
        let body = serde_json::to_vec(edit).map_err(|e| e.to_string())?;
        self.send(Kind::Edit, &body)
    }
}

impl Drop for RelayClient {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn read_loop(reader: &mut BufReader<TcpStream>, shared: &Shared) {
    let reason = loop {
        match wire::read_record(reader) {
            Ok(record) => match record.kind {
                Kind::Status => {
                    if let Ok(status) = serde_json::from_slice::<StatusBody>(&record.body) {
                        if let Ok(mut s) = shared.status.lock() {
                            *s = Some(status);
                        }
                    }
                }
                Kind::Ack | Kind::Error => {
                    let answer = if record.kind == Kind::Ack {
                        Ok(record.body)
                    } else {
                        Err(wire::parse_error_body(&record.body))
                    };
                    let Ok(mut answers) = shared.answers.lock() else {
                        break "poisoned".into();
                    };
                    match answers.get_mut(&record.seq) {
                        Some(slot @ None) => {
                            *slot = Some(answer);
                            shared.answered.notify_all();
                        }
                        _ => {
                            if let Err(e) = answer {
                                shared
                                    .errors
                                    .fetch_add(1 + u64::from(e.suppressed), Ordering::Relaxed);
                                if let Ok(mut last) = shared.last_error.lock() {
                                    *last = Some(describe(&e));
                                }
                            }
                        }
                    }
                }
                _ => {}
            },
            Err(ReadError::Closed) => break "relay closed the connection".to_string(),
            Err(e) => break e.to_string(),
        }
    };
    if let Ok(mut d) = shared.disconnect.lock() {
        d.get_or_insert(reason);
    }
    shared.connected.store(false, Ordering::Release);
    shared.answered.notify_all();
}
