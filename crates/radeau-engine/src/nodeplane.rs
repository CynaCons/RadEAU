//! The node plane (PRD §8.3, SRS_automation AU-033..AU-035): external
//! processes attach on TCP 5562 as extra network nodes through the core.
//!
//! Wire (protocol version 1). The node sends one JSON line `hello`
//! `{type, version, node, name?, token?}`; the core answers one JSON line,
//! `welcome` or `rejected`. From then on both directions carry the simulator
//! monitor link's binary records (`simlink`: `{u32 length, u64 time ns,
//! u16 port, u8 direction, body}`): frame records are Ethernet frames, gap
//! records (port 0xFFFF, direction 0xFF) count frames the core dropped for
//! this node, and control records (port 0xFFFE, direction 0xFE) carry one
//! JSON object: `subscribe`, `bye` from the node; `state`, `error` from the
//! core. A frame the node receives carries port 0 when it came from the
//! channel and the sender's serial when another node sent it.
//!
//! State machine: CONNECTED --hello--> DECLARED --subscribe--> ACTIVE
//! --bye / EOF--> CLOSED; REJECTED with a reason on a timeout (5 s), a bad
//! version or identity, a full plane (16 nodes) or a protocol violation.
//!
//! Injection (AU-034) goes out on the active channel only when that is the
//! virtual bus or the simulator link — never onto a live NIC — and comes back
//! through the capture reader like any frame. A short signature window then
//! tags it with its node, so the Trace shows `node:<id>` and the fan-out
//! skips the node that sent it (no echo).

use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::channel::Injector;
use crate::host::Engine;
use crate::simlink::{
    encode_control_record, encode_frame_record, encode_gap_record, MonitorRecord, RecordDeframer,
    CONTROL_DIRECTION, CONTROL_PORT_ID,
};

/// PRD §8.3 default port.
pub const NODE_PORT: u16 = 5562;
/// Node protocol version carried by `hello` and `welcome`.
pub const PROTOCOL_VERSION: u32 = 1;
/// AU-033: at most this many nodes attached (CONNECTED, DECLARED or ACTIVE).
pub const MAX_NODES: usize = 16;
/// AU-034: frames queued per node before drops are counted.
pub const QUEUE_FRAMES: usize = 4096;
/// AU-033: a silent peer leaves CONNECTED or DECLARED after this.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long an injected frame waits to come back through the reader.
const SIGNATURE_WINDOW: Duration = Duration::from_secs(2);
const SIGNATURE_CAP: usize = MAX_NODES * QUEUE_FRAMES;
/// Closed and rejected nodes kept for the list.
const HISTORY: usize = 16;
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(200);
const MAX_HELLO_BYTES: usize = 4096;
/// The smallest frame a node may inject: an Ethernet header.
const MIN_FRAME: usize = 14;
const EVENT_NODES_STATE: &str = "nodes:state";

// ---------------------------------------------------------------- states

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NodeState {
    Connected,
    Declared,
    Active,
    Closed,
    Rejected,
}

impl NodeState {
    pub fn is_terminal(self) -> bool {
        matches!(self, NodeState::Closed | NodeState::Rejected)
    }
}

/// What happened to a node, fed to [`next_state`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeEvent {
    /// A valid `hello`.
    Hello,
    /// A `hello` refused (bad version, identity, token, full plane).
    BadHello(String),
    Subscribe,
    Bye,
    Eof,
    Timeout,
    Violation(String),
}

/// AU-033: the node session state machine. Returns the next state and, for
/// a terminal one, its reason. Events a state does not expect are
/// violations (REJECTED), except EOF, which always closes.
pub fn next_state(state: NodeState, event: &NodeEvent) -> (NodeState, Option<String>) {
    use NodeEvent as E;
    use NodeState as S;
    match (state, event) {
        (S::Closed | S::Rejected, _) => (state, None),
        (S::Connected, E::Hello) => (S::Declared, None),
        (S::Connected, E::BadHello(reason)) => (S::Rejected, Some(reason.clone())),
        (S::Declared, E::Subscribe) => (S::Active, None),
        (S::Connected | S::Declared, E::Timeout) => (
            S::Rejected,
            Some(format!(
                "timeout: no {} within {} s",
                if state == S::Connected {
                    "hello"
                } else {
                    "subscribe"
                },
                HANDSHAKE_TIMEOUT.as_secs()
            )),
        ),
        (_, E::Violation(reason)) => (S::Rejected, Some(format!("violation: {reason}"))),
        (S::Declared | S::Active, E::Bye) => (S::Closed, Some("bye".into())),
        (_, E::Eof) => (S::Closed, Some("peer closed".into())),
        (S::Active, E::Timeout) => (state, None),
        (_, other) => (
            S::Rejected,
            Some(format!("violation: {other:?} in state {state:?}")),
        ),
    }
}

