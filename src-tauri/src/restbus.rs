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

use radeau_restbus::{
    config::RestbusConfig, DecodeHints, Engine, MessageSignals, MessageStatus, Problem, SignalInput,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

/// Frames the virtual bus buffers for its capture reader before counting drops.
const VIRTUAL_BUS_CAPACITY: usize = 65_536;
/// Sleep at most this long between schedule checks, so edits and stop apply promptly.
const MAX_SLEEP: Duration = Duration::from_millis(5);
/// Below this remaining time the runner yields instead of sleeping (OS timer granularity).
#[cfg(windows)]
const SPIN_NS: u64 = 1_500_000;
#[cfg(not(windows))]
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
}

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
    pub messages: Vec<MessageStatus>,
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

/// The timing loop (RB-015): sleep until shortly before the next deadline,
/// then yield-spin, then send everything due.
fn run_loop(engine: &Arc<Mutex<Engine>>, mut sink: Sink, stop: &AtomicBool, clock: Instant) {
    #[cfg(windows)]
    let _resolution = TimerResolution::raise();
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
        Ok(e.signals(idx))
    }

    /// RB-022: bind a catalog event to a new SOME/IP event message. Without a
    /// loaded config this starts one with a single simulated node.
    pub fn catalog_add(
        &self,
        catalog: Option<&radeau_catalog::Catalog>,
        p: &CatalogAddParams,
    ) -> Result<CatalogAddResult, String> {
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
        let node = match &p.node {
            Some(n) => n.clone(),
            None => config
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

    /// The config as currently edited (live edits, added messages), as JSON text.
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
        {
            let mut e = engine.lock().map_err(|_| "rest-bus engine poisoned")?;
            let idx = e
                .index_of(name)
                .ok_or_else(|| format!("no message named '{name}'"))?;
            e.trigger(idx, now);
        }
        Ok(self.status())
    }

    /// RB-008: totals, rates and per-message counters.
    pub fn status(&self) -> RestbusStatus {
        let (name, source, messages) = match self.loaded.lock().ok().as_deref() {
            Some(Some(l)) => (
                l.config.name.clone(),
                Some(l.source.clone()),
                l.engine.lock().map(|e| e.status()).unwrap_or_default(),
            ),
            _ => (None, None, Vec::new()),
        };
        let (running, target, elapsed_s) = match self.runner.lock().ok().as_deref() {
            Some(Some(r)) => (
                true,
                Some(r.target.clone()),
                r.started.elapsed().as_secs_f64(),
            ),
            _ => (false, None, 0.0),
        };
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
            messages,
        }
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
pub fn start_with_capture(app: &AppHandle, target: RestbusTarget) -> Result<RestbusStatus, String> {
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
    state.start(target)
}

// ---------------------------------------------------------------- commands

#[tauri::command]
pub fn restbus_load(
    state: tauri::State<'_, RestbusState>,
    path: Option<String>,
    text: Option<String>,
    example: Option<bool>,
) -> Result<RestbusStatus, String> {
    load_from(
        &state,
        RestbusLoadParams {
            path,
            text,
            example: example.unwrap_or(false),
        },
    )
}

#[tauri::command]
pub fn restbus_unload(state: tauri::State<'_, RestbusState>) -> Result<(), String> {
    state.unload()
}

#[tauri::command]
pub fn restbus_start(app: AppHandle, target: RestbusTarget) -> Result<RestbusStatus, String> {
    start_with_capture(&app, target)
}

#[tauri::command]
pub fn restbus_stop(state: tauri::State<'_, RestbusState>) -> Result<RestbusStatus, String> {
    state.stop()
}

#[tauri::command]
pub fn restbus_status(state: tauri::State<'_, RestbusState>) -> RestbusStatus {
    state.status()
}

#[tauri::command]
pub fn restbus_update(
    state: tauri::State<'_, RestbusState>,
    update: RestbusUpdate,
) -> Result<RestbusStatus, String> {
    state.update(&update)
}

#[tauri::command]
pub fn restbus_send(
    state: tauri::State<'_, RestbusState>,
    name: String,
) -> Result<RestbusStatus, String> {
    state.send_once(&name)
}

#[tauri::command]
pub fn restbus_signals(
    state: tauri::State<'_, RestbusState>,
    name: Option<String>,
) -> Result<Vec<MessageSignals>, String> {
    state.signals(name.as_deref())
}

#[tauri::command]
pub fn restbus_set_signal(
    state: tauri::State<'_, RestbusState>,
    params: SetSignalParams,
) -> Result<Vec<MessageSignals>, String> {
    state.set_signal(&params)
}

#[tauri::command]
pub fn restbus_catalog_add(
    state: tauri::State<'_, RestbusState>,
    catalog: tauri::State<'_, crate::catalog::CatalogState>,
    params: CatalogAddParams,
) -> Result<CatalogAddResult, String> {
    catalog.with_active(|c| state.catalog_add(c, &params))
}

#[tauri::command]
pub fn restbus_export(state: tauri::State<'_, RestbusState>) -> Result<String, String> {
    state.export()
}

#[tauri::command]
pub fn restbus_example() -> String {
    radeau_restbus::EXAMPLE_CONFIG.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The virtual bus and the decode hints are process-wide: tests that load
    /// configs or attach a reader run one at a time.
    static GLOBAL_BUS: Mutex<()> = Mutex::new(());

    fn bus_lock() -> std::sync::MutexGuard<'static, ()> {
        GLOBAL_BUS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
        let (catalog, _) =
            radeau_catalog::from_arxml_bytes(include_bytes!("../../catalog/sensor-fusion.arxml"))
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
