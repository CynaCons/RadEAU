//! Rest-bus runner (docs/SRS_restbus.md): loads a rest-bus config, owns the
//! transmit path and the timing loop, and publishes decode hints for the trace.
//!
//! The engine (`radeau-restbus`) is pure; this module adds the clock, the
//! sinks and the shared state behind the Tauri commands and automation methods.

use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::host::Engine as App;
use radeau_restbus::{
    config::RestbusConfig, DecodeHints, Engine, MessageSignals, MessageStatus, Problem, SignalInput,
};
use serde::{Deserialize, Serialize};

/// Frames the virtual bus buffers for its capture reader before counting drops.
const VIRTUAL_BUS_CAPACITY: usize = 65_536;
/// Sleep at most this long between schedule checks, so edits and stop apply promptly.
const MAX_SLEEP: Duration = Duration::from_millis(5);
/// Below this remaining time the runner yields instead of sleeping (OS timer granularity).
#[cfg(any(windows, target_os = "macos"))]
const SPIN_NS: u64 = 1_500_000;
#[cfg(not(any(windows, target_os = "macos")))]
const SPIN_NS: u64 = 200_000;
/// Recently transmitted frame signatures kept for TX tagging on live capture.
const TX_SIGNATURE_CAP: usize = 16_384;
/// Bytes of each frame that form its TX signature (trailing zeros trimmed: padding-proof).
const TX_SIGNATURE_BYTES: usize = 128;

// ---------------------------------------------------------------- shared hubs

static DECODE_HINTS: RwLock<Option<Arc<DecodeHints>>> = RwLock::new(None);

/// Decode hints of the loaded rest-bus config, for the trace dissector (SP-023..025).
pub fn decode_hints() -> Option<Arc<DecodeHints>> {
    DECODE_HINTS.read().ok().and_then(|g| g.clone())
}

/// Set while loaded hints name NM or PDU-container ports, so the per-frame
/// classifier pays for the lock only when a rest-bus config is in play.
static HINT_PORTS_ACTIVE: AtomicBool = AtomicBool::new(false);

/// SP-024: UDP ports a loaded rest-bus config marks as UdpNm or SoAd PDU
/// containers. Their payloads can pass the SOME/IP plausibility check, so the
/// trace classifier must not label them SOME/IP.
pub fn is_autosar_udp_port(src: u16, dst: u16) -> bool {
    if !HINT_PORTS_ACTIVE.load(Ordering::Relaxed) {
        return false;
    }
    decode_hints().is_some_and(|h| h.is_nm_port(src, dst) || h.is_pdu_port(src, dst))
}

fn set_decode_hints(hints: Option<DecodeHints>) {
    HINT_PORTS_ACTIVE.store(
        hints
            .as_ref()
            .is_some_and(|h| !h.nm_ports.is_empty() || !h.pdu_ports.is_empty()),
        Ordering::Relaxed,
    );
    if let Ok(mut g) = DECODE_HINTS.write() {
        *g = hints.map(Arc::new);
    }
}

/// The in-process "virtual bus" (RB-013): the rest-bus runner writes, the
/// `virtual` capture source reads, so transmitted frames reach the trace
/// without a NIC.
/// A timestamped wire frame on the virtual bus.
type BusFrame = (u64, Vec<u8>);

struct VirtualBus {
    tx: Mutex<Option<(u64, SyncSender<BusFrame>)>>,
    next_id: AtomicU64,
    dropped: AtomicU64,
    unobserved: AtomicU64,
}

static VIRTUAL_BUS: VirtualBus = VirtualBus {
    tx: Mutex::new(None),
    next_id: AtomicU64::new(1),
    dropped: AtomicU64::new(0),
    unobserved: AtomicU64::new(0),
};

/// Reader end of the virtual bus, owned by the capture source.
pub struct VirtualBusReader {
    id: u64,
    pub rx: Receiver<BusFrame>,
}

impl Drop for VirtualBusReader {
    fn drop(&mut self) {
        if let Ok(mut tx) = VIRTUAL_BUS.tx.lock() {
            if tx.as_ref().is_some_and(|(id, _)| *id == self.id) {
                *tx = None;
            }
        }
    }
}

pub fn attach_virtual_reader() -> VirtualBusReader {
    let (tx, rx) = std::sync::mpsc::sync_channel(VIRTUAL_BUS_CAPACITY);
    let id = VIRTUAL_BUS.next_id.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut slot) = VIRTUAL_BUS.tx.lock() {
        *slot = Some((id, tx));
    }
    VirtualBusReader { id, rx }
}

/// AU-034: a node plane frame onto the virtual bus, stamped `ts_ns`
/// (wall clock). Fails when no `virtual` capture reads the bus or it is full.
pub fn virtual_bus_send(ts_ns: u64, frame: &[u8]) -> Result<(), String> {
    let guard = VIRTUAL_BUS
        .tx
        .lock()
        .map_err(|_| "virtual bus poisoned".to_string())?;
    let Some((_, tx)) = guard.as_ref() else {
        return Err("no virtual capture reads the virtual bus".into());
    };
    match tx.try_send((ts_ns, frame.to_vec())) {
        Ok(()) => Ok(()),
        Err(TrySendError::Full(_)) => {
            VIRTUAL_BUS.dropped.fetch_add(1, Ordering::Relaxed);
            Err("virtual bus full".into())
        }
        Err(TrySendError::Disconnected(_)) => Err("virtual bus closed".into()),
    }
}

fn virtual_observed() -> bool {
    VIRTUAL_BUS.tx.lock().map(|g| g.is_some()).unwrap_or(false)
}

/// Signatures of frames this app transmitted (RB-014): a live capture on the
/// same NIC sees them again and tags them TX instead of RX.
struct TxSignatures {
    active: AtomicBool,
    ring: Mutex<(VecDeque<u64>, HashMap<u64, u32>)>,
}

static TX_SIGNATURES: std::sync::LazyLock<TxSignatures> =
    std::sync::LazyLock::new(|| TxSignatures {
        active: AtomicBool::new(false),
        ring: Mutex::new((VecDeque::with_capacity(TX_SIGNATURE_CAP), HashMap::new())),
    });

fn signature(frame: &[u8]) -> u64 {
    let head = &frame[..frame.len().min(TX_SIGNATURE_BYTES)];
    let end = head.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    head[..end].hash(&mut hasher);
    hasher.finish()
}

fn note_tx(frame: &[u8]) {
    let sig = signature(frame);
    if let Ok(mut guard) = TX_SIGNATURES.ring.lock() {
        let (order, counts) = &mut *guard;
        if order.len() == TX_SIGNATURE_CAP {
            if let Some(old) = order.pop_front() {
                if let Some(c) = counts.get_mut(&old) {
                    *c -= 1;
                    if *c == 0 {
                        counts.remove(&old);
                    }
                }
            }
        }
        order.push_back(sig);
        *counts.entry(sig).or_insert(0) += 1;
    }
}

/// True (once per transmission) when a captured frame is one we sent.
pub fn take_tx_signature(frame: &[u8]) -> bool {
    if !TX_SIGNATURES.active.load(Ordering::Relaxed) {
        return false;
    }
    let sig = signature(frame);
    let Ok(mut guard) = TX_SIGNATURES.ring.lock() else {
        return false;
    };
    let (_, counts) = &mut *guard;
    match counts.get_mut(&sig) {
        Some(c) if *c > 0 => {
            *c -= 1;
            true
        }
        _ => false,
    }
}