// ---------------------------------------------------------------- the hub

/// One node as the list shows it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeInfo {
    /// Session-unique number; the port id of its frames at other nodes.
    pub serial: u32,
    /// Declared node id (empty before `hello`).
    pub id: String,
    pub name: String,
    pub peer: String,
    pub state: NodeState,
    /// Why a CLOSED or REJECTED node ended.
    pub reason: Option<String>,
    pub connected_ms: u64,
    pub state_ms: u64,
    /// Frames the node injected that were sent on the channel.
    pub injected: u64,
    /// Injections refused (no session, channel cannot carry them, bus full).
    pub inject_errors: u64,
    /// Frames queued to the node.
    pub delivered: u64,
    /// Frames dropped because the node's queue (4,096) was full.
    pub dropped: u64,
}

/// `nodes_list` answer.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodesList {
    pub nodes: Vec<NodeInfo>,
    /// Attached nodes (not CLOSED / REJECTED).
    pub attached: usize,
    pub active: usize,
    pub max: usize,
    pub queue_frames: usize,
    /// The bound port, 0 while the node plane is not listening.
    pub port: u16,
    /// Source kind of the running session the nodes can inject into, if any.
    pub inject_channel: Option<String>,
}

struct Entry {
    info: NodeInfo,
    tx: Option<SyncSender<Vec<u8>>>,
    /// Drops since the last gap record reached the queue.
    gap_dropped: u32,
    gap_first_ns: u64,
}

struct SessionLink {
    session: u64,
    kind: &'static str,
    injector: Option<Injector>,
}

/// AU-033..AU-035: the nodes, the reader's fan-out and the signature window.
#[derive(Default)]
pub struct NodeHub {
    nodes: Mutex<Vec<Entry>>,
    history: Mutex<VecDeque<NodeInfo>>,
    next_serial: AtomicU64,
    active: AtomicUsize,
    pending: AtomicUsize,
    signatures: Mutex<VecDeque<(Instant, u64, u32)>>,
    link: Mutex<Option<SessionLink>>,
    port: std::sync::atomic::AtomicU16,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn signature(frame: &[u8]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    frame.hash(&mut hasher);
    hasher.finish()
}

/// AU-035: the Trace source label of a node.
pub fn node_label(id: &str) -> String {
    format!("node:{id}")
}

fn port_id(serial: u32) -> u16 {
    serial.min(u32::from(CONTROL_PORT_ID - 1)) as u16
}

impl NodeHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// The reader of a session says what its channel is; `None` at its end.
    pub fn set_session(&self, session: u64, kind: &'static str, injector: Option<Injector>) {
        if let Ok(mut link) = self.link.lock() {
            *link = Some(SessionLink {
                session,
                kind,
                injector,
            });
        }
    }

    pub fn end_session(&self, session: u64) {
        if let Ok(mut link) = self.link.lock() {
            if link.as_ref().is_some_and(|l| l.session == session) {
                *link = None;
            }
        }
    }

    fn session_info(&self) -> Value {
        match self
            .link
            .lock()
            .ok()
            .and_then(|l| l.as_ref().map(|l| (l.kind, l.injector.is_some())))
        {
            Some((kind, inject)) => json!({ "running": true, "source": kind, "inject": inject }),
            None => json!({ "running": false, "source": null, "inject": false }),
        }
    }

