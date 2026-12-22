//! A scripted DoIP entity: an edge node (gateway) with ECUs behind it, on
//! TCP and UDP 13400 (SRS_diagnostics §2). It is the bench for every DG test:
//! each behaviour a real vehicle can show — late answers, 0x78 chains,
//! NACKs, refused routing activation, resets with TCP dropped or kept,
//! half-open connections, idle close — is a script line, and every message
//! in and out is logged with monotonic and wall-clock stamps so a test can
//! compare the tester's view with the entity's.

use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};

// ---------------------------------------------------------------- config

fn de_addr<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Num(u64),
        Text(String),
    }
    match Raw::deserialize(d)? {
        Raw::Num(n) => u16::try_from(n).map_err(serde::de::Error::custom),
        Raw::Text(t) => {
            let t = t.trim();
            let digits = t
                .strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .unwrap_or(t);
            u16::from_str_radix(digits, 16).map_err(serde::de::Error::custom)
        }
    }
}

fn de_addrs<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u16>, D::Error> {
    #[derive(Deserialize)]
    struct A(#[serde(deserialize_with = "de_addr")] u16);
    Ok(Vec::<A>::deserialize(d)?.into_iter().map(|a| a.0).collect())
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct SimConfig {
    pub listen: SocketAddr,
    pub udp: bool,
    #[serde(deserialize_with = "de_addr")]
    pub logical_address: u16,
    #[serde(deserialize_with = "de_addr")]
    pub functional_address: u16,
    pub vin: String,
    pub eid: String,
    pub gid: String,
    pub ecus: Vec<EcuConfig>,
    pub routing: RoutingConfig,
    /// Tester addresses accepted; empty accepts any.
    #[serde(deserialize_with = "de_addrs")]
    pub testers: Vec<u16>,
    pub max_sockets: usize,
    /// Send an alive check request to every registered socket this often.
    pub alive_check_every_ms: Option<u64>,
    /// T_TCP_Initial_Inactivity: close a socket without routing activation.
    pub initial_inactivity_ms: u64,
    /// T_TCP_General_Inactivity: close an idle socket (5 min in ISO).
    pub idle_close_ms: u64,
    pub ack_delay_ms: u64,
    pub max_data_size: usize,
    /// S3 server: a non-default session falls back after this much silence.
    pub s3_ms: u64,
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:13400".parse().expect("valid"),
            udp: true,
            logical_address: 0x1000,
            functional_address: 0xE400,
            vin: "RADEAUSIM00000001".into(),
            eid: "02AABBCCDD01".into(),
            gid: "02AABBCCDD00".into(),
            ecus: vec![EcuConfig {
                address: 0x1001,
                name: "ECU_A".into(),
                ..EcuConfig::default()
            }],
            routing: RoutingConfig::default(),
            testers: Vec::new(),
            max_sockets: 4,
            alive_check_every_ms: None,
            initial_inactivity_ms: 2000,
            idle_close_ms: 300_000,
            ack_delay_ms: 0,
            max_data_size: 1024 * 1024,
            s3_ms: 5000,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct RoutingConfig {
    /// Codes answered to successive activations before the normal 0x10.
    pub codes: Vec<u8>,
    /// Answer 0x03 while another socket holds the tester address, without
    /// alive-checking it first.
    pub hold_old_socket: bool,
    pub delay_ms: u64,
    /// Answer 0x11 first, then 0x10 after `confirm_delay_ms`.
    pub confirm: bool,
    pub confirm_delay_ms: u64,
    /// Never answer routing activation.
    pub silent: bool,
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self {
            codes: Vec::new(),
            hold_old_socket: false,
            delay_ms: 0,
            confirm: false,
            confirm_delay_ms: 500,
            silent: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct EcuConfig {
    #[serde(deserialize_with = "de_addr")]
    pub address: u16,
    pub name: String,
    pub rules: Vec<Rule>,
    /// Data identifiers answered by 0x22 (hex DID → hex data).
    pub dids: HashMap<String, String>,
    /// What a positive 0x11 does.
    pub reset: ResetSpec,
    /// After coming back from a reset, answer this NRC for `boot_busy_ms`.
    pub boot_busy_ms: u64,
    pub boot_nrc: u8,
}

impl Default for EcuConfig {
    fn default() -> Self {
        Self {
            address: 0x1001,
            name: "ECU".into(),
            rules: Vec::new(),
            dids: HashMap::new(),
            reset: ResetSpec::default(),
            boot_busy_ms: 0,
            boot_nrc: 0x22,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ResetSpec {
    pub down_ms: u64,
    /// "drop": the entity itself reboots, TCP goes down and connects are
    /// refused until it is back. "keep": an ECU behind the gateway reboots,
    /// TCP stays up and the gateway NACKs it with targetUnreachable.
    pub tcp: TcpOnReset,
}

impl Default for ResetSpec {
    fn default() -> Self {
        Self {
            down_ms: 1000,
            tcp: TcpOnReset::Keep,
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TcpOnReset {
    Drop,
    Keep,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rule {
    /// Hex prefix of the UDS request.
    #[serde(rename = "match")]
    pub prefix: String,
    /// Apply this many times, then fall through to the next rule.
    #[serde(default)]
    pub times: Option<u32>,
    pub actions: Vec<Act>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Act {
    #[serde(default)]
    pub delay_ms: Option<u64>,
    #[serde(default)]
    pub pending: Option<u32>,
    #[serde(default)]
    pub every_ms: Option<u64>,
    #[serde(default)]
    pub respond: Option<String>,
    #[serde(default)]
    pub nrc: Option<u8>,
    /// The built-in answer.
    #[serde(default)]
    pub auto: Option<bool>,
    /// Diagnostic NACK with this code instead of the ack (first action only).
    #[serde(default)]
    pub nack: Option<u8>,
    /// No diagnostic ack (first action only).
    #[serde(default)]
    pub no_ack: Option<bool>,
    /// Write these bytes as they are on the connection.
    #[serde(default)]
    pub send_raw: Option<String>,
    /// "fin" or "rst".
    #[serde(default)]
    pub close: Option<String>,
    #[serde(default)]
    pub reset: Option<ResetSpec>,
    /// Stop reading and writing on this connection, without closing it.
    #[serde(default)]
    pub half_open: Option<bool>,
}

// ---------------------------------------------------------------- log

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    pub seq: u64,
    pub mono_ns: u64,
    pub epoch_ns: u64,
    pub conn: u64,
    pub dir: &'static str,
    pub kind: String,
    pub hex: String,
    pub detail: Value,
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02X}");
    }
    s
}

pub fn parse_hex(text: &str) -> Vec<u8> {
    let digits: String = text.chars().filter(char::is_ascii_hexdigit).collect();
    (0..digits.len() / 2)
        .map(|i| u8::from_str_radix(&digits[2 * i..2 * i + 2], 16).unwrap_or(0))
        .collect()
}

fn msg(pt: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&[0x02, 0xFD]);
    out.extend_from_slice(&pt.to_be_bytes());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(body);
    out
}

// ---------------------------------------------------------------- state

struct Conn {
    id: u64,
    writer: Mutex<TcpStream>,
    version: Mutex<u8>,
    tester: Mutex<Option<u16>>,
    alive_answered: Mutex<Option<Instant>>,
    half_open: AtomicBool,
    closed: AtomicBool,
}

struct EcuState {
    down_until: Option<Instant>,
    busy_until: Option<Instant>,
    session: u8,
    last_request: Instant,
    seed_sent: bool,
    challenge: Option<[u8; 16]>,
    authenticated: bool,
    rule_uses: HashMap<usize, u32>,
    /// DG-056: a RequestDownload / RequestUpload in progress.
    transfer: Option<SimTransfer>,
}

/// Built-in transfer: the counter the next 0x36 must carry and the bytes
/// still to move.
struct SimTransfer {
    upload: bool,
    next: u8,
    remaining: u64,
}

/// maxNumberOfBlockLength the built-in transfer offers (SID and counter
/// included): 0x0102, so 256 data bytes per block.
pub const SIM_MAX_BLOCK: u16 = 0x0102;

struct Inner {
    cfg: Mutex<SimConfig>,
    base: Instant,
    log: Mutex<VecDeque<LogEntry>>,
    next_seq: AtomicU64,
    next_conn: AtomicU64,
    conns: Mutex<HashMap<u64, Arc<Conn>>>,
    ecus: Mutex<HashMap<u16, EcuState>>,
    entity_down_until: Mutex<Option<Instant>>,
    routing_codes: Mutex<VecDeque<u8>>,
    stop: AtomicBool,
    print: bool,
    local: SocketAddr,
}

/// A running simulator. Dropping it stops every thread and closes every socket.
pub struct Sim {
    inner: Arc<Inner>,
}

const LOG_CAP: usize = 200_000;

impl Sim {
    /// Starts the simulator. `listen` port 0 picks a free port (see [`Sim::addr`]).
    pub fn start(cfg: SimConfig, print: bool) -> std::io::Result<Self> {
        // TCP and UDP share one port number. With port 0 the system picks a
        // free TCP port whose UDP twin can be taken by someone else, so a
        // taken twin means: pick again.
        let mut attempt = 0;
        let (listener, local, udp) = loop {
            let listener = bind_listener(cfg.listen)?;
            let local = listener.local_addr()?;
            if !cfg.udp {
                break (listener, local, None);
            }
            match UdpSocket::bind(SocketAddr::new(cfg.listen.ip(), local.port())) {
                Ok(udp) => break (listener, local, Some(udp)),
                Err(error)
                    if cfg.listen.port() == 0
                        && error.kind() == std::io::ErrorKind::AddrInUse
                        && attempt < 16 =>
                {
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        };
        let now = Instant::now();
        let ecus = cfg
            .ecus
            .iter()
            .map(|e| (e.address, fresh_ecu(now)))
            .collect();
        let inner = Arc::new(Inner {
            routing_codes: Mutex::new(cfg.routing.codes.iter().copied().collect()),
            cfg: Mutex::new(cfg),
            base: now,
            log: Mutex::new(VecDeque::new()),
            next_seq: AtomicU64::new(1),
            next_conn: AtomicU64::new(1),
            conns: Mutex::new(HashMap::new()),
            ecus: Mutex::new(ecus),
            entity_down_until: Mutex::new(None),
            stop: AtomicBool::new(false),
            print,
            local,
        });
        let i = Arc::clone(&inner);
        thread::spawn(move || accept_loop(&i, Some(listener)));
        if let Some(udp) = udp {
            let i = Arc::clone(&inner);
            thread::spawn(move || udp_loop(&i, &udp));
        }
        let i = Arc::clone(&inner);
        thread::spawn(move || timer_loop(&i));
        inner.log(
            0,
            "state",
            "started",
            &[],
            json!({ "listen": local.to_string() }),
        );
        Ok(Self { inner })
    }

    pub fn addr(&self) -> SocketAddr {
        self.inner.local
    }

    /// Log entries with `seq > after`.
    pub fn log_after(&self, after: u64) -> Vec<LogEntry> {
        self.inner
            .log
            .lock()
            .map_or_default(|l| l.iter().filter(|e| e.seq > after).cloned().collect())
    }

    pub fn log(&self) -> Vec<LogEntry> {
        self.log_after(0)
    }

    /// Resets an ECU now, as a positive 0x11 would.
    pub fn reset(&self, ecu: u16, spec: &ResetSpec) {
        self.inner.reset(ecu, spec, 0);
    }

    /// Closes every tester connection with FIN or RST.
    pub fn close_all(&self, rst: bool) {
        self.inner.close_all(rst);
    }

    /// Stops reading and writing on every connection without closing it.
    pub fn half_open_all(&self) {
        for c in self.inner.conns.lock().expect("conns").values() {
            c.half_open.store(true, Ordering::SeqCst);
        }
        self.inner.log(0, "state", "halfOpen", &[], Value::Null);
    }

    /// Sends one alive check request on every registered connection.
    pub fn alive_check_all(&self) {
        self.inner.alive_check_all();
    }

    /// Replaces the ECUs' scripts (rules, DIDs, reset behaviour).
    pub fn set_ecus(&self, ecus: Vec<EcuConfig>) {
        let now = Instant::now();
        let mut states = self.inner.ecus.lock().expect("ecus");
        for e in &ecus {
            states
                .entry(e.address)
                .or_insert_with(|| fresh_ecu(now))
                .rule_uses
                .clear();
        }
        self.inner.cfg.lock().expect("cfg").ecus = ecus;
    }

    pub fn set_routing_codes(&self, codes: &[u8]) {
        *self.inner.routing_codes.lock().expect("codes") = codes.iter().copied().collect();
    }

    pub fn update(&self, f: impl FnOnce(&mut SimConfig)) {
        f(&mut self.inner.cfg.lock().expect("cfg"));
    }

    /// A JSON control command (the binary's `--control` port uses this).
    pub fn control(&self, cmd: &Value) -> Value {
        let name = cmd.get("cmd").and_then(Value::as_str).unwrap_or("");
        let addr = |key: &str| {
            cmd.get(key).and_then(|v| {
                v.as_u64().and_then(|n| u16::try_from(n).ok()).or_else(|| {
                    v.as_str()
                        .and_then(|s| u16::from_str_radix(s.trim_start_matches("0x"), 16).ok())
                })
            })
        };
        match name {
            "log" => {
                json!({ "entries": self.log_after(cmd.get("after").and_then(Value::as_u64).unwrap_or(0)) })
            }
            "reset" => {
                let spec: ResetSpec = cmd
                    .get("spec")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                let ecu = addr("ecu").unwrap_or(0x1001);
                self.reset(ecu, &spec);
                json!({ "ok": true })
            }
            "closeAll" => {
                self.close_all(cmd.get("how").and_then(Value::as_str) == Some("rst"));
                json!({ "ok": true })
            }
            "halfOpen" => {
                self.half_open_all();
                json!({ "ok": true })
            }
            "aliveCheck" => {
                self.alive_check_all();
                json!({ "ok": true })
            }
            "routingCodes" => {
                let codes: Vec<u8> = cmd
                    .get("codes")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                self.set_routing_codes(&codes);
                json!({ "ok": true })
            }
            "ecus" => match cmd
                .get("ecus")
                .map(|v| serde_json::from_value::<Vec<EcuConfig>>(v.clone()))
            {
                Some(Ok(ecus)) => {
                    self.set_ecus(ecus);
                    json!({ "ok": true })
                }
                Some(Err(e)) => json!({ "error": e.to_string() }),
                None => json!({ "error": "ecus missing" }),
            },
            _ => json!({ "error": format!("unknown cmd {name:?}") }),
        }
    }
}

impl Drop for Sim {
    fn drop(&mut self) {
        self.inner.stop.store(true, Ordering::SeqCst);
        self.inner.close_all(true);
    }
}

fn fresh_ecu(now: Instant) -> EcuState {
    EcuState {
        down_until: None,
        busy_until: None,
        session: 1,
        last_request: now,
        seed_sent: false,
        challenge: None,
        authenticated: false,
        rule_uses: HashMap::new(),
        transfer: None,
    }
}

fn bind_listener(addr: SocketAddr) -> std::io::Result<TcpListener> {
    use socket2::{Domain, Socket, Type};
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, None)?;
    socket.set_reuse_address(true)?;
    socket.bind(&addr.into())?;
    socket.listen(16)?;
    let listener: TcpListener = socket.into();
    listener.set_nonblocking(true)?;
    Ok(listener)
}

impl Inner {
    fn stamp(&self) -> (u64, u64) {
        let mono = self.base.elapsed().as_nanos() as u64;
        let epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        (mono, epoch)
    }

    fn log(&self, conn: u64, dir: &'static str, kind: &str, bytes: &[u8], detail: Value) {
        let (mono_ns, epoch_ns) = self.stamp();
        let entry = LogEntry {
            seq: self.next_seq.fetch_add(1, Ordering::SeqCst),
            mono_ns,
            epoch_ns,
            conn,
            dir,
            kind: kind.to_string(),
            hex: hex(&bytes[..bytes.len().min(256)]),
            detail,
        };
        if self.print {
            if let Ok(line) = serde_json::to_string(&entry) {
                println!("{line}");
            }
        }
        if let Ok(mut log) = self.log.lock() {
            log.push_back(entry);
            while log.len() > LOG_CAP {
                log.pop_front();
            }
        }
    }

    fn send(&self, conn: &Conn, kind: &str, bytes: &[u8], detail: Value) -> bool {
        if conn.half_open.load(Ordering::SeqCst) || conn.closed.load(Ordering::SeqCst) {
            return false;
        }
        // Logged just before the write, under the writer lock: the answer to
        // this message can never be logged ahead of it.
        let mut w = conn.writer.lock().expect("writer");
        self.log(conn.id, "tx", kind, bytes, detail);
        let ok = w.write_all(bytes).is_ok();
        drop(w);
        ok
    }

    fn close(&self, conn: &Conn, rst: bool, why: &str) {
        if conn.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let w = conn.writer.lock().expect("writer");
        if rst {
            // RST when the last handle closes: the connection thread sees
            // `closed` and drops its handle; no shutdown, which sends a FIN.
            let _ = socket2::SockRef::from(&*w).set_linger(Some(Duration::ZERO));
        } else {
            let _ = w.shutdown(Shutdown::Both);
        }
        drop(w);
        self.log(
            conn.id,
            "state",
            "close",
            &[],
            json!({ "how": if rst { "rst" } else { "fin" }, "why": why }),
        );
    }

    fn close_all(&self, rst: bool) {
        let conns: Vec<Arc<Conn>> = self
            .conns
            .lock()
            .expect("conns")
            .values()
            .cloned()
            .collect();
        for c in conns {
            self.close(&c, rst, "closeAll");
        }
    }

    fn alive_check_all(&self) {
        let conns: Vec<Arc<Conn>> = self
            .conns
            .lock()
            .expect("conns")
            .values()
            .cloned()
            .collect();
        for c in conns {
            if c.tester.lock().expect("tester").is_some() {
                self.send(&c, "aliveCheckRequest", &msg(0x0007, &[]), Value::Null);
            }
        }
    }

    fn reset(&self, ecu: u16, spec: &ResetSpec, after_ms: u64) {
        if after_ms > 0 {
            thread::sleep(Duration::from_millis(after_ms));
        }
        let now = Instant::now();
        let until = now + Duration::from_millis(spec.down_ms);
        let boot = {
            let cfg = self.cfg.lock().expect("cfg");
            cfg.ecus
                .iter()
                .find(|e| e.address == ecu)
                .map_or(0, |e| e.boot_busy_ms)
        };
        let reset_ecus: Vec<u16> = if spec.tcp == TcpOnReset::Drop {
            self.ecus.lock().expect("ecus").keys().copied().collect()
        } else {
            vec![ecu]
        };
        {
            let mut ecus = self.ecus.lock().expect("ecus");
            for a in reset_ecus {
                let mut st = fresh_ecu(now);
                st.down_until = Some(until);
                st.busy_until = Some(until + Duration::from_millis(boot));
                ecus.insert(a, st);
            }
        }
        self.log(
            0,
            "state",
            "reset",
            &[],
            json!({ "ecu": format!("0x{ecu:04X}"), "downMs": spec.down_ms, "tcp": spec.tcp, "bootBusyMs": boot }),
        );
        if spec.tcp == TcpOnReset::Drop {
            *self.entity_down_until.lock().expect("down") = Some(until);
            self.close_all(false);
        }
    }

    fn ecu_up(&self, ecu: u16) -> bool {
        let mut ecus = self.ecus.lock().expect("ecus");
        let Some(st) = ecus.get_mut(&ecu) else {
            return false;
        };
        match st.down_until {
            Some(t) if Instant::now() < t => false,
            Some(_) => {
                st.down_until = None;
                drop(ecus);
                self.log(
                    0,
                    "state",
                    "ecuUp",
                    &[],
                    json!({ "ecu": format!("0x{ecu:04X}") }),
                );
                true
            }
            None => true,
        }
    }
}

// ---------------------------------------------------------------- threads

// MO-001: scripted delays (P2 just inside or outside its limit) must keep
// their timing on macOS, which coalesces the timers of ordinary threads.
// Same as radeau_proto::timing (this crate has no RadEAU dependencies).
/// Asks for precise timer wake-ups on the calling thread. Returns whether
/// the platform granted them; elsewhere than macOS this is a no-op (Windows
/// raises the timer resolution itself, Linux sleeps precisely).
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn precise_wakeups() -> bool {
    #[repr(C)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }
    #[repr(C)]
    struct TimeConstraint {
        period: u32,
        computation: u32,
        constraint: u32,
        preemptible: i32,
    }
    const THREAD_TIME_CONSTRAINT_POLICY: u32 = 2;
    const THREAD_TIME_CONSTRAINT_POLICY_COUNT: u32 = 4;
    extern "C" {
        fn mach_timebase_info(info: *mut Timebase) -> i32;
        fn pthread_self() -> usize;
        fn pthread_mach_thread_np(thread: usize) -> u32;
        fn thread_policy_set(thread: u32, flavor: u32, info: *mut i32, count: u32) -> i32;
    }
    let mut timebase = Timebase { numer: 0, denom: 0 };
    // SAFETY: writes the two fields of a local struct.
    if unsafe { mach_timebase_info(std::ptr::addr_of_mut!(timebase)) } != 0 || timebase.numer == 0 {
        return false;
    }
    let ticks = |ns: u64| {
        u32::try_from(ns * u64::from(timebase.denom) / u64::from(timebase.numer))
            .unwrap_or(u32::MAX)
    };
    let mut policy = TimeConstraint {
        period: ticks(1_000_000),
        computation: ticks(500_000),
        constraint: ticks(1_000_000),
        preemptible: 1,
    };
    // SAFETY: the Mach port of the calling thread (no reference taken) and a
    // policy struct of exactly THREAD_TIME_CONSTRAINT_POLICY_COUNT integers.
    unsafe {
        thread_policy_set(
            pthread_mach_thread_np(pthread_self()),
            THREAD_TIME_CONSTRAINT_POLICY,
            std::ptr::addr_of_mut!(policy).cast(),
            THREAD_TIME_CONSTRAINT_POLICY_COUNT,
        ) == 0
    }
}

/// See the macOS version: nothing to do on this platform.
#[cfg(not(target_os = "macos"))]
fn precise_wakeups() -> bool {
    false
}

fn accept_loop(inner: &Arc<Inner>, mut listener: Option<TcpListener>) {
    while !inner.stop.load(Ordering::SeqCst) {
        let down = *inner.entity_down_until.lock().expect("down");
        if let Some(until) = down {
            if Instant::now() < until {
                if listener.take().is_some() {
                    inner.log(0, "state", "listenerClosed", &[], Value::Null);
                }
                thread::sleep(Duration::from_millis(1));
                continue;
            }
            *inner.entity_down_until.lock().expect("down") = None;
            match bind_listener(inner.local) {
                Ok(l) => {
                    listener = Some(l);
                    inner.log(0, "state", "entityUp", &[], Value::Null);
                }
                Err(e) => {
                    inner.log(
                        0,
                        "state",
                        "rebindFailed",
                        &[],
                        json!({ "error": e.to_string() }),
                    );
                    thread::sleep(Duration::from_millis(5));
                    *inner.entity_down_until.lock().expect("down") = Some(Instant::now());
                    continue;
                }
            }
        }
        let Some(l) = listener.as_ref() else {
            thread::sleep(Duration::from_millis(1));
            continue;
        };
        match l.accept() {
            Ok((stream, peer)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_nodelay(true);
                let id = inner.next_conn.fetch_add(1, Ordering::SeqCst);
                let Ok(writer) = stream.try_clone() else {
                    continue;
                };
                let conn = Arc::new(Conn {
                    id,
                    writer: Mutex::new(writer),
                    version: Mutex::new(2),
                    tester: Mutex::new(None),
                    alive_answered: Mutex::new(None),
                    half_open: AtomicBool::new(false),
                    closed: AtomicBool::new(false),
                });
                inner
                    .conns
                    .lock()
                    .expect("conns")
                    .insert(id, Arc::clone(&conn));
                inner.log(
                    id,
                    "state",
                    "accept",
                    &[],
                    json!({ "peer": peer.to_string() }),
                );
                let i = Arc::clone(inner);
                thread::spawn(move || conn_loop(&i, &conn, stream));
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_micros(500));
            }
            Err(_) => thread::sleep(Duration::from_millis(1)),
        }
    }
}

fn timer_loop(inner: &Arc<Inner>) {
    let mut last_alive = Instant::now();
    while !inner.stop.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(5));
        let every = inner.cfg.lock().expect("cfg").alive_check_every_ms;
        if let Some(every) = every {
            if last_alive.elapsed() >= Duration::from_millis(every) {
                last_alive = Instant::now();
                inner.alive_check_all();
            }
        }
        // S3: a non-default session falls back after silence; auth is lost with it.
        let s3 = Duration::from_millis(inner.cfg.lock().expect("cfg").s3_ms);
        let mut dropped = Vec::new();
        if let Ok(mut ecus) = inner.ecus.lock() {
            for (a, st) in ecus.iter_mut() {
                if (st.session != 1 || st.authenticated) && st.last_request.elapsed() > s3 {
                    st.session = 1;
                    st.authenticated = false;
                    st.challenge = None;
                    dropped.push(*a);
                }
            }
        }
        for a in dropped {
            inner.log(
                0,
                "state",
                "s3Timeout",
                &[],
                json!({ "ecu": format!("0x{a:04X}") }),
            );
        }
    }
}

fn udp_loop(inner: &Arc<Inner>, udp: &UdpSocket) {
    let _ = udp.set_read_timeout(Some(Duration::from_millis(50)));
    let mut buf = [0u8; 1500];
    while !inner.stop.load(Ordering::SeqCst) {
        let Ok((n, from)) = udp.recv_from(&mut buf) else {
            continue;
        };
        let data = &buf[..n];
        inner.log(0, "rx", "udp", data, json!({ "from": from.to_string() }));
        if n >= 8 && u16::from_be_bytes([data[2], data[3]]) == 0x0001 {
            let cfg = inner.cfg.lock().expect("cfg").clone();
            let mut body = Vec::with_capacity(33);
            let mut vin = cfg.vin.clone().into_bytes();
            vin.resize(17, b'0');
            body.extend_from_slice(&vin);
            body.extend_from_slice(&cfg.logical_address.to_be_bytes());
            let mut eid = parse_hex(&cfg.eid);
            eid.resize(6, 0);
            let mut gid = parse_hex(&cfg.gid);
            gid.resize(6, 0);
            body.extend_from_slice(&eid);
            body.extend_from_slice(&gid);
            body.push(0x00);
            body.push(0x00);
            let reply = msg(0x0004, &body);
            let _ = udp.send_to(&reply, from);
            inner.log(
                0,
                "tx",
                "vehicleAnnouncement",
                &reply,
                json!({ "to": from.to_string() }),
            );
        }
    }
}

fn conn_loop(inner: &Arc<Inner>, conn: &Arc<Conn>, mut stream: TcpStream) {
    // MO-001: arrivals are stamped when this thread runs; on a loaded Mac an
    // ordinary thread can wake several ms late (DG-020 measures ±5 ms).
    precise_wakeups();
    let _ = stream.set_read_timeout(Some(Duration::from_millis(5)));
    let mut buf = vec![0u8; 64 * 1024];
    let mut acc: Vec<u8> = Vec::new();
    let opened = Instant::now();
    let mut last_rx = Instant::now();
    loop {
        if inner.stop.load(Ordering::SeqCst) || conn.closed.load(Ordering::SeqCst) {
            break;
        }
        if conn.half_open.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        let (initial, idle) = {
            let c = inner.cfg.lock().expect("cfg");
            (c.initial_inactivity_ms, c.idle_close_ms)
        };
        let registered = conn.tester.lock().expect("tester").is_some();
        if !registered && opened.elapsed() > Duration::from_millis(initial) && last_rx == opened {
            inner.close(conn, false, "initialInactivity");
            break;
        }
        if last_rx.elapsed() > Duration::from_millis(idle) {
            inner.log(
                conn.id,
                "state",
                "idleClose",
                &[],
                json!({ "idleMs": idle }),
            );
            inner.close(conn, false, "generalInactivity");
            break;
        }
        match stream.read(&mut buf) {
            Ok(0) => {
                inner.log(conn.id, "state", "peerClosed", &[], Value::Null);
                conn.closed.store(true, Ordering::SeqCst);
                break;
            }
            Ok(n) => {
                if conn.half_open.load(Ordering::SeqCst) {
                    continue;
                }
                last_rx = Instant::now();
                acc.extend_from_slice(&buf[..n]);
                while acc.len() >= 8 {
                    if acc[1] != !acc[0] {
                        inner.log(conn.id, "rx", "badHeader", &acc[..8], Value::Null);
                        inner.send(
                            conn,
                            "headerNack",
                            &msg(0x0000, &[0x00]),
                            json!({ "code": 0 }),
                        );
                        inner.close(conn, false, "incorrectPattern");
                        return;
                    }
                    let len = u32::from_be_bytes([acc[4], acc[5], acc[6], acc[7]]) as usize;
                    if acc.len() < 8 + len {
                        break;
                    }
                    let frame: Vec<u8> = acc.drain(..8 + len).collect();
                    *conn.version.lock().expect("version") = frame[0];
                    handle(inner, conn, &frame);
                    if conn.closed.load(Ordering::SeqCst) {
                        return;
                    }
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => {
                inner.log(
                    conn.id,
                    "state",
                    "readError",
                    &[],
                    json!({ "error": e.to_string() }),
                );
                conn.closed.store(true, Ordering::SeqCst);
                break;
            }
        }
    }
    inner.conns.lock().expect("conns").remove(&conn.id);
}

fn handle(inner: &Arc<Inner>, conn: &Arc<Conn>, frame: &[u8]) {
    let pt = u16::from_be_bytes([frame[2], frame[3]]);
    let body = &frame[8..];
    match pt {
        0x0005 => {
            inner.log(
                conn.id,
                "rx",
                "routingActivationRequest",
                frame,
                Value::Null,
            );
            if body.len() < 7 {
                inner.send(
                    conn,
                    "headerNack",
                    &msg(0x0000, &[0x04]),
                    json!({ "code": 4 }),
                );
                inner.close(conn, false, "invalidPayloadLength");
                return;
            }
            let sa = u16::from_be_bytes([body[0], body[1]]);
            let i = Arc::clone(inner);
            let c = Arc::clone(conn);
            // Activation may wait on another socket's alive check: own thread.
            thread::spawn(move || routing_activation(&i, &c, sa));
        }
        0x0008 => {
            *conn.alive_answered.lock().expect("alive") = Some(Instant::now());
            inner.log(conn.id, "rx", "aliveCheckResponse", frame, Value::Null);
        }
        0x8001 => {
            if body.len() < 5 {
                inner.log(conn.id, "rx", "diagnostic", frame, Value::Null);
                inner.send(
                    conn,
                    "headerNack",
                    &msg(0x0000, &[0x04]),
                    json!({ "code": 4 }),
                );
                inner.close(conn, false, "invalidPayloadLength");
                return;
            }
            let sa = u16::from_be_bytes([body[0], body[1]]);
            let ta = u16::from_be_bytes([body[2], body[3]]);
            let uds = body[4..].to_vec();
            inner.log(
                conn.id,
                "rx",
                "diagnostic",
                frame,
                json!({ "source": format!("0x{sa:04X}"), "target": format!("0x{ta:04X}"), "uds": hex(&uds[..uds.len().min(64)]), "len": uds.len() }),
            );
            diagnostic(inner, conn, sa, ta, &uds);
        }
        0x4001 => {
            inner.log(conn.id, "rx", "entityStatusRequest", frame, Value::Null);
            let cfg = inner.cfg.lock().expect("cfg").clone();
            let open = inner.conns.lock().expect("conns").len() as u8;
            let mut b = vec![0x00, cfg.max_sockets as u8, open];
            b.extend_from_slice(&(cfg.max_data_size as u32).to_be_bytes());
            inner.send(conn, "entityStatusResponse", &msg(0x4002, &b), Value::Null);
        }
        _ => {
            inner.log(conn.id, "rx", "unknown", frame, Value::Null);
            inner.send(
                conn,
                "headerNack",
                &msg(0x0000, &[0x01]),
                json!({ "code": 1 }),
            );
        }
    }
}

fn routing_activation(inner: &Arc<Inner>, conn: &Arc<Conn>, sa: u16) {
    let cfg = inner.cfg.lock().expect("cfg").clone();
    if cfg.routing.silent {
        return;
    }
    if cfg.routing.delay_ms > 0 {
        thread::sleep(Duration::from_millis(cfg.routing.delay_ms));
    }
    let respond = |code: u8| {
        let mut b = Vec::with_capacity(9);
        b.extend_from_slice(&sa.to_be_bytes());
        b.extend_from_slice(&cfg.logical_address.to_be_bytes());
        b.push(code);
        b.extend_from_slice(&[0; 4]);
        inner.send(
            conn,
            "routingActivationResponse",
            &msg(0x0006, &b),
            json!({ "code": code }),
        );
    };
    let scripted = inner.routing_codes.lock().expect("codes").pop_front();
    let mut code = 0x10;
    if let Some(c) = scripted {
        code = c;
    } else if !cfg.testers.is_empty() && !cfg.testers.contains(&sa) {
        code = 0x00;
    } else if conn.tester.lock().expect("tester").is_some_and(|t| t != sa) {
        code = 0x02;
    } else {
        let other = inner
            .conns
            .lock()
            .expect("conns")
            .values()
            .find(|c| {
                c.id != conn.id
                    && !c.closed.load(Ordering::SeqCst)
                    && *c.tester.lock().expect("tester") == Some(sa)
            })
            .cloned();
        if let Some(old) = other {
            if cfg.routing.hold_old_socket {
                code = 0x03;
            } else {
                // Alive-check the old socket and wait A_DoIP_Ctrl (2 s).
                let sent = Instant::now();
                inner.send(
                    &old,
                    "aliveCheckRequest",
                    &msg(0x0007, &[]),
                    json!({ "why": "testerAddressInUse" }),
                );
                let mut answered = false;
                while sent.elapsed() < Duration::from_millis(2000) {
                    if conn.closed.load(Ordering::SeqCst) {
                        return;
                    }
                    if old
                        .alive_answered
                        .lock()
                        .expect("alive")
                        .is_some_and(|t| t > sent)
                    {
                        answered = true;
                        break;
                    }
                    if old.closed.load(Ordering::SeqCst) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                if answered {
                    code = 0x03;
                } else {
                    inner.close(&old, false, "aliveCheckUnanswered");
                }
            }
        } else {
            let open = inner
                .conns
                .lock()
                .expect("conns")
                .values()
                .filter(|c| {
                    !c.closed.load(Ordering::SeqCst) && c.tester.lock().expect("tester").is_some()
                })
                .count();
            if open >= cfg.max_sockets {
                code = 0x01;
            }
        }
    }
    if code == 0x10 && cfg.routing.confirm {
        respond(0x11);
        thread::sleep(Duration::from_millis(cfg.routing.confirm_delay_ms));
    }
    // Registered before the response leaves: a tester that sends its first
    // request as soon as it reads the response must not get NACK 0x02.
    if code == 0x10 {
        *conn.tester.lock().expect("tester") = Some(sa);
    }
    respond(code);
    if code != 0x10 && code != 0x11 {
        inner.close(conn, false, "routingActivationDenied");
    }
}

fn diagnostic(inner: &Arc<Inner>, conn: &Arc<Conn>, sa: u16, ta: u16, uds: &[u8]) {
    let cfg = inner.cfg.lock().expect("cfg").clone();
    let registered = *conn.tester.lock().expect("tester");
    let nack_msg = |code: u8| {
        let mut b = Vec::with_capacity(5);
        b.extend_from_slice(&ta.to_be_bytes());
        b.extend_from_slice(&sa.to_be_bytes());
        b.push(code);
        msg(0x8003, &b)
    };
    if registered != Some(sa) {
        inner.send(
            conn,
            "diagnosticNack",
            &nack_msg(0x02),
            json!({ "code": 2 }),
        );
        inner.close(conn, false, "invalidSourceAddress");
        return;
    }
    let functional = ta == cfg.functional_address;
    let ecus: Vec<EcuConfig> = if functional {
        cfg.ecus.clone()
    } else {
        cfg.ecus
            .iter()
            .filter(|e| e.address == ta)
            .cloned()
            .collect()
    };
    if ecus.is_empty() {
        inner.send(
            conn,
            "diagnosticNack",
            &nack_msg(0x03),
            json!({ "code": 3 }),
        );
        return;
    }
    if uds.len() > cfg.max_data_size {
        inner.send(
            conn,
            "diagnosticNack",
            &nack_msg(0x04),
            json!({ "code": 4 }),
        );
        return;
    }
    // Pick the script for each ECU now, so the first action can replace the ack.
    let mut plans = Vec::new();
    for ecu in &ecus {
        let up = inner.ecu_up(ecu.address);
        if !up {
            if !functional {
                inner.send(
                    conn,
                    "diagnosticNack",
                    &nack_msg(0x06),
                    json!({ "code": 6, "why": "ecuDown" }),
                );
                return;
            }
            continue;
        }
        plans.push((ecu.clone(), pick_rule(inner, ecu, uds)));
    }
    let first = plans
        .first()
        .and_then(|(_, p)| p.as_ref())
        .and_then(|a| a.first());
    if let Some(code) = first.and_then(|a| a.nack) {
        inner.send(
            conn,
            "diagnosticNack",
            &nack_msg(code),
            json!({ "code": code }),
        );
        return;
    }
    if !first.and_then(|a| a.no_ack).unwrap_or(false) {
        if cfg.ack_delay_ms > 0 {
            thread::sleep(Duration::from_millis(cfg.ack_delay_ms));
        }
        let mut b = Vec::with_capacity(5 + 4);
        b.extend_from_slice(&ta.to_be_bytes());
        b.extend_from_slice(&sa.to_be_bytes());
        b.push(0x00);
        inner.send(conn, "diagnosticAck", &msg(0x8002, &b), Value::Null);
    }
    for (ecu, plan) in plans {
        let i = Arc::clone(inner);
        let c = Arc::clone(conn);
        let uds = uds.to_vec();
        thread::spawn(move || run_plan(&i, &c, &ecu, sa, &uds, plan, functional));
    }
}

fn pick_rule(inner: &Inner, ecu: &EcuConfig, uds: &[u8]) -> Option<Vec<Act>> {
    let mut ecus = inner.ecus.lock().expect("ecus");
    let st = ecus
        .entry(ecu.address)
        .or_insert_with(|| fresh_ecu(Instant::now()));
    st.last_request = Instant::now();
    for (i, rule) in ecu.rules.iter().enumerate() {
        let prefix = parse_hex(&rule.prefix);
        if !uds.starts_with(&prefix) {
            continue;
        }
        let used = st.rule_uses.entry(i).or_insert(0);
        if rule.times.is_some_and(|t| *used >= t) {
            continue;
        }
        *used += 1;
        return Some(rule.actions.clone());
    }
    None
}

fn respond_uds(inner: &Inner, conn: &Conn, ecu: u16, tester: u16, uds: &[u8], detail: Value) {
    let mut b = Vec::with_capacity(4 + uds.len());
    b.extend_from_slice(&ecu.to_be_bytes());
    b.extend_from_slice(&tester.to_be_bytes());
    b.extend_from_slice(uds);
    inner.send(conn, "diagnostic", &msg(0x8001, &b), detail);
}

fn run_plan(
    inner: &Arc<Inner>,
    conn: &Arc<Conn>,
    ecu: &EcuConfig,
    tester: u16,
    uds: &[u8],
    plan: Option<Vec<Act>>,
    functional: bool,
) {
    precise_wakeups();
    let sid = uds[0];
    let addr = ecu.address;
    let detail = |what: &str| json!({ "ecu": format!("0x{addr:04X}"), "what": what });
    let auto = |inner: &Arc<Inner>| {
        let (answer, reset) = auto_answer(inner, ecu, uds, functional);
        if let Some(answer) = answer {
            respond_uds(inner, conn, addr, tester, &answer, detail("auto"));
        }
        // A positive ECU reset takes effect after its answer has left.
        if let Some(spec) = reset {
            inner.reset(addr, &spec, 0);
        }
    };
    let Some(plan) = plan else {
        auto(inner);
        return;
    };
    for act in plan {
        if let Some(ms) = act.delay_ms {
            thread::sleep(Duration::from_millis(ms));
        }
        if let Some(n) = act.pending {
            let every = act.every_ms.unwrap_or(1000);
            for k in 0..n {
                if k > 0 {
                    thread::sleep(Duration::from_millis(every));
                }
                respond_uds(
                    inner,
                    conn,
                    addr,
                    tester,
                    &[0x7F, sid, 0x78],
                    detail("pending"),
                );
            }
            thread::sleep(Duration::from_millis(every));
        }
        if let Some(h) = &act.respond {
            respond_uds(inner, conn, addr, tester, &parse_hex(h), detail("scripted"));
        }
        if let Some(nrc) = act.nrc {
            respond_uds(
                inner,
                conn,
                addr,
                tester,
                &[0x7F, sid, nrc],
                detail("scripted"),
            );
        }
        if act.auto == Some(true) {
            auto(inner);
        }
        if let Some(raw) = &act.send_raw {
            inner.send(conn, "raw", &parse_hex(raw), detail("raw"));
        }
        if let Some(how) = &act.close {
            inner.close(conn, how == "rst", "scripted");
        }
        if let Some(spec) = &act.reset {
            inner.reset(addr, spec, 0);
        }
        if act.half_open == Some(true) {
            conn.half_open.store(true, Ordering::SeqCst);
            inner.log(conn.id, "state", "halfOpen", &[], Value::Null);
        }
    }
}

/// Built-in UDS behaviour: the answer (`None` = none, suppressed or a
/// functional NRC) and a reset to run after it.
fn auto_answer(
    inner: &Inner,
    ecu: &EcuConfig,
    uds: &[u8],
    functional: bool,
) -> (Option<Vec<u8>>, Option<ResetSpec>) {
    if uds[0] == 0x11 {
        let answer = auto_uds(inner, ecu, uds, functional);
        let positive = answer.as_ref().is_none_or(|a| a[0] == 0x51);
        return (answer, positive.then(|| ecu.reset.clone()));
    }
    (auto_uds(inner, ecu, uds, functional), None)
}

fn auto_uds(inner: &Inner, ecu: &EcuConfig, uds: &[u8], functional: bool) -> Option<Vec<u8>> {
    let sid = uds[0];
    let sub = uds.get(1).copied().unwrap_or(0);
    let suppress =
        matches!(sid, 0x10 | 0x11 | 0x27 | 0x28 | 0x29 | 0x31 | 0x3E | 0x85) && sub & 0x80 != 0;
    let neg = |nrc: u8| -> Option<Vec<u8>> {
        // Functional requests: these NRCs are not sent (ISO 14229-1 7.5).
        if functional && matches!(nrc, 0x11 | 0x12 | 0x31 | 0x7E | 0x7F) {
            None
        } else {
            Some(vec![0x7F, sid, nrc])
        }
    };
    {
        let ecus = inner.ecus.lock().expect("ecus");
        if let Some(st) = ecus.get(&ecu.address) {
            if st.busy_until.is_some_and(|t| Instant::now() < t) && st.down_until.is_none() {
                return neg(ecu.boot_nrc);
            }
        }
    }
    let pos = |mut rest: Vec<u8>| -> Option<Vec<u8>> {
        if suppress {
            None
        } else {
            rest.insert(0, sid + 0x40);
            Some(rest)
        }
    };
    let mut ecus = inner.ecus.lock().expect("ecus");
    let st = ecus.get_mut(&ecu.address)?;
    match sid {
        0x10 => {
            st.session = sub & 0x7F;
            if st.session == 1 {
                st.authenticated = false;
            }
            pos(vec![sub & 0x7F, 0x00, 0x32, 0x01, 0xF4])
        }
        0x11 | 0x3E | 0x28 | 0x85 => pos(vec![sub & 0x7F]),
        0x22 if uds.len() >= 3 && uds.len() % 2 == 1 => {
            // DG-055: several DIDs in one request, answered in order; the
            // unknown ones are left out, none known is requestOutOfRange.
            let mut out = Vec::new();
            for pair in uds[1..].as_chunks::<2>().0 {
                let did = hex(pair);
                let data = if did == "F190" {
                    Some(inner.cfg.lock().expect("cfg").vin.as_bytes().to_vec())
                } else {
                    ecu.dids
                        .get(&did)
                        .or_else(|| ecu.dids.get(&did.to_lowercase()))
                        .map(|d| parse_hex(d))
                };
                if let Some(data) = data {
                    out.extend_from_slice(pair);
                    out.extend(data);
                }
            }
            if out.is_empty() {
                neg(0x31)
            } else {
                pos(out)
            }
        }
        0x22 => neg(0x13),
        0x2E if uds.len() >= 3 => pos(uds[1..3].to_vec()),
        0x27 => match sub & 0x7F {
            n if n % 2 == 1 => {
                st.seed_sent = true;
                pos(vec![sub & 0x7F, 0x11, 0x22, 0x33, 0x44])
            }
            _ => {
                let key = uds.get(2..6).unwrap_or(&[]);
                if st.seed_sent && key == [0xEE, 0xDD, 0xCC, 0xBB] {
                    st.seed_sent = false;
                    pos(vec![sub & 0x7F])
                } else {
                    neg(0x35)
                }
            }
        },
        0x29 => match sub & 0x7F {
            0x00 => {
                st.authenticated = false;
                pos(vec![0x00, 0x10])
            }
            0x01 => {
                // verifyCertificateUnidirectional: any non-empty certificate
                // is "verified"; the challenge is 16 bytes from the clock.
                if uds.len() < 6 {
                    return neg(0x13);
                }
                let t = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos());
                let mut ch = [0u8; 16];
                for (k, b) in ch.iter_mut().enumerate() {
                    *b = (t >> ((k % 8) * 8)) as u8 ^ (k as u8).wrapping_mul(37);
                }
                st.challenge = Some(ch);
                let mut out = vec![0x01, 0x11, 0x00, 0x10];
                out.extend_from_slice(&ch);
                out.extend_from_slice(&[0x00, 0x00]);
                pos(out)
            }
            0x03 => {
                // proofOfOwnership: proof = challenge XOR 0xA5 (dummy).
                let Some(ch) = st.challenge else {
                    return neg(0x24);
                };
                if uds.len() < 4 {
                    return neg(0x13);
                }
                let len = u16::from_be_bytes([uds[2], uds[3]]) as usize;
                let proof = uds.get(4..4 + len).unwrap_or(&[]);
                let expected: Vec<u8> = ch.iter().map(|b| b ^ 0xA5).collect();
                if proof == expected.as_slice() {
                    st.authenticated = true;
                    st.challenge = None;
                    pos(vec![0x03, 0x12, 0x00, 0x00])
                } else {
                    neg(0x58)
                }
            }
            0x08 => pos(vec![0x08, 0x02]),
            _ => neg(0x12),
        },
        0x31 if uds.len() >= 4 => pos(uds[1..4].iter().copied().chain([0x00]).collect()),
        0x19 => pos(vec![sub, 0xFF]),
        // DG-056: RequestDownload / RequestUpload, TransferData, exit.
        0x34 | 0x35 => {
            let alfid = uds.get(2).copied().unwrap_or(0);
            let (na, ns) = (usize::from(alfid & 0x0F), usize::from(alfid >> 4));
            if na == 0 || ns == 0 || ns > 8 || uds.len() != 3 + na + ns {
                return neg(0x13);
            }
            let size = uds[3 + na..]
                .iter()
                .fold(0u64, |a, &b| (a << 8) | u64::from(b));
            st.transfer = Some(SimTransfer {
                upload: sid == 0x35,
                next: 0x01,
                remaining: size,
            });
            let [hi, lo] = SIM_MAX_BLOCK.to_be_bytes();
            pos(vec![0x20, hi, lo])
        }
        0x36 => {
            let Some(t) = st.transfer.as_mut() else {
                return neg(0x24);
            };
            let Some(&c) = uds.get(1) else {
                return neg(0x13);
            };
            let data = &uds[2..];
            if c == t.next.wrapping_sub(1) {
                // A repeated block: accepted again, not written twice.
                return pos(vec![c]);
            }
            if c != t.next {
                return neg(0x73);
            }
            let max = usize::from(SIM_MAX_BLOCK) - 2;
            if t.upload {
                let n = (t.remaining as usize).min(max);
                t.remaining -= n as u64;
                t.next = c.wrapping_add(1);
                let mut out = vec![c];
                out.extend((0..n).map(|i| (i as u8) ^ c));
                return pos(out);
            }
            if data.is_empty() || data.len() > max || data.len() as u64 > t.remaining {
                return neg(0x71);
            }
            t.remaining -= data.len() as u64;
            t.next = c.wrapping_add(1);
            pos(vec![c])
        }
        0x37 => match st.transfer.take() {
            Some(t) if t.remaining == 0 => pos(vec![]),
            _ => neg(0x24),
        },
        0x14 => pos(vec![]),
        _ => neg(0x11),
    }
}