/// Log through the app log; silent in unit tests, which share the global logger
/// with the log module's own line-counting tests.
fn rb_log(level: crate::log::Level, area: &str, message: &str, data: serde_json::Value) {
    #[cfg(not(test))]
    crate::log::log(level, area, message, data);
    #[cfg(test)]
    let _ = (level, area, message, data);
}

// ---------------------------------------------------------------- runner

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RestbusTarget {
    /// In-process virtual bus feeding the `virtual` capture source.
    Virtual,
    /// A NIC through Npcap/libpcap.
    #[serde(rename_all = "camelCase")]
    Interface { interface_id: String },
    /// RB-037: a `radeau-relay` on another host (`host:port`, usually an SSH
    /// tunnel on loopback) runs the schedule on its own clock.
    Remote { address: String },
}

/// How long connecting to a relay may take before start fails.
const RELAY_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

enum Sink {
    Virtual { epoch_ns: u64 },
    Pcap(radeau_livecap::Injector),
}

impl Sink {
    fn send(&mut self, frame: &[u8], now_ns: u64) -> Result<(), String> {
        match self {
            Sink::Virtual { epoch_ns } => {
                let Ok(guard) = VIRTUAL_BUS.tx.lock() else {
                    return Err("virtual bus poisoned".into());
                };
                match guard.as_ref() {
                    None => {
                        VIRTUAL_BUS.unobserved.fetch_add(1, Ordering::Relaxed);
                        Ok(())
                    }
                    Some((_, tx)) => match tx.try_send((*epoch_ns + now_ns, frame.to_vec())) {
                        Ok(()) | Err(TrySendError::Disconnected(_)) => Ok(()),
                        Err(TrySendError::Full(_)) => {
                            VIRTUAL_BUS.dropped.fetch_add(1, Ordering::Relaxed);
                            Ok(())
                        }
                    },
                }
            }
            Sink::Pcap(injector) => {
                note_tx(frame);
                injector.send(frame)
            }
        }
    }
}

struct Runner {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// RB-037: the relay session when the target is remote (no local thread then).
    remote: Option<Arc<radeau_relay::client::RelayClient>>,
    remote_warnings: Vec<String>,
    target: RestbusTarget,
    started: Instant,
    clock: Instant,
}

struct Loaded {
    config: RestbusConfig,
    source: String,
    engine: Arc<Mutex<Engine>>,
}