    /// A new connection: CONNECTED, or `Err` when 16 nodes are attached.
    fn register(&self, peer: SocketAddr) -> Result<u32, Box<NodeInfo>> {
        let serial = self.next_serial.fetch_add(1, Ordering::Relaxed) as u32 + 1;
        let now = now_ms();
        let info = NodeInfo {
            serial,
            id: String::new(),
            name: String::new(),
            peer: peer.to_string(),
            state: NodeState::Connected,
            reason: None,
            connected_ms: now,
            state_ms: now,
            injected: 0,
            inject_errors: 0,
            delivered: 0,
            dropped: 0,
        };
        let Ok(mut nodes) = self.nodes.lock() else {
            return Err(Box::new(info));
        };
        if nodes.len() >= MAX_NODES {
            let mut info = info;
            info.state = NodeState::Rejected;
            info.reason = Some(format!("node plane full ({MAX_NODES} nodes attached)"));
            drop(nodes);
            self.remember(info.clone());
            return Err(Box::new(info));
        }
        nodes.push(Entry {
            info,
            tx: None,
            gap_dropped: 0,
            gap_first_ns: 0,
        });
        Ok(serial)
    }

    fn remember(&self, info: NodeInfo) {
        if let Ok(mut history) = self.history.lock() {
            if history.len() == HISTORY {
                history.pop_front();
            }
            history.push_back(info);
        }
    }

    fn with_entry<R>(&self, serial: u32, f: impl FnOnce(&mut Entry) -> R) -> Option<R> {
        let mut nodes = self.nodes.lock().ok()?;
        nodes.iter_mut().find(|e| e.info.serial == serial).map(f)
    }

    fn id_in_use(&self, id: &str) -> bool {
        self.nodes
            .lock()
            .map(|nodes| nodes.iter().any(|e| e.info.id == id))
            .unwrap_or(false)
    }

    /// Applies `event`; returns the new state and its reason. A terminal
    /// state moves the node to the history.
    fn apply(&self, serial: u32, event: &NodeEvent) -> (NodeState, Option<String>) {
        let Ok(mut nodes) = self.nodes.lock() else {
            return (NodeState::Rejected, Some("node table poisoned".into()));
        };
        let Some(pos) = nodes.iter().position(|e| e.info.serial == serial) else {
            return (NodeState::Closed, None);
        };
        let entry = &mut nodes[pos];
        let before = entry.info.state;
        let (state, reason) = next_state(before, event);
        if state != before {
            entry.info.state = state;
            entry.info.state_ms = now_ms();
            if reason.is_some() {
                entry.info.reason.clone_from(&reason);
            }
            if before == NodeState::Active {
                self.active.fetch_sub(1, Ordering::AcqRel);
            }
            if state == NodeState::Active {
                self.active.fetch_add(1, Ordering::AcqRel);
            }
        }
        if state.is_terminal() {
            let entry = nodes.remove(pos);
            drop(nodes);
            self.remember(entry.info);
        }
        (state, reason)
    }

    /// AU-034: the reader's fan-out: every ACTIVE node except `origin`.
    pub fn fanout(&self, ts_ns: u64, dir: u8, wire: &[u8], origin: Option<u32>) {
        if self.active.load(Ordering::Acquire) == 0 {
            return;
        }
        let Ok(mut nodes) = self.nodes.lock() else {
            return;
        };
        let mut record = Vec::with_capacity(wire.len() + 15);
        encode_frame_record(ts_ns, origin.map_or(0, port_id), dir, wire, &mut record);
        for entry in nodes.iter_mut() {
            if entry.info.state != NodeState::Active || Some(entry.info.serial) == origin {
                continue;
            }
            let Some(tx) = &entry.tx else { continue };
            if entry.gap_dropped > 0 {
                let mut gap = Vec::with_capacity(27);
                let span = ts_ns.saturating_sub(entry.gap_first_ns);
                encode_gap_record(entry.gap_first_ns, entry.gap_dropped, span, &mut gap);
                match tx.try_send(gap) {
                    Ok(()) => entry.gap_dropped = 0,
                    Err(_) => {
                        entry.gap_dropped = entry.gap_dropped.saturating_add(1);
                        entry.info.dropped += 1;
                        continue;
                    }
                }
            }
            match tx.try_send(record.clone()) {
                Ok(()) => entry.info.delivered += 1,
                Err(TrySendError::Full(_)) => {
                    if entry.gap_dropped == 0 {
                        entry.gap_first_ns = ts_ns;
                    }
                    entry.gap_dropped = entry.gap_dropped.saturating_add(1);
                    entry.info.dropped += 1;
                }
                Err(TrySendError::Disconnected(_)) => {}
            }
        }
    }