#[derive(Default)]
pub struct RestbusState {
    loaded: Mutex<Option<Loaded>>,
    runner: Mutex<Option<Runner>>,
    /// (when, frames sent then, last computed rate)
    rate_sample: Mutex<Option<(Instant, u64, f64)>>,
    /// Final relay counters of the last remote run, cleared on the next start or load.
    last_remote: Mutex<Option<(radeau_relay::server::StatusBody, RemoteStatus)>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestbusStatus {
    pub loaded: bool,
    pub name: Option<String>,
    pub source: Option<String>,
    pub running: bool,
    pub target: Option<RestbusTarget>,
    pub elapsed_s: f64,
    pub sent: u64,
    pub errors: u64,
    pub missed: u64,
    /// Frames per second since the previous status read (or since start).
    pub frame_rate: f64,
    /// Virtual bus: frames nobody was capturing / frames dropped on a full queue.
    pub virtual_unobserved: u64,
    pub virtual_dropped: u64,
    pub virtual_observed: bool,
    /// RB-037: relay session details while the target is remote.
    pub remote: Option<RemoteStatus>,
    pub messages: Vec<MessageStatus>,
    /// RB-026: the simulated stations (name, MAC, IP) the add-from-catalog
    /// form offers as senders.
    pub nodes: Vec<NodeInfo>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NodeInfo {
    pub name: String,
    pub mac: String,
    pub ip: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteStatus {
    pub address: String,
    /// "udp" or "raw".
    pub mode: &'static str,
    /// The relay's own description, e.g. "raw on eth1".
    pub description: String,
    pub connected: bool,
    /// Why the session ended, once it has.
    pub disconnect: Option<String>,
    /// What the relay said it cannot do with this config (non-UDP messages in UDP mode, …).
    pub warnings: Vec<String>,
    /// Errors the relay reported outside a request (failed live edits).
    pub errors: u64,
    pub last_error: Option<String>,
}

/// The config as the engine holds it now (live edits included), as JSON the
/// relay parses with the same code (RB-037).
fn effective_config_json(config: &RestbusConfig, engine: &Engine) -> Result<String, String> {
    let mut effective = config.clone();
    effective.messages = engine.messages().cloned().collect();
    serde_json::to_string(&effective).map_err(|e| format!("encode config for the relay: {e}"))
}

fn now_wall_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .min(u128::from(u64::MAX)) as u64
}

fn elapsed_ns(origin: Instant) -> u64 {
    origin.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
}

/// RB-015: Windows sleeps in 15.6 ms ticks unless the timer resolution is raised.
#[cfg(windows)]
struct TimerResolution;
#[cfg(windows)]
impl TimerResolution {
    fn raise() -> Self {
        // SAFETY: plain winmm call; paired with timeEndPeriod in Drop.
        unsafe { windows_sys::Win32::Media::timeBeginPeriod(1) };
        Self
    }
}
#[cfg(windows)]
impl Drop for TimerResolution {
    fn drop(&mut self) {
        // SAFETY: matches the timeBeginPeriod(1) in `raise`.
        unsafe { windows_sys::Win32::Media::timeEndPeriod(1) };
    }
}

/// MO-001 (RB-015 on macOS): a thread of the default QoS class gets its
/// timers coalesced, so a 1 ms sleep can last tens of ms. The timing loop
/// runs as user-interactive, whose timers keep their deadlines.
#[cfg(target_os = "macos")]
fn raise_timer_priority() {
    // SAFETY: sets the calling thread's own QoS class; no pointers.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
}

/// The timing loop (RB-015): sleep until shortly before the next deadline,
/// then yield-spin, then send everything due.
fn run_loop(engine: &Arc<Mutex<Engine>>, mut sink: Sink, stop: &AtomicBool, clock: Instant) {
    #[cfg(windows)]
    let _resolution = TimerResolution::raise();
    #[cfg(target_os = "macos")]
    raise_timer_priority();
    while !stop.load(Ordering::Relaxed) {
        let now = elapsed_ns(clock);
        let due = engine.lock().ok().and_then(|e| e.next_due());
        match due {
            Some(due) if due <= now => {
                if let Ok(mut e) = engine.lock() {
                    e.poll(now, |frame| sink.send(frame, now));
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

impl RestbusState {
    /// RB-001/RB-002: parse, validate and compile; replaces any loaded config.
    pub fn load(&self, text: &str, source: String) -> Result<RestbusStatus, Vec<Problem>> {
        if self.is_running() {
            return Err(vec![Problem {
                path: "restbus".into(),
                message: "stop the rest-bus before loading another config".into(),
            }]);
        }
        let config = radeau_restbus::parse(text)?;
        let engine = Engine::new(&config)?;
        set_decode_hints(Some(DecodeHints::from_config(&config)));
        rb_log(
            crate::log::Level::Info,
            "restbus",
            "rest-bus config loaded",
            serde_json::json!({ "source": source, "messages": engine.len() }),
        );
        if let Ok(mut kept) = self.last_remote.lock() {
            *kept = None;
        }
        if let Ok(mut loaded) = self.loaded.lock() {
            *loaded = Some(Loaded {
                config,
                source,
                engine: Arc::new(Mutex::new(engine)),
            });
        }
        Ok(self.status())
    }

    pub fn unload(&self) -> Result<(), String> {
        if self.is_running() {
            return Err("stop the rest-bus before unloading".into());
        }
        if let Ok(mut loaded) = self.loaded.lock() {
            *loaded = None;
        }
        set_decode_hints(None);
        Ok(())
    }

    pub fn is_running(&self) -> bool {
        self.runner.lock().map(|r| r.is_some()).unwrap_or(false)
    }

    fn engine(&self) -> Result<Arc<Mutex<Engine>>, String> {
        self.loaded
            .lock()
            .map_err(|_| "rest-bus state poisoned".to_string())?
            .as_ref()
            .map(|l| Arc::clone(&l.engine))
            .ok_or_else(|| "no rest-bus config loaded".to_string())
    }

    fn clock(&self) -> Option<Instant> {
        self.runner.lock().ok()?.as_ref().map(|r| r.clock)
    }

    fn now_ns(&self) -> u64 {
        self.clock().map_or(0, elapsed_ns)
    }

    /// RB-012/RB-013: open the transmit path and start the timing thread.
    pub fn start(&self, target: RestbusTarget) -> Result<RestbusStatus, String> {
        let engine = self.engine()?;
        if let Ok(mut kept) = self.last_remote.lock() {
            *kept = None;
        }
        if let RestbusTarget::Remote { address } = &target {
            if self.is_running() {
                return Err("rest-bus already running".into());
            }
            // Connect without holding the runner lock: status polls keep answering.
            let (client, warnings) = self.start_remote(&engine, address)?;
            let mut runner = self.runner.lock().map_err(|_| "rest-bus state poisoned")?;
            if runner.is_some() {
                return Err("rest-bus already running".into());
            }
            let clock = Instant::now();
            rb_log(
                crate::log::Level::Info,
                "restbus",
                "rest-bus started on relay",
                serde_json::json!({ "target": target, "mode": client.mode().as_str(), "warnings": warnings }),
            );
            *runner = Some(Runner {
                stop: Arc::new(AtomicBool::new(false)),
                thread: None,
                remote: Some(client),
                remote_warnings: warnings,
                target,
                started: clock,
                clock,
            });
            drop(runner);
            if let Ok(mut sample) = self.rate_sample.lock() {
                *sample = Some((Instant::now(), 0, 0.0));
            }
            return Ok(self.status());
        }
        let mut runner = self.runner.lock().map_err(|_| "rest-bus state poisoned")?;
        if runner.is_some() {
            return Err("rest-bus already running".into());
        }
        let clock = Instant::now();
        let sink = match &target {
            RestbusTarget::Virtual => Sink::Virtual {
                epoch_ns: now_wall_ns(),
            },
            RestbusTarget::Interface { interface_id } => {
                let injector = radeau_livecap::Injector::open(interface_id).map_err(|e| {
                    format!("open {interface_id} for transmit: {e} — {}", e.remedy())
                })?;
                TX_SIGNATURES.active.store(true, Ordering::Relaxed);
                Sink::Pcap(injector)
            }
            RestbusTarget::Remote { .. } => unreachable!("handled above"),
        };
        engine
            .lock()
            .map_err(|_| "rest-bus engine poisoned")?
            .start(0);
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread_engine = Arc::clone(&engine);
        let thread = std::thread::Builder::new()
            .name("restbus-tx".into())
            .spawn(move || run_loop(&thread_engine, sink, &thread_stop, clock))
            .map_err(|e| format!("failed to spawn rest-bus thread: {e}"))?;
        rb_log(
            crate::log::Level::Info,
            "restbus",
            "rest-bus started",
            serde_json::json!({ "target": target }),
        );
        *runner = Some(Runner {
            stop,
            thread: Some(thread),
            remote: None,
            remote_warnings: Vec::new(),
            target,
            started: clock,
            clock,
        });
        drop(runner);
        if let Ok(mut sample) = self.rate_sample.lock() {
            *sample = Some((Instant::now(), 0, 0.0));
        }
        Ok(self.status())
    }

    /// RB-037: connect, hand the relay the current config, start its schedule.
    fn start_remote(
        &self,
        engine: &Arc<Mutex<Engine>>,
        address: &str,
    ) -> Result<(Arc<radeau_relay::client::RelayClient>, Vec<String>), String> {
        let json = {
            let loaded = self.loaded.lock().map_err(|_| "rest-bus state poisoned")?;
            let config = &loaded.as_ref().ok_or("no rest-bus config loaded")?.config;
            let e = engine.lock().map_err(|_| "rest-bus engine poisoned")?;
            effective_config_json(config, &e)?
        };
        let name = format!("RadEAU {}", env!("CARGO_PKG_VERSION"));
        let client =
            radeau_relay::client::RelayClient::connect(address, &name, RELAY_CONNECT_TIMEOUT)?;
        let warnings = client.load(&json)?;
        client.start()?;
        // The local engine does not send; its counters restart so the relay's show.
        if let Ok(mut e) = engine.lock() {
            e.start(0);
            e.stop();
        }
        Ok((Arc::new(client), warnings))
    }

    fn remote(&self) -> Option<Arc<radeau_relay::client::RelayClient>> {
        self.runner.lock().ok()?.as_ref()?.remote.clone()
    }

    pub fn stop(&self) -> Result<RestbusStatus, String> {
        let runner = self
            .runner
            .lock()
            .map_err(|_| "rest-bus state poisoned")?
            .take();
        let Some(mut runner) = runner else {
            return Err("rest-bus is not running".into());
        };
        runner.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = runner.thread.take() {
            let _ = thread.join();
        }
        if let Some(client) = runner.remote.take() {
            // Best effort: closing the connection stops the relay anyway (RB-035).
            let _ = client.stop();
            self.keep_remote_counters(&client);
        }
        TX_SIGNATURES.active.store(false, Ordering::Relaxed);
        if let Ok(e) = self.engine() {
            if let Ok(mut e) = e.lock() {
                e.stop();
            }
        }
        rb_log(
            crate::log::Level::Info,
            "restbus",
            "rest-bus stopped",
            serde_json::json!({}),
        );
        Ok(self.status())
    }

    /// RB-009: live edits by message name.
    pub fn update(&self, update: &RestbusUpdate) -> Result<RestbusStatus, String> {
        let engine = self.engine()?;
        let config = self
            .loaded
            .lock()
            .map_err(|_| "rest-bus state poisoned")?
            .as_ref()
            .map(|l| l.config.clone())
            .ok_or("no rest-bus config loaded")?;
        let now = self.now_ns();
        {
            let mut e = engine.lock().map_err(|_| "rest-bus engine poisoned")?;
            let idx = e
                .index_of(&update.name)
                .ok_or_else(|| format!("no message named '{}'", update.name))?;
            if let Some(payload) = &update.payload {
                e.set_payload(&config, idx, update.pdu, payload)?;
            }
            if let Some(cycle) = update.cycle_ms {
                e.set_cycle(idx, cycle, now)?;
            }
            if let Some(enabled) = update.enabled {
                e.set_enabled(idx, enabled, now);
            }
        }
        // RB-037: the same edit, validated above, applies on the relay's clock.
        if let Some(client) = self.remote() {
            client.edit(&radeau_relay::server::Edit::Update {
                name: update.name.clone(),
                enabled: update.enabled,
                cycle_ms: update.cycle_ms,
                payload: update.payload.clone(),
                pdu: update.pdu,
            })?;
        }
        Ok(self.status())
    }

    /// RB-020: the signals of one message (or of every message with signals).
    pub fn signals(&self, name: Option<&str>) -> Result<Vec<MessageSignals>, String> {
        let engine = self.engine()?;
        let e = engine.lock().map_err(|_| "rest-bus engine poisoned")?;
        match name {
            Some(n) => {
                let idx = e
                    .index_of(n)
                    .ok_or_else(|| format!("no message named '{n}'"))?;
                Ok(e.signals(idx))
            }
            None => Ok((0..e.len())
                .flat_map(|i| e.signals(i))
                .filter(|m| !m.signals.is_empty())
                .collect()),
        }
    }

    /// RB-020: set one signal by physical value or value-table label; applies
    /// on the next send, counters, session, E2E and freshness carry over.
    pub fn set_signal(&self, p: &SetSignalParams) -> Result<Vec<MessageSignals>, String> {
        let engine = self.engine()?;
        let config = self
            .loaded
            .lock()
            .map_err(|_| "rest-bus state poisoned")?
            .as_ref()
            .map(|l| l.config.clone())
            .ok_or("no rest-bus config loaded")?;
        let mut e = engine.lock().map_err(|_| "rest-bus engine poisoned")?;
        let idx = e
            .index_of(&p.name)
            .ok_or_else(|| format!("no message named '{}'", p.name))?;
        e.set_signal(&config, idx, p.pdu, &p.signal, &p.value)?;
        let signals = e.signals(idx);
        drop(e);
        // RB-037: the same edit, validated above, applies on the relay's clock.
        if let Some(client) = self.remote() {
            client.edit(&radeau_relay::server::Edit::Signal {
                name: p.name.clone(),
                signal: p.signal.clone(),
                value: p.value.clone(),
                pdu: p.pdu,
            })?;
        }
        Ok(signals)
    }

    /// RB-022: bind a catalog event to a new SOME/IP event message. Without a
    /// loaded config this starts one with a single simulated node.
    pub fn catalog_add(
        &self,
        catalog: Option<&radeau_catalog::Catalog>,
        p: &CatalogAddParams,
    ) -> Result<CatalogAddResult, String> {
        // The relay compiled the config it was started with and takes edits
        // only: a message added now would send locally nowhere and not at all
        // on the relay.
        if self.remote().is_some() {
            return Err(
                "stop the rest-bus before adding a catalog event: it runs on a relay, which takes the config at start"
                    .into(),
            );
        }
        let catalog = catalog.ok_or("no catalog is loaded")?;
        let (service, event) = find_catalog_event(catalog, p)?;
        let service_json = serde_json::to_value(service).map_err(|e| e.to_string())?;
        let event_json = serde_json::to_value(event).map_err(|e| e.to_string())?;
        let mut guard = self.loaded.lock().map_err(|_| "rest-bus state poisoned")?;
        let mut config = guard.as_ref().map_or_else(
            || RestbusConfig {
                version: radeau_restbus::config::CONFIG_VERSION,
                name: Some("Catalog rest-bus".into()),
                nodes: vec![radeau_restbus::config::NodeConfig {
                    name: DEFAULT_NODE.into(),
                    mac: "02:52:41:44:00:01".into(),
                    ip: Some("10.0.0.100".into()),
                    vlan: None,
                }],
                messages: Vec::new(),
            },
            |l| l.config.clone(),
        );
        let node = match (&p.sender, &p.node) {
            (Some(sender), _) => sender_node(&mut config, sender)?,
            (None, Some(n)) => n.clone(),
            (None, None) => config
                .nodes
                .iter()
                .find(|n| n.ip.is_some())
                .map(|n| n.name.clone())
                .ok_or("the loaded config has no node with an ip; name one with `node`")?,
        };
        let port = p
            .dst
            .as_ref()
            .and_then(|d| d.port)
            .unwrap_or(DEFAULT_EVENT_PORT);
        let opts = radeau_restbus::catalog_bind::BindOptions {
            name: p.name.clone(),
            node,
            cycle_ms: p.cycle_ms.unwrap_or(100.0),
            dst: radeau_restbus::config::Destination {
                mac: p.dst.as_ref().and_then(|d| d.mac.clone()),
                ip: Some(
                    p.dst
                        .as_ref()
                        .and_then(|d| d.ip.clone())
                        .unwrap_or_else(|| DEFAULT_EVENT_GROUP.into()),
                ),
                port: Some(port),
            },
            src_port: p.src_port,
        };
        let (mut message, notes) = radeau_restbus::catalog_bind::someip_event_from_catalog(
            &service_json,
            &event_json,
            &opts,
        )?;
        message.enabled = p.enabled.unwrap_or(true);
        let name = message.name.clone();
        config.messages.push(message);
        let now = self.now_ns();
        match guard.as_mut() {
            Some(l) => {
                let mut e = l.engine.lock().map_err(|_| "rest-bus engine poisoned")?;
                e.add(&config, now).map_err(|p| problems_text(&p))?;
                drop(e);
                l.config = config;
                set_decode_hints(Some(DecodeHints::from_config(&l.config)));
            }
            None => {
                let engine = Engine::new(&config).map_err(|p| problems_text(&p))?;
                set_decode_hints(Some(DecodeHints::from_config(&config)));
                *guard = Some(Loaded {
                    config,
                    source: "catalog".into(),
                    engine: Arc::new(Mutex::new(engine)),
                });
            }
        }
        drop(guard);
        rb_log(
            crate::log::Level::Info,
            "restbus",
            "catalog event added to the rest-bus",
            serde_json::json!({ "message": name, "notes": notes }),
        );
        Ok(CatalogAddResult {
            message: name,
            notes,
            status: self.status(),
        })
    }

    /// RB-022, RB-029: the config as currently edited (live edits, enabled
    /// flags, signal values, added messages and senders), as JSON text; the
    /// target is not part of it.
    pub fn export(&self) -> Result<String, String> {
        let guard = self.loaded.lock().map_err(|_| "rest-bus state poisoned")?;
        let l = guard.as_ref().ok_or("no rest-bus config loaded")?;
        let mut config = l.config.clone();
        if let Ok(e) = l.engine.lock() {
            config.messages = e.messages().cloned().collect();
        }
        serde_json::to_string_pretty(&config).map_err(|e| e.to_string())
    }

    /// RB-009: one immediate send of a message (works for on-demand messages).
    pub fn send_once(&self, name: &str) -> Result<RestbusStatus, String> {
        if !self.is_running() {
            return Err("start the rest-bus first".into());
        }
        let engine = self.engine()?;
        let now = self.now_ns();
        let remote = self.remote();
        {
            let mut e = engine.lock().map_err(|_| "rest-bus engine poisoned")?;
            let idx = e
                .index_of(name)
                .ok_or_else(|| format!("no message named '{name}'"))?;
            if remote.is_none() {
                e.trigger(idx, now);
            }
        }
        if let Some(client) = remote {
            client.edit(&radeau_relay::server::Edit::Send {
                name: name.to_string(),
            })?;
        }
        Ok(self.status())
    }

    /// RB-008: totals, rates and per-message counters.
    pub fn status(&self) -> RestbusStatus {
        let (name, source, mut messages) = match self.loaded.lock().ok().as_deref() {
            Some(Some(l)) => (
                l.config.name.clone(),
                Some(l.source.clone()),
                l.engine.lock().map(|e| e.status()).unwrap_or_default(),
            ),
            _ => (None, None, Vec::new()),
        };
        let (running, target, elapsed_s, remote) = match self.runner.lock().ok().as_deref() {
            Some(Some(r)) => (
                true,
                Some(r.target.clone()),
                r.started.elapsed().as_secs_f64(),
                r.remote.clone().map(|c| (c, r.remote_warnings.clone())),
            ),
            _ => (false, None, 0.0, None),
        };
        let remote = remote.map(|(client, warnings)| {
            if let Some(counters) = client.status() {
                overlay_counters(&mut messages, &counters);
            }
            remote_status(&client, warnings)
        });
        if remote.is_none() && !running {
            if let Ok(kept) = self.last_remote.lock() {
                if let Some((counters, status)) = kept.as_ref() {
                    if counters.messages.len() == messages.len() {
                        overlay_counters(&mut messages, counters);
                    }
                    return self.finish_status(
                        name,
                        source,
                        running,
                        target,
                        elapsed_s,
                        messages,
                        Some(status.clone()),
                    );
                }
            }
        }
        self.finish_status(name, source, running, target, elapsed_s, messages, remote)
    }

    /// After a remote run, its final counters stay readable like a local run's do.
    fn keep_remote_counters(&self, client: &radeau_relay::client::RelayClient) {
        // The relay pushes a last Status on stop; give it a moment to arrive.
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut counters = client.status();
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            counters = client.status();
        }
        if let (Ok(mut kept), Some(counters)) = (self.last_remote.lock(), counters) {
            let mut status = remote_status(client, Vec::new());
            status.connected = false;
            *kept = Some((counters, status));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_status(
        &self,
        name: Option<String>,
        source: Option<String>,
        running: bool,
        target: Option<RestbusTarget>,
        elapsed_s: f64,
        messages: Vec<MessageStatus>,
        remote: Option<RemoteStatus>,
    ) -> RestbusStatus {
        let sent: u64 = messages.iter().map(|m| m.sent).sum();
        let errors = messages.iter().map(|m| m.errors).sum();
        let missed = messages.iter().map(|m| m.missed).sum();
        let mut frame_rate = 0.0;
        if running {
            if let Ok(mut sample) = self.rate_sample.lock() {
                let now = Instant::now();
                // Re-sample at most every 250 ms: polls a few ms apart (or right
                // after start) would otherwise report wild rates.
                match *sample {
                    Some((at, count, last)) => {
                        let dt = now.duration_since(at).as_secs_f64();
                        if dt >= 0.25 {
                            #[allow(clippy::cast_precision_loss)]
                            let rate = sent.saturating_sub(count) as f64 / dt;
                            frame_rate = rate;
                            *sample = Some((now, sent, rate));
                        } else {
                            frame_rate = last;
                        }
                    }
                    None => *sample = Some((now, sent, 0.0)),
                }
            }
        }
        RestbusStatus {
            loaded: name.is_some() || source.is_some(),
            name,
            source,
            running,
            target,
            elapsed_s,
            sent,
            errors,
            missed,
            frame_rate,
            virtual_unobserved: VIRTUAL_BUS.unobserved.load(Ordering::Relaxed),
            virtual_dropped: VIRTUAL_BUS.dropped.load(Ordering::Relaxed),
            virtual_observed: virtual_observed(),
            remote,
            messages,
            nodes: self.nodes(),
        }
    }

    /// Test aid: the frames the loaded engine sends over `[0, until_ns]` on a
    /// fresh schedule, stepped every millisecond (no sink, no thread).
    #[cfg(test)]
    pub(crate) fn simulate(&self, until_ns: u64) -> Vec<Vec<u8>> {
        let engine = self.engine().expect("a loaded rest-bus");
        let mut e = engine.lock().unwrap();
        let mut frames = Vec::new();
        e.start(0);
        let mut now = 0;
        while now <= until_ns {
            e.poll(now, |f| {
                frames.push(f.to_vec());
                Ok(())
            });
            now += 1_000_000;
        }
        e.stop();
        frames
    }

    fn nodes(&self) -> Vec<NodeInfo> {
        match self.loaded.lock().ok().as_deref() {
            Some(Some(l)) => l
                .config
                .nodes
                .iter()
                .map(|n| NodeInfo {
                    name: n.name.clone(),
                    mac: n.mac.clone(),
                    ip: n.ip.clone(),
                })
                .collect(),
            _ => Vec::new(),
        }
    }
}

fn overlay_counters(messages: &mut [MessageStatus], counters: &radeau_relay::server::StatusBody) {
    for (m, c) in messages.iter_mut().zip(&counters.messages) {
        m.sent = c.sent;
        m.errors = c.errors;
        m.missed = c.missed;
        m.late_max_us = c.late_max_us;
        m.late_mean_us = c.late_mean_us;
        m.last_error.clone_from(&c.last_error);
    }
}

fn remote_status(
    client: &radeau_relay::client::RelayClient,
    warnings: Vec<String>,
) -> RemoteStatus {
    RemoteStatus {
        address: client.address().to_string(),
        mode: client.mode().as_str(),
        description: client.description().to_string(),
        connected: client.connected(),
        disconnect: client.disconnect_reason(),
        warnings,
        errors: client.errors(),
        last_error: client.last_error(),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestbusUpdate {
    pub name: String,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub cycle_ms: Option<f64>,
    #[serde(default)]
    pub payload: Option<String>,
    #[serde(default)]
    pub pdu: Option<usize>,
}

/// Node created when a catalog event is added with no config loaded.
const DEFAULT_NODE: &str = "Sim";
/// Default destination of a catalog-bound event: a site-local multicast group.
const DEFAULT_EVENT_GROUP: &str = "239.192.0.1";
const DEFAULT_EVENT_PORT: u16 = 30501;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetSignalParams {
    /// Message name.
    pub name: String,
    pub signal: String,
    /// Physical value (number) or value-table label (string).
    pub value: SignalInput,
    #[serde(default)]
    pub pdu: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignalsParams {
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CatalogAddParams {
    /// Service id (number or "0x…") or service name.
    pub service: serde_json::Value,
    /// Event id (number or "0x…") or event name.
    pub event: serde_json::Value,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub node: Option<String>,
    #[serde(default)]
    pub cycle_ms: Option<f64>,
    #[serde(default)]
    pub dst: Option<radeau_restbus::config::Destination>,
    #[serde(default)]
    pub src_port: Option<u16>,
    #[serde(default)]
    pub enabled: Option<bool>,
    /// RB-026: the sending station by MAC and IP; the node of the config with
    /// that IP, else a new node. Takes precedence over `node`.
    #[serde(default)]
    pub sender: Option<SenderParams>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SenderParams {
    pub mac: String,
    pub ip: String,
    /// Name of a new node; default `Node_<ip>`.
    #[serde(default)]
    pub name: Option<String>,
}

fn same_mac(a: &str, b: &str) -> bool {
    let norm = |m: &str| m.trim().to_ascii_lowercase().replace('-', ":");
    norm(a) == norm(b)
}

/// RB-026: the config node that sends from `sender`, added when none has its IP.
fn sender_node(config: &mut RestbusConfig, sender: &SenderParams) -> Result<String, String> {
    let ip = sender.ip.trim();
    let mac = sender.mac.trim();
    if let Some(n) = config.nodes.iter().find(|n| n.ip.as_deref() == Some(ip)) {
        if !same_mac(&n.mac, mac) {
            return Err(format!(
                "node {} already has IP {ip} with MAC {}; use that MAC or another IP",
                n.name, n.mac
            ));
        }
        return Ok(n.name.clone());
    }
    let base = sender
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map_or_else(
            || format!("Node_{}", ip.replace(['.', ':'], "_")),
            str::to_string,
        );
    let mut name = base.clone();
    let mut i = 2;
    while config.nodes.iter().any(|n| n.name == name) {
        name = format!("{base}_{i}");
        i += 1;
    }
    config.nodes.push(radeau_restbus::config::NodeConfig {
        name: name.clone(),
        mac: mac.to_string(),
        ip: Some(ip.to_string()),
        vlan: None,
    });
    Ok(name)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogAddResult {
    pub message: String,
    pub notes: Vec<String>,
    pub status: RestbusStatus,
}

fn id_or_name(v: &serde_json::Value) -> (Option<u64>, Option<String>) {
    match v {
        serde_json::Value::Number(n) => (n.as_u64(), None),
        serde_json::Value::String(s) => {
            let t = s.trim();
            let id = t
                .strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .map_or_else(|| t.parse().ok(), |h| u64::from_str_radix(h, 16).ok());
            (id, Some(t.to_string()))
        }
        _ => (None, None),
    }
}

fn find_catalog_event<'a>(
    catalog: &'a radeau_catalog::Catalog,
    p: &CatalogAddParams,
) -> Result<(&'a radeau_catalog::Service, &'a radeau_catalog::Event), String> {
    let (sid, sname) = id_or_name(&p.service);
    let service = catalog
        .services
        .iter()
        .find(|s| sid == Some(u64::from(s.service_id)) || sname.as_deref() == Some(s.name.as_str()))
        .ok_or_else(|| format!("no catalog service {}", p.service))?;
    let (eid, ename) = id_or_name(&p.event);
    let event = service
        .events
        .iter()
        .find(|e| eid == Some(u64::from(e.event_id)) || ename.as_deref() == Some(e.name.as_str()))
        .ok_or_else(|| format!("service {} has no event {}", service.name, p.event))?;
    Ok((service, event))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestbusLoadParams {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub example: bool,
}

fn problems_text(problems: &[Problem]) -> String {
    problems
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Shared by the command and the automation method: one of path / text / example.
pub fn load_from(state: &RestbusState, params: RestbusLoadParams) -> Result<RestbusStatus, String> {
    let (text, source) = match (params.path, params.text, params.example) {
        (Some(path), None, false) => (
            std::fs::read_to_string(&path).map_err(|e| format!("read {path}: {e}"))?,
            path,
        ),
        (None, Some(text), false) => (text, "inline".to_string()),
        (None, None, true) => (
            radeau_restbus::EXAMPLE_CONFIG.to_string(),
            "example".to_string(),
        ),
        _ => return Err("give exactly one of path, text or example".into()),
    };
    state.load(&text, source).map_err(|p| problems_text(&p))
}

/// RB-013: starting on the virtual bus also starts a `virtual` capture
/// session when no capture runs, so the frames appear in the trace.
pub fn start_with_capture(app: &App, target: RestbusTarget) -> Result<RestbusStatus, String> {
    let state = app.state::<RestbusState>();
    if target == RestbusTarget::Virtual {
        let capture = app.state::<crate::capture::CaptureState>();
        if !capture.is_running() {
            crate::capture::start_session(
                capture.inner(),
                app.clone(),
                crate::channel::SourceSpec::Virtual,
            )?;
        }
    }
    let status = state.start(target.clone())?;
    // VU-031: the next start offers the same target.
    app.state::<crate::settings::SettingsState>()
        .remember_target(&target);
    Ok(status)
}

// ---------------------------------------------------------------- commands

pub fn restbus_load(
    state: crate::host::State<'_, RestbusState>,
    settings: crate::host::State<'_, crate::settings::SettingsState>,
    path: Option<String>,
    text: Option<String>,
    example: Option<bool>,
) -> Result<RestbusStatus, String> {
    let status = load_from(
        &state,
        RestbusLoadParams {
            path,
            text,
            example: example.unwrap_or(false),
        },
    )?;
    // VU-031: this config comes back at the next start.
    settings.remember_restbus(&state);
    Ok(status)
}

pub fn restbus_unload(
    state: crate::host::State<'_, RestbusState>,
    settings: crate::host::State<'_, crate::settings::SettingsState>,
) -> Result<(), String> {
    state.unload()?;
    settings.remember_restbus(&state);
    Ok(())
}

pub fn restbus_start(app: App, target: RestbusTarget) -> Result<RestbusStatus, String> {
    start_with_capture(&app, target)
}

pub fn restbus_stop(state: crate::host::State<'_, RestbusState>) -> Result<RestbusStatus, String> {
    state.stop()
}

pub fn restbus_status(state: crate::host::State<'_, RestbusState>) -> RestbusStatus {
    state.status()
}

pub fn restbus_update(
    state: crate::host::State<'_, RestbusState>,
    settings: crate::host::State<'_, crate::settings::SettingsState>,
    update: RestbusUpdate,
) -> Result<RestbusStatus, String> {
    let status = state.update(&update)?;
    settings.restbus_edited(&state);
    Ok(status)
}

pub fn restbus_send(
    state: crate::host::State<'_, RestbusState>,
    name: String,
) -> Result<RestbusStatus, String> {
    state.send_once(&name)
}

pub fn restbus_signals(
    state: crate::host::State<'_, RestbusState>,
    name: Option<String>,
) -> Result<Vec<MessageSignals>, String> {
    state.signals(name.as_deref())
}

pub fn restbus_set_signal(
    state: crate::host::State<'_, RestbusState>,
    settings: crate::host::State<'_, crate::settings::SettingsState>,
    params: SetSignalParams,
) -> Result<Vec<MessageSignals>, String> {
    let signals = state.set_signal(&params)?;
    settings.restbus_edited(&state);
    Ok(signals)
}

pub fn restbus_catalog_add(
    state: crate::host::State<'_, RestbusState>,
    catalog: crate::host::State<'_, crate::catalog::CatalogState>,
    settings: crate::host::State<'_, crate::settings::SettingsState>,
    params: CatalogAddParams,
) -> Result<CatalogAddResult, String> {
    let added = catalog.with_active(|c| state.catalog_add(c, &params))?;
    settings.restbus_edited(&state);
    Ok(added)
}

pub fn restbus_export(state: crate::host::State<'_, RestbusState>) -> Result<String, String> {
    state.export()
}

pub fn restbus_example() -> String {
    radeau_restbus::EXAMPLE_CONFIG.to_string()
}

/// The virtual bus and the decode hints are process-wide: tests that load
/// configs or attach a reader run one at a time.
#[cfg(test)]
static GLOBAL_BUS: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(crate) fn test_bus_lock() -> std::sync::MutexGuard<'static, ()> {
    GLOBAL_BUS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::test_bus_lock as bus_lock;

    fn spawn_relay(policy: radeau_relay::net::Policy) -> (String, Arc<Mutex<Vec<Vec<u8>>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let frames = Arc::new(Mutex::new(Vec::new()));
        let relay = radeau_relay::server::Relay::new(
            radeau_relay::net::Output::Collect(Arc::clone(&frames)),
            policy,
            "test".into(),
            |_| {},
        );
        std::thread::spawn(move || relay.serve(&listener));
        (addr, frames)
    }

    #[test]
    fn effective_config_round_trips_for_the_relay_rb_037() {
        // RB-037: what the relay compiles equals what the app would send, edits included.
        let config = radeau_restbus::parse(radeau_restbus::EXAMPLE_CONFIG).unwrap();
        let mut engine = Engine::new(&config).unwrap();
        let idx = engine.index_of("ZoneFL_LightStatus").unwrap();
        engine
            .set_payload(&config, idx, None, "01 02 03 04")
            .unwrap();
        engine.set_cycle(idx, 50.0, 0).unwrap();
        let json = effective_config_json(&config, &engine).unwrap();
        let back = radeau_restbus::parse(&json).unwrap();
        let relayed = Engine::new(&back).unwrap();
        assert_eq!(relayed.len(), engine.len());
        for i in 0..engine.len() {
            assert_eq!(relayed.frame(i), engine.frame(i), "message {i}");
        }
        let s = relayed.status();
        assert_eq!(s[idx].payload, "01 02 03 04");
        assert!((s[idx].cycle_ms - 50.0).abs() < f64::EPSILON);
    }

    #[test]
    fn remote_target_runs_on_the_relay_rb_037() {
        // RB-037: start on a relay, counters come back, edits and one-shots are forwarded.
        let _bus = bus_lock();
        let (addr, frames) = spawn_relay(radeau_relay::net::Policy {
            allow_multicast: true,
            allow_broadcast: true,
        });
        let state = RestbusState::default();
        load_from(
            &state,
            RestbusLoadParams {
                path: None,
                text: None,
                example: true,
            },
        )
        .unwrap();
        let status = state
            .start(RestbusTarget::Remote {
                address: addr.clone(),
            })
            .unwrap();
        let remote = status.remote.expect("remote status");
        assert!(remote.connected);
        assert_eq!(remote.mode, "udp");
        std::thread::sleep(Duration::from_millis(400));
        let status = state.status();
        assert!(status.sent > 0, "relay counters reach the status");
        state
            .update(&RestbusUpdate {
                name: "ZoneFL_LightStatus".into(),
                enabled: Some(false),
                cycle_ms: None,
                payload: None,
                pdu: None,
            })
            .unwrap();
        state.send_once("Adas_Heartbeat").unwrap();
        let stopped = state.stop().unwrap();
        assert!(!stopped.running);
        let sent_on_relay = frames.lock().unwrap().len() as u64;
        assert!(sent_on_relay > 0);
        assert_eq!(
            stopped.sent, sent_on_relay,
            "final counters kept after stop"
        );
        assert!(stopped
            .messages
            .iter()
            .any(|m| m.name == "ZoneFL_LightStatus" && !m.enabled));

        // A strict relay refuses the example's multicast destinations; start fails clearly.
        let (strict, _) = spawn_relay(radeau_relay::net::Policy::default());
        let err = state
            .start(RestbusTarget::Remote { address: strict })
            .unwrap_err();
        assert!(err.contains("multicast destination refused"), "{err}");
        assert!(!state.is_running());
        // No relay listening: a clear connect error.
        let err = state
            .start(RestbusTarget::Remote {
                address: "127.0.0.1:1".into(),
            })
            .unwrap_err();
        assert!(err.contains("connect to relay"), "{err}");
    }

    #[test]
    fn signal_edits_reach_the_relay_rb_037() {
        // RB-037 + RB-020: a live signal edit applies on the relay, where the
        // frames are built and E2E-stamped; a catalog add is refused while the
        // relay holds the config it was started with.
        let _bus = bus_lock();
        let (addr, frames) = spawn_relay(radeau_relay::net::Policy {
            allow_multicast: true,
            allow_broadcast: true,
        });
        let state = RestbusState::default();
        let text = r#"{"version":1,"nodes":[{"name":"A","mac":"02:00:00:00:00:01","ip":"10.0.0.1"}],
            "messages":[{"name":"ev","node":"A","cycleMs":10,"dst":{"ip":"239.1.2.3","port":30501},
              "type":"someipEvent","serviceId":"0x1234","eventId":"0x8001","interfaceVersion":3,
              "payloadLength":8,
              "e2e":{"profile":"P06","dataId":"0x0042","headerOffset":0},
              "signals":[
                {"name":"E2E_CRC","byteOffset":0,"byteLen":2},
                {"name":"E2E_Length","byteOffset":2,"byteLen":2},
                {"name":"E2E_Counter","byteOffset":4,"byteLen":1},
                {"name":"Speed","byteOffset":5,"byteLen":2,"factor":0.01,"value":12.5}]}]}"#;
        load_from(
            &state,
            RestbusLoadParams {
                path: None,
                text: Some(text.into()),
                example: false,
            },
        )
        .unwrap();
        state
            .start(RestbusTarget::Remote { address: addr })
            .unwrap();
        // SOME/IP payload = the last 8 bytes of the frame; Speed is bytes 5..7.
        let speed_of = |frame: &[u8]| {
            let p = &frame[frame.len() - 8..];
            u16::from_be_bytes([p[5], p[6]])
        };
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(speed_of(frames.lock().unwrap().last().unwrap()), 1250);
        state
            .set_signal(&SetSignalParams {
                name: "ev".into(),
                signal: "Speed".into(),
                value: radeau_restbus::SignalInput::Number(42.0),
                pdu: None,
            })
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let sent = frames.lock().unwrap().clone();
        let last = sent.last().unwrap();
        assert_eq!(speed_of(last), 4200, "the relay sends the edited value");
        // The relay stamped E2E over the edited payload: request id..return
        // code (8 bytes) then the payload, header at offset 8.
        let data = &last[last.len() - 16..];
        let check = radeau_restbus::e2e::p06_check(data, 8, 0x42).unwrap();
        assert!(check.crc_ok && check.length_ok);
        let err = state
            .catalog_add(
                None,
                &CatalogAddParams {
                    service: serde_json::json!(1),
                    event: serde_json::json!(1),
                    name: None,
                    node: None,
                    cycle_ms: None,
                    dst: None,
                    src_port: None,
                    enabled: None,
                    sender: None,
                },
            )
            .unwrap_err();
        assert!(err.contains("runs on a relay"), "{err}");
        state.stop().unwrap();
    }

    #[test]
    fn virtual_bus_delivers_with_timing_rb_013() {
        let _bus = bus_lock();
        // RB-013, RB-015: the runner sends on its grid into the virtual bus.
        let state = RestbusState::default();
        let status = load_from(
            &state,
            RestbusLoadParams {
                path: None,
                text: None,
                example: true,
            },
        )
        .unwrap();
        assert!(status.loaded);
        assert!(decode_hints().is_some_and(|h| h.nm_ports.contains(&30600)));
        let reader = attach_virtual_reader();
        state.start(RestbusTarget::Virtual).unwrap();
        assert!(state.start(RestbusTarget::Virtual).is_err());
        let deadline = Instant::now() + Duration::from_millis(400);
        let mut frames = Vec::new();
        while Instant::now() < deadline {
            if let Ok(f) = reader.rx.recv_timeout(Duration::from_millis(10)) {
                frames.push(f);
            }
        }
        let status = state.stop().unwrap();
        assert!(!status.running);
        while let Ok(f) = reader.rx.try_recv() {
            frames.push(f);
        }
        // Gateway_VehicleState runs at 10 ms: ~40 in 400 ms.
        let vehicle = status
            .messages
            .iter()
            .find(|m| m.name == "Gateway_VehicleState")
            .unwrap();
        assert!((35..=42).contains(&vehicle.sent), "{}", vehicle.sent);
        assert_eq!(vehicle.errors, 0);
        assert_eq!(
            frames.len() as u64,
            status.sent,
            "every sent frame reaches the reader"
        );
        assert!(
            frames.windows(2).all(|w| w[1].0 >= w[0].0),
            "timestamps monotonic"
        );
        // SP-024: PDU-container and NM rows are not mislabelled SOME/IP in the trace.
        assert!(is_autosar_udp_port(50000, 42000) && is_autosar_udp_port(30600, 30600));
        let mut endpoints = crate::endpoints::EndpointTable::default();
        let mut containers = 0;
        for (_, f) in &frames {
            if f.len() > 37 && u16::from_be_bytes([f[36], f[37]]) == 42000 {
                let row = crate::classify::classify_frame(f, 0, 0.0, 0, &mut endpoints);
                assert_eq!(row.proto, crate::codes::PROTO_UDP);
                containers += 1;
            }
        }
        assert!(containers > 30, "{containers}");
        // Live edit and one-shot send.
        state
            .update(&RestbusUpdate {
                name: "Adas_ObjectList".into(),
                enabled: Some(false),
                cycle_ms: Some(25.0),
                payload: None,
                pdu: None,
            })
            .unwrap();
        assert!(
            state.send_once("Adas_Heartbeat").is_err(),
            "needs a running bus"
        );
        state.start(RestbusTarget::Virtual).unwrap();
        state.send_once("Adas_Heartbeat").unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let status = state.stop().unwrap();
        let hb = status
            .messages
            .iter()
            .find(|m| m.name == "Adas_Heartbeat")
            .unwrap();
        assert_eq!(hb.sent, 1);
        let adas = status
            .messages
            .iter()
            .find(|m| m.name == "Adas_ObjectList")
            .unwrap();
        assert!(!adas.enabled);
        assert_eq!(adas.cycle_ms, 25.0);
        drop(reader);
        assert!(!virtual_observed());
        state.unload().unwrap();
        assert!(decode_hints().is_none());
        assert!(!is_autosar_udp_port(50000, 42000));
    }

    #[test]
    fn load_errors_carry_paths_rb_002() {
        let _bus = bus_lock();
        // RB-002
        let state = RestbusState::default();
        let err = load_from(
            &state,
            RestbusLoadParams {
                path: None,
                text: Some(r#"{"version":1,"nodes":[],"messages":[{"name":"x","node":"n","cycleMs":1,"type":"udp","bogus":1}]}"#.into()),
                example: false,
            },
        )
        .unwrap_err();
        assert!(err.contains("messages[0].bogus"), "{err}");
        assert!(load_from(
            &state,
            RestbusLoadParams {
                path: None,
                text: None,
                example: false
            }
        )
        .is_err());
    }

    #[test]
    fn tx_signatures_tag_once_and_ignore_padding_rb_014() {
        // RB-014
        TX_SIGNATURES.active.store(true, Ordering::Relaxed);
        let frame = vec![1u8, 2, 3, 4, 5];
        note_tx(&frame);
        let mut padded = frame.clone();
        padded.resize(60, 0);
        assert!(take_tx_signature(&padded));
        assert!(
            !take_tx_signature(&frame),
            "one transmission tags one capture"
        );
        TX_SIGNATURES.active.store(false, Ordering::Relaxed);
    }

    #[test]
    fn catalog_add_set_signal_and_export_rb_020_rb_022() {
        let _bus = bus_lock();
        // RB-020, RB-022: no config loaded → a catalog event starts one; values
        // edit live; the export reloads.
        let (catalog, _) = radeau_catalog::from_arxml_bytes(include_bytes!(
            "../../../catalog/sensor-fusion.arxml"
        ))
        .unwrap();
        let service = &catalog.services[0];
        let event = service
            .events
            .iter()
            .find(|e| !e.signals.is_empty())
            .unwrap();
        let state = RestbusState::default();
        let params = CatalogAddParams {
            service: serde_json::json!(format!("0x{:04X}", service.service_id)),
            event: serde_json::json!(event.name),
            name: None,
            node: None,
            cycle_ms: Some(10.0),
            dst: None,
            src_port: None,
            enabled: None,
            sender: None,
        };
        assert!(state.catalog_add(None, &params).is_err(), "needs a catalog");
        let added = state.catalog_add(Some(&catalog), &params).unwrap();
        assert_eq!(added.message, format!("{}.{}", service.name, event.name));
        assert!(added.status.loaded);
        assert!(
            state.catalog_add(Some(&catalog), &params).is_err(),
            "duplicate name"
        );
        let signals = state.signals(Some(&added.message)).unwrap();
        let first = signals[0]
            .signals
            .iter()
            .find(|s| s.source == "signal")
            .unwrap();
        let name = first.name.clone();
        let target = first.max;
        let after = state
            .set_signal(&SetSignalParams {
                name: added.message.clone(),
                signal: name.clone(),
                value: SignalInput::Number(target),
                pdu: None,
            })
            .unwrap();
        let s = after[0].signals.iter().find(|s| s.name == name).unwrap();
        assert_eq!(s.value, target);
        let err = state
            .set_signal(&SetSignalParams {
                name: added.message.clone(),
                signal: "Nope".into(),
                value: SignalInput::Number(0.0),
                pdu: None,
            })
            .unwrap_err();
        assert!(err.contains("no signal named 'Nope'"), "{err}");
        // Added while running: it sends without a restart.
        let reader = attach_virtual_reader();
        state.start(RestbusTarget::Virtual).unwrap();
        let mut second = params.clone();
        second.name = Some("Second".into());
        state.catalog_add(Some(&catalog), &second).unwrap();
        std::thread::sleep(Duration::from_millis(120));
        let status = state.stop().unwrap();
        drop(reader);
        assert!(
            status.messages.iter().all(|m| m.sent >= 5),
            "{:?}",
            status.messages
        );
        let text = state.export().unwrap();
        let reloaded = RestbusState::default();
        let st = reloaded.load(&text, "export".into()).unwrap();
        assert_eq!(st.messages.len(), 2);
        let v = reloaded.signals(Some(&added.message)).unwrap();
        assert_eq!(
            v[0].signals.iter().find(|s| s.name == name).unwrap().value,
            target
        );
        state.unload().unwrap();
    }
}