    /// AU-034, AU-035: the node that sent this frame, if it is one of ours
    /// coming back through the channel. Free while nothing is pending.
    pub fn take_origin(&self, wire: &[u8]) -> Option<(u32, String)> {
        if self.pending.load(Ordering::Acquire) == 0 {
            return None;
        }
        let sig = signature(wire);
        let serial = {
            let mut window = self.signatures.lock().ok()?;
            let now = Instant::now();
            while window.front().is_some_and(|(until, _, _)| *until <= now) {
                window.pop_front();
            }
            let found = window.iter().position(|(_, s, _)| *s == sig);
            let serial = found.and_then(|pos| window.remove(pos)).map(|(_, _, n)| n);
            self.pending.store(window.len(), Ordering::Release);
            serial?
        };
        let id = self
            .with_entry(serial, |e| e.info.id.clone())
            .or_else(|| {
                self.history.lock().ok().and_then(|h| {
                    h.iter()
                        .rev()
                        .find(|i| i.serial == serial)
                        .map(|i| i.id.clone())
                })
            })
            .unwrap_or_else(|| serial.to_string());
        Some((serial, node_label(&id)))
    }

    /// AU-034: a node's frame out on the session's channel.
    pub fn inject(&self, serial: u32, frame: &[u8]) -> Result<(), String> {
        let result = self.inject_inner(serial, frame);
        self.with_entry(serial, |e| match &result {
            Ok(()) => e.info.injected += 1,
            Err(_) => e.info.inject_errors += 1,
        });
        result
    }

    fn inject_inner(&self, serial: u32, frame: &[u8]) -> Result<(), String> {
        if frame.len() < MIN_FRAME {
            return Err(format!(
                "frame of {} bytes is shorter than an Ethernet header ({MIN_FRAME})",
                frame.len()
            ));
        }
        let injector = {
            let link = self
                .link
                .lock()
                .map_err(|_| "session poisoned".to_string())?;
            let Some(link) = link.as_ref() else {
                return Err(
                    "no running session: start a capture on the virtual bus or the simulator link"
                        .into(),
                );
            };
            link.injector.clone().ok_or_else(|| {
                format!(
                    "the {} channel cannot carry node frames (virtual bus or simulator link only)",
                    link.kind
                )
            })?
        };
        {
            let mut window = self
                .signatures
                .lock()
                .map_err(|_| "signature window poisoned".to_string())?;
            if window.len() >= SIGNATURE_CAP {
                window.pop_front();
            }
            window.push_back((Instant::now() + SIGNATURE_WINDOW, signature(frame), serial));
            self.pending.store(window.len(), Ordering::Release);
        }
        injector.send(frame).inspect_err(|_| {
            // Not sent, so it will not come back: an identical frame from
            // the channel must not be taken for this node's (and withheld
            // from it as an echo).
            let sig = signature(frame);
            if let Ok(mut window) = self.signatures.lock() {
                if let Some(pos) = window
                    .iter()
                    .rposition(|(_, s, n)| *s == sig && *n == serial)
                {
                    window.remove(pos);
                }
                self.pending.store(window.len(), Ordering::Release);
            }
        })
    }

    /// AU-035: attached nodes first, then the recently ended ones.
    pub fn list(&self) -> NodesList {
        let mut nodes: Vec<NodeInfo> = self
            .nodes
            .lock()
            .map(|n| n.iter().map(|e| e.info.clone()).collect())
            .unwrap_or_default();
        let attached = nodes.len();
        let active = nodes
            .iter()
            .filter(|n| n.state == NodeState::Active)
            .count();
        if let Ok(history) = self.history.lock() {
            nodes.extend(history.iter().rev().cloned());
        }
        NodesList {
            nodes,
            attached,
            active,
            max: MAX_NODES,
            queue_frames: QUEUE_FRAMES,
            port: self.port.load(Ordering::Acquire),
            inject_channel: self.link.lock().ok().and_then(|l| {
                l.as_ref()
                    .filter(|l| l.injector.is_some())
                    .map(|l| l.kind.to_string())
            }),
        }
    }
}

/// Engine state: the node plane's hub.
#[derive(Default)]
pub struct NodePlaneState {
    hub: Arc<NodeHub>,
}

impl NodePlaneState {
    pub fn hub(&self) -> Arc<NodeHub> {
        Arc::clone(&self.hub)
    }

    pub fn list(&self) -> NodesList {
        self.hub.list()
    }
}

/// `nodes_list` (AU-035).
pub fn nodes_list(app: &Engine) -> NodesList {
    app.state::<NodePlaneState>().list()
}

// ---------------------------------------------------------------- server

/// §8.1 posture: loopback unless a token and an allowlist are set.
#[derive(Debug, Clone)]
pub struct NodePlaneConfig {
    pub bind: IpAddr,
    pub port: u16,
    pub token: Option<String>,
    pub allowlist: Vec<IpAddr>,
}

impl NodePlaneConfig {
    /// `RADEAU_NODE_PORT` (default 5562; `off` disables), `RADEAU_NODE_BIND`,
    /// `RADEAU_NODE_ALLOW` (comma-separated IPs) and the automation token
    /// `RADEAU_AUTOMATION_TOKEN`. `None` when switched off.
    pub fn from_env() -> Option<Self> {
        let port = match std::env::var("RADEAU_NODE_PORT") {
            Ok(v) if v.eq_ignore_ascii_case("off") => return None,
            Ok(v) => v.parse().unwrap_or(NODE_PORT),
            Err(_) => NODE_PORT,
        };
        let bind = std::env::var("RADEAU_NODE_BIND")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let allowlist = std::env::var("RADEAU_NODE_ALLOW")
            .map(|v| v.split(',').filter_map(|s| s.trim().parse().ok()).collect())
            .unwrap_or_default();
        let token = std::env::var("RADEAU_AUTOMATION_TOKEN")
            .ok()
            .filter(|v| !v.is_empty());
        Some(Self {
            bind,
            port,
            token,
            allowlist,
        })
    }

    pub fn loopback(port: u16) -> Self {
        Self {
            bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port,
            token: None,
            allowlist: Vec::new(),
        }
    }
}

/// Opens the node plane as the environment says, falling back to loopback
/// when a non-loopback bind lacks the token or the allowlist (as §8.1).
pub fn start(app: Engine) {
    let Some(config) = NodePlaneConfig::from_env() else {
        return;
    };
    let config = match crate::automation::validate_bind(&crate::automation::AutomationConfig {
        bind: config.bind,
        port: config.port,
        token: config.token.clone(),
        allowlist: config.allowlist.clone(),
    }) {
        Ok(()) => config,
        Err(error) => {
            node_log(
                crate::log::Level::Error,
                "nodes",
                "node plane bind refused",
                json!({ "error": error.replace("automation", "node plane"), "requestedBind": config.bind.to_string() }),
            );
            NodePlaneConfig {
                bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
                ..config
            }
        }
    };
    let _ = start_with(app, config);
}

/// Binds and serves on a background thread; returns the bound address.
pub fn start_with(app: Engine, config: NodePlaneConfig) -> std::io::Result<SocketAddr> {
    let addr = SocketAddr::new(config.bind, config.port);
    let listener = match TcpListener::bind(addr) {
        Ok(l) => l,
        Err(error) => {
            node_log(
                crate::log::Level::Error,
                "nodes",
                "node plane listen failed",
                json!({ "addr": addr.to_string(), "error": error.to_string() }),
            );
            return Err(error);
        }
    };
    let bound = listener.local_addr().unwrap_or(addr);
    let hub = app.state::<NodePlaneState>().hub();
    hub.port.store(bound.port(), Ordering::Release);
    node_log(
        crate::log::Level::Info,
        "nodes",
        "node plane listening",
        json!({ "addr": bound.to_string() }),
    );
    let config = Arc::new(config);
    let _ = std::thread::Builder::new()
        .name("node-plane".into())
        .spawn(move || {
            for accepted in listener.incoming() {
                let Ok(stream) = accepted else { continue };
                let Ok(peer) = stream.peer_addr() else {
                    continue;
                };
                if !peer.ip().is_loopback() && !config.allowlist.contains(&peer.ip()) {
                    node_log(
                        crate::log::Level::Warn,
                        "nodes",
                        "node peer not allowed",
                        json!({ "peer": peer.to_string() }),
                    );
                    continue;
                }
                let app = app.clone();
                let hub = Arc::clone(&hub);
                let config = Arc::clone(&config);
                let _ = std::thread::Builder::new()
                    .name("node-conn".into())
                    .spawn(move || serve_node(&app, &hub, stream, peer, &config));
            }
        });
    Ok(bound)
}

/// The app log; silent in unit tests, which share the global logger with
/// the log module's own line-counting tests.
fn node_log(level: crate::log::Level, area: &str, message: &str, data: Value) {
    #[cfg(not(test))]
    crate::log::log(level, area, message, data);
    #[cfg(test)]
    let _ = (level, area, message, data);
}

fn emit_nodes(app: &Engine, hub: &NodeHub) {
    let _ = app.emit(EVENT_NODES_STATE, hub.list());
}

fn log_transition(serial: u32, id: &str, state: NodeState, reason: Option<&str>) {
    node_log(
        if state == NodeState::Rejected {
            crate::log::Level::Warn
        } else {
            crate::log::Level::Info
        },
        "nodes",
        "node state",
        json!({ "serial": serial, "node": id, "state": state, "reason": reason }),
    );
}

#[derive(Deserialize)]
struct Hello {
    #[serde(rename = "type")]
    kind: String,
    version: Option<u32>,
    node: Option<String>,
    name: Option<String>,
    token: Option<String>,
}

fn valid_id(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Reads one `\n`-terminated line before `deadline`.
fn read_line(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
    deadline: Instant,
) -> Result<String, NodeEvent> {
    let mut scratch = [0u8; 1024];
    loop {
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line = String::from_utf8_lossy(&buf[..pos]).into_owned();
            buf.drain(..=pos);
            return Ok(line);
        }
        if buf.len() > MAX_HELLO_BYTES {
            return Err(NodeEvent::Violation(format!(
                "hello longer than {MAX_HELLO_BYTES} bytes"
            )));
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(NodeEvent::Timeout);
        }
        let _ = stream.set_read_timeout(Some(left));
        match stream.read(&mut scratch) {
            Ok(0) => return Err(NodeEvent::Eof),
            Ok(n) => buf.extend_from_slice(&scratch[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return Err(NodeEvent::Timeout)
            }
            Err(_) => return Err(NodeEvent::Eof),
        }
    }
}

/// The write half: records go out whole, from the fan-out queue and replies.
struct Out(Mutex<TcpStream>);

impl Out {
    fn bytes(&self, data: &[u8]) -> std::io::Result<()> {
        let mut s = self
            .0
            .lock()
            .map_err(|_| std::io::Error::other("writer poisoned"))?;
        s.write_all(data)
    }

    fn line(&self, value: &Value) -> std::io::Result<()> {
        let mut text = value.to_string();
        text.push('\n');
        self.bytes(text.as_bytes())
    }

    fn control(&self, value: &Value) -> std::io::Result<()> {
        let mut record = Vec::new();
        encode_control_record(0, value, &mut record);
        self.bytes(&record)
    }
}

fn serve_node(
    app: &Engine,
    hub: &Arc<NodeHub>,
    mut stream: TcpStream,
    peer: SocketAddr,
    config: &NodePlaneConfig,
) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let serial = match hub.register(peer) {
        Ok(serial) => serial,
        Err(info) => {
            log_transition(info.serial, "", info.state, info.reason.as_deref());
            let mut text = json!({ "type": "rejected", "reason": info.reason }).to_string();
            text.push('\n');
            let _ = stream.write_all(text.as_bytes());
            emit_nodes(app, hub);
            return;
        }
    };
    log_transition(serial, "", NodeState::Connected, None);
    emit_nodes(app, hub);
    let Ok(writer) = stream.try_clone() else {
        finish(app, hub, serial, "", &NodeEvent::Eof, None);
        return;
    };
    let out = Arc::new(Out(Mutex::new(writer)));
    // CONNECTED -> DECLARED
    let mut buf = Vec::new();
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    let hello = match read_line(&mut stream, &mut buf, deadline) {
        Ok(line) => line,
        Err(event) => {
            finish(app, hub, serial, "", &event, Some(&out));
            return;
        }
    };
    let id = match check_hello(hub, &hello, config) {
        Ok((id, name)) => {
            hub.with_entry(serial, |e| {
                e.info.id.clone_from(&id);
                e.info.name = name;
            });
            id
        }
        Err(reason) => {
            finish(
                app,
                hub,
                serial,
                "",
                &NodeEvent::BadHello(reason),
                Some(&out),
            );
            return;
        }
    };
    hub.apply(serial, &NodeEvent::Hello);
    log_transition(serial, &id, NodeState::Declared, None);
    let welcome = json!({
        "type": "welcome",
        "version": PROTOCOL_VERSION,
        "node": id,
        "serial": serial,
        "session": hub.session_info(),
        "capabilities": {
            "framing": "ecu-netsim-monitor/1",
            "maxNodes": MAX_NODES,
            "queueFrames": QUEUE_FRAMES,
            "maxRecordBytes": crate::simlink::MAX_RECORD_LEN,
            "inject": true,
            "transmit": ["virtual", "sim"],
        },
    });
    if out.line(&welcome).is_err() {
        finish(app, hub, serial, &id, &NodeEvent::Eof, None);
        return;
    }
    emit_nodes(app, hub);
    // DECLARED / ACTIVE: binary records.
    let mut deframer = RecordDeframer::new();
    deframer.push(&buf);
    let mut scratch = vec![0u8; 16 * 1024];
    let mut state = NodeState::Declared;
    let mut writer_stop: Option<Arc<AtomicBool>> = None;
    // DECLARED has its own 5 s from the welcome.
    let declared_until = Instant::now() + HANDSHAKE_TIMEOUT;
    let end = loop {
        // Every complete record first.
        let record = match deframer.next_record() {
            Ok(r) => r,
            Err(e) => break NodeEvent::Violation(e),
        };
        if let Some(record) = record {
            match record {
                MonitorRecord::Gap { .. } => {}
                MonitorRecord::Frame {
                    port_id,
                    direction,
                    frame,
                    ..
                } if port_id == CONTROL_PORT_ID && direction == CONTROL_DIRECTION => {
                    let message: Value = match serde_json::from_slice(&frame) {
                        Ok(v) => v,
                        Err(e) => break NodeEvent::Violation(format!("control record JSON: {e}")),
                    };
                    match message.get("type").and_then(Value::as_str) {
                        Some("subscribe") if state == NodeState::Declared => {
                            let (tx, rx) = std::sync::mpsc::sync_channel(QUEUE_FRAMES);
                            hub.with_entry(serial, |e| e.tx = Some(tx));
                            let stop = Arc::new(AtomicBool::new(false));
                            spawn_writer(Arc::clone(&out), rx, Arc::clone(&stop));
                            writer_stop = Some(stop);
                            state = hub.apply(serial, &NodeEvent::Subscribe).0;
                            log_transition(serial, &id, state, None);
                            let _ = out.control(&json!({ "type": "state", "state": state }));
                            emit_nodes(app, hub);
                        }
                        Some("subscribe") => {
                            let _ = out.control(
                                &json!({ "type": "error", "error": "already subscribed" }),
                            );
                        }
                        Some("bye") => break NodeEvent::Bye,
                        Some(other) => {
                            break NodeEvent::Violation(format!(
                                "unknown control message {other:?}"
                            ))
                        }
                        None => break NodeEvent::Violation("control record without a type".into()),
                    }
                }
                MonitorRecord::Frame { frame, .. } => {
                    if state != NodeState::Active {
                        let _ = out.control(&json!({
                            "type": "error",
                            "error": "subscribe before injecting frames",
                        }));
                        hub.with_entry(serial, |e| e.info.inject_errors += 1);
                    } else if let Err(error) = hub.inject(serial, &frame) {
                        let _ = out.control(&json!({ "type": "error", "error": error }));
                    }
                }
            }
            continue;
        }
        // Then read more.
        let timeout = if state == NodeState::Declared {
            let left = declared_until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break NodeEvent::Timeout;
            }
            left.min(POLL)
        } else {
            POLL
        };
        let _ = stream.set_read_timeout(Some(timeout));
        match stream.read(&mut scratch) {
            Ok(0) => break NodeEvent::Eof,
            Ok(n) => deframer.push(&scratch[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break NodeEvent::Eof,
        }
    };
    if let Some(stop) = writer_stop {
        stop.store(true, Ordering::Release);
    }
    finish(app, hub, serial, &id, &end, Some(&out));
}

fn spawn_writer(out: Arc<Out>, rx: Receiver<Vec<u8>>, stop: Arc<AtomicBool>) {
    let _ = std::thread::Builder::new()
        .name("node-writer".into())
        .spawn(move || {
            while !stop.load(Ordering::Acquire) {
                match rx.recv_timeout(POLL) {
                    Ok(bytes) => {
                        if out.bytes(&bytes).is_err() {
                            // A node that did not read for WRITE_TIMEOUT has a
                            // record cut in half: close it, so its session
                            // ends instead of staying ACTIVE with no writer.
                            if let Ok(s) = out.0.lock() {
                                let _ = s.shutdown(std::net::Shutdown::Both);
                            }
                            return;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        });
}

fn check_hello(
    hub: &NodeHub,
    line: &str,
    config: &NodePlaneConfig,
) -> Result<(String, String), String> {
    let hello: Hello =
        serde_json::from_str(line.trim()).map_err(|e| format!("hello is not JSON: {e}"))?;
    if hello.kind != "hello" {
        return Err(format!("expected hello, got {:?}", hello.kind));
    }
    match hello.version {
        Some(PROTOCOL_VERSION) => {}
        Some(v) => return Err(format!("protocol version {v}, expected {PROTOCOL_VERSION}")),
        None => {
            return Err(format!(
                "hello without version (expected {PROTOCOL_VERSION})"
            ))
        }
    }
    if let Some(token) = &config.token {
        if hello.token.as_deref() != Some(token.as_str()) {
            return Err("unauthenticated: hello token does not match".into());
        }
    }
    let id = hello.node.unwrap_or_default();
    if !valid_id(&id) {
        return Err(format!(
            "node id {id:?} must be 1-32 letters, digits, '-', '_' or '.'"
        ));
    }
    if hub.id_in_use(&id) {
        return Err(format!("node id {id:?} is already attached"));
    }
    let name = hello
        .name
        .filter(|n| !n.trim().is_empty())
        .map(|n| n.chars().take(64).collect())
        .unwrap_or_else(|| id.clone());
    Ok((id, name))
}

/// Ends a node: the state machine's terminal state, the reply, the log.
fn finish(
    app: &Engine,
    hub: &NodeHub,
    serial: u32,
    id: &str,
    event: &NodeEvent,
    out: Option<&Arc<Out>>,
) {
    let before = hub
        .with_entry(serial, |e| e.info.state)
        .unwrap_or(NodeState::Closed);
    let (state, reason) = hub.apply(serial, event);
    let (state, reason) = if state.is_terminal() {
        (state, reason)
    } else {
        // An event that does not end the state (cannot happen at the end of
        // a connection): close it anyway.
        hub.apply(serial, &NodeEvent::Eof)
    };
    log_transition(serial, id, state, reason.as_deref());
    if let Some(out) = out {
        if before == NodeState::Connected {
            let _ = out.line(&json!({ "type": "rejected", "reason": reason }));
        } else if *event != NodeEvent::Eof {
            let _ = out.control(&json!({ "type": "state", "state": state, "reason": reason }));
        }
        if let Ok(s) = out.0.lock() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
    emit_nodes(app, hub);
}

#[cfg(test)]
mod tests;
