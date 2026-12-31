//! One thread per connection, owning a non-blocking socket polled with mio
//! (SRS_diagnostics §2). The poll timeout is the core's next deadline, so
//! there is no fixed tick; the one thread is the only writer, so silence is a
//! property of one loop.

use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mio::net::TcpStream;
use mio::{Events, Interest, Poll, Token, Waker};
use serde::Serialize;

use crate::core::{Action, CoreStatus, Event, ReqId, RequestRecord, Stamp, Tester, WriteKind};
use crate::TesterConfig;

const SOCK: Token = Token(0);
const WAKE: Token = Token(1);
const EVENT_CAP: usize = 20_000;
const DONE_CAP: usize = 2_000;

static BASE: OnceLock<Instant> = OnceLock::new();
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_EVENT_SEQ: AtomicU64 = AtomicU64::new(1);

/// Now on the process-wide monotonic axis, with the wall clock read alongside.
pub fn now() -> Stamp {
    let base = *BASE.get_or_init(Instant::now);
    let mono_ns = base.elapsed().as_nanos() as u64;
    let epoch_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    Stamp { mono_ns, epoch_ns }
}

/// Request ids are unique across connections, so `uds_result {id}` needs no
/// connection name.
pub fn next_request_id() -> ReqId {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// Event seqs are unique and rising across connections (DG-058): a
/// connection opened again under the same name (disconnect, then
/// `doip_connect`) numbers above everything a client has already read, so a
/// kept `afterSeq` cursor never skips its first events.
pub fn next_event_seq() -> u64 {
    NEXT_EVENT_SEQ.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone)]
pub struct ConnectSpec {
    pub entity: SocketAddr,
    pub local_ip: Option<IpAddr>,
    pub config: TesterConfig,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    #[serde(flatten)]
    pub status: CoreStatus,
    pub local_addr: Option<String>,
    pub peer_addr: Option<String>,
}

#[derive(Default)]
struct SharedInner {
    status: Option<CoreStatus>,
    local: Option<SocketAddr>,
    peer: Option<SocketAddr>,
    requests: HashMap<ReqId, RequestRecord>,
    done_order: VecDeque<ReqId>,
    events: VecDeque<Event>,
    stopped: bool,
}

#[derive(Default)]
pub struct Shared {
    inner: Mutex<SharedInner>,
    cond: Condvar,
}

/// Runs on the connection thread; returns the reply, sent once the result
/// has been acted on and published (so a caller that waits next sees it).
type Job = Box<dyn FnOnce(&mut Tester, Stamp) -> Box<dyn FnOnce() + Send> + Send>;

enum Cmd {
    Run(Job),
    Stop,
}

pub struct Connection {
    cmd: mpsc::Sender<Cmd>,
    waker: Arc<Waker>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    pub spec: ConnectSpec,
}

impl Connection {
    /// Starts the connection thread; nothing is sent until `open`.
    pub fn spawn(name: &str, spec: ConnectSpec) -> std::io::Result<Self> {
        let poll = Poll::new()?;
        let waker = Arc::new(Waker::new(poll.registry(), WAKE)?);
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared::default());
        let thread_shared = Arc::clone(&shared);
        let thread_spec = spec.clone();
        let thread = std::thread::Builder::new()
            .name(format!("doip-{name}"))
            .spawn(move || run(poll, rx, thread_shared, thread_spec))?;
        Ok(Self {
            cmd: tx,
            waker,
            shared,
            thread: Some(thread),
            spec,
        })
    }

    /// Runs `f` on the connection thread, between two poll iterations.
    pub fn exec<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Tester, Stamp) -> R + Send + 'static,
    ) -> Result<R, String> {
        let (tx, rx) = mpsc::channel();
        let job: Job = Box::new(move |tester, now| {
            let result = f(tester, now);
            Box::new(move || {
                let _ = tx.send(result);
            })
        });
        self.cmd
            .send(Cmd::Run(job))
            .map_err(|_| "connection thread stopped".to_string())?;
        self.waker.wake().map_err(|e| e.to_string())?;
        rx.recv_timeout(Duration::from_secs(5))
            .map_err(|_| "connection thread did not answer".to_string())
    }

    pub fn snapshot(&self) -> Option<Snapshot> {
        let inner = self.shared.inner.lock().ok()?;
        snapshot_of(&inner)
    }

    /// Waits until the connection is active, failed or idle.
    pub fn wait_settled(&self, timeout: Duration) -> Option<Snapshot> {
        let deadline = Instant::now() + timeout;
        let mut inner = self.shared.inner.lock().ok()?;
        loop {
            let settled = inner
                .status
                .as_ref()
                .is_some_and(|s| matches!(s.state, "active" | "failed" | "idle"));
            let left = deadline.saturating_duration_since(Instant::now());
            if settled || left.is_zero() || inner.stopped {
                return snapshot_of(&inner);
            }
            inner = self.shared.cond.wait_timeout(inner, left).ok()?.0;
        }
    }

    pub fn request(&self, id: ReqId) -> Option<RequestRecord> {
        self.shared.inner.lock().ok()?.requests.get(&id).cloned()
    }

    /// Waits up to `timeout` for request `id` to end; returns its record as
    /// it stands then (`None` if this connection never had it).
    pub fn wait_request(&self, id: ReqId, timeout: Duration) -> Option<RequestRecord> {
        let deadline = Instant::now() + timeout;
        let mut inner = self.shared.inner.lock().ok()?;
        loop {
            let rec = inner.requests.get(&id)?;
            let left = deadline.saturating_duration_since(Instant::now());
            if rec.state == "done" || left.is_zero() || inner.stopped {
                return Some(rec.clone());
            }
            inner = self.shared.cond.wait_timeout(inner, left).ok()?.0;
        }
    }

    pub fn has_request(&self, id: ReqId) -> bool {
        self.shared
            .inner
            .lock()
            .is_ok_and(|inner| inner.requests.contains_key(&id))
    }

    /// Log entries with `seq > after`, oldest first.
    pub fn events_after(&self, after: u64, limit: usize) -> (Vec<Event>, Option<u64>) {
        let Ok(inner) = self.shared.inner.lock() else {
            return (Vec::new(), None);
        };
        let first = inner.events.front().map(|e| e.seq);
        let start = inner.events.partition_point(|e| e.seq <= after);
        (
            inner
                .events
                .iter()
                .skip(start)
                .take(limit)
                .cloned()
                .collect(),
            first,
        )
    }

    /// Visit every retained log entry (for matching to captured frames).
    pub fn with_events<R>(&self, f: impl FnOnce(&VecDeque<Event>) -> R) -> Option<R> {
        self.shared.inner.lock().ok().map(|inner| f(&inner.events))
    }

    pub fn requests(&self) -> Vec<RequestRecord> {
        self.shared
            .inner
            .lock()
            .map_or_default(|inner| inner.requests.values().cloned().collect())
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.cmd.send(Cmd::Stop);
        let _ = self.waker.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn snapshot_of(inner: &SharedInner) -> Option<Snapshot> {
    inner.status.as_ref().map(|status| Snapshot {
        status: status.clone(),
        local_addr: inner.local.map(|a| a.to_string()),
        peer_addr: inner.peer.map(|a| a.to_string()),
    })
}

struct Sock {
    stream: TcpStream,
    connecting: bool,
    out: VecDeque<(u64, WriteKind, Vec<u8>, usize)>,
}

struct Loop {
    poll: Poll,
    tester: Tester,
    sock: Option<Sock>,
    spec: ConnectSpec,
    shared: Arc<Shared>,
    buf: Vec<u8>,
}

#[cfg(windows)]
struct TimerResolution;
#[cfg(windows)]
impl TimerResolution {
    fn raise() -> Self {
        // SAFETY: plain Win32 call; undone in Drop.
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

#[allow(clippy::needless_pass_by_value)]
fn run(poll: Poll, rx: mpsc::Receiver<Cmd>, shared: Arc<Shared>, spec: ConnectSpec) {
    #[cfg(windows)]
    let _timer = TimerResolution::raise();
    // MO-001: on macOS the poll timeouts (TesterPresent cadence, P2) would
    // otherwise be coalesced by several ms.
    radeau_proto::timing::precise_wakeups();
    let mut tester = Tester::new(spec.config.clone());
    tester.set_seq_source(next_event_seq);
    let mut lp = Loop {
        poll,
        tester,
        sock: None,
        spec,
        shared,
        buf: vec![0; 64 * 1024],
    };
    let mut events = Events::with_capacity(16);
    lp.publish();
    loop {
        let t = now();
        let timeout = lp
            .tester
            .next_deadline()
            .map(|d| Duration::from_nanos(d.saturating_sub(t.mono_ns)));
        if let Err(e) = lp.poll.poll(&mut events, timeout) {
            if e.kind() != ErrorKind::Interrupted {
                break;
            }
        }
        let mut readable = false;
        let mut writable = false;
        for ev in &events {
            if ev.token() == SOCK {
                readable |= ev.is_readable() || ev.is_read_closed() || ev.is_error();
                writable |= ev.is_writable() || ev.is_error() || ev.is_write_closed();
            }
        }
        let mut stop = false;
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                Cmd::Run(job) => {
                    let reply = job(&mut lp.tester, now());
                    lp.actions();
                    lp.publish();
                    reply();
                }
                Cmd::Stop => stop = true,
            }
        }
        if stop {
            if let Some(sock) = lp.sock.take() {
                close(&lp.poll, sock, false);
            }
            break;
        }
        if writable {
            lp.on_writable();
        }
        if readable {
            lp.on_readable();
        }
        lp.tester.on_timer(now());
        lp.actions();
        lp.publish();
    }
    if let Ok(mut inner) = lp.shared.inner.lock() {
        inner.stopped = true;
    }
    lp.shared.cond.notify_all();
}

fn close(poll: &Poll, mut sock: Sock, hard: bool) {
    let _ = poll.registry().deregister(&mut sock.stream);
    if hard {
        // RST: the entity drops the socket at once and the old socket can
        // never answer an alive check for us (DG-027).
        let _ = socket2::SockRef::from(&sock.stream).set_linger(Some(Duration::ZERO));
    } else {
        let _ = sock.stream.shutdown(std::net::Shutdown::Both);
    }
}

impl Loop {
    fn actions(&mut self) {
        loop {
            let actions = self.tester.take_actions();
            if actions.is_empty() {
                return;
            }
            for action in actions {
                match action {
                    Action::Connect => self.connect(),
                    Action::Abort => {
                        if let Some(sock) = self.sock.take() {
                            close(&self.poll, sock, true);
                        }
                    }
                    Action::Close { hard } => {
                        if let Some(sock) = self.sock.take() {
                            close(&self.poll, sock, hard);
                        }
                    }
                    Action::Write { seq, kind, bytes } => self.write(seq, kind, bytes),
                    Action::Drop { kind } => self.drop_unsent(kind),
                }
            }
        }
    }

    fn connect(&mut self) {
        if let Some(sock) = self.sock.take() {
            close(&self.poll, sock, true);
        }
        let limit_ms = self.spec.config.timings.connect_ms;
        match open_socket(self.spec.entity, self.spec.local_ip, limit_ms) {
            Ok(mut stream) => {
                if let Err(e) = self.poll.registry().register(
                    &mut stream,
                    SOCK,
                    Interest::READABLE | Interest::WRITABLE,
                ) {
                    self.tester.on_connect_error(now(), &e.to_string());
                    return;
                }
                self.sock = Some(Sock {
                    stream,
                    connecting: true,
                    out: VecDeque::new(),
                });
            }
            Err(e) => self.tester.on_connect_error(now(), &e.to_string()),
        }
    }

    fn on_writable(&mut self) {
        let Some(sock) = self.sock.as_mut() else {
            return;
        };
        if sock.connecting {
            if let Ok(Some(e)) | Err(e) = sock.stream.take_error() {
                let sock = self.sock.take().expect("checked above");
                close(&self.poll, sock, true);
                self.tester.on_connect_error(now(), &e.to_string());
                return;
            }
            match sock.stream.peer_addr() {
                Ok(_) => {
                    sock.connecting = false;
                    let _ = sock.stream.set_nodelay(true);
                    self.tester.on_connected(now());
                }
                Err(e) if e.kind() == ErrorKind::NotConnected => return,
                Err(e) => {
                    let sock = self.sock.take().expect("checked above");
                    close(&self.poll, sock, true);
                    self.tester.on_connect_error(now(), &e.to_string());
                    return;
                }
            }
            self.actions();
        }
        self.flush();
    }

    fn flush(&mut self) {
        let Some(sock) = self.sock.as_mut() else {
            return;
        };
        while let Some((seq, _, bytes, off)) = sock.out.front_mut() {
            match sock.stream.write(&bytes[*off..]) {
                Ok(n) => {
                    *off += n;
                    if *off == bytes.len() {
                        let seq = *seq;
                        sock.out.pop_front();
                        self.tester.on_written(seq, now());
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => {
                    let sock = self.sock.take().expect("checked above");
                    close(&self.poll, sock, true);
                    self.tester.on_closed(now(), &format!("write failed: {e}"));
                    return;
                }
            }
        }
    }

    /// DG-021: writes of `kind` not yet started leave the queue; one
    /// already partly on the socket must finish or the stream breaks.
    fn drop_unsent(&mut self, kind: WriteKind) {
        let Some(sock) = self.sock.as_mut() else {
            return;
        };
        let mut dropped = Vec::new();
        sock.out.retain(|(seq, k, _, off)| {
            let drop = *k == kind && *off == 0;
            if drop {
                dropped.push(*seq);
            }
            !drop
        });
        for seq in dropped {
            self.tester.on_write_dropped(seq, now());
        }
    }

    fn write(&mut self, seq: u64, kind: WriteKind, bytes: Vec<u8>) {
        let Some(sock) = self.sock.as_mut() else {
            return;
        };
        if sock.connecting {
            return;
        }
        sock.out.push_back((seq, kind, bytes, 0));
        if sock.out.len() == 1 {
            self.flush();
        }
    }

    fn on_readable(&mut self) {
        loop {
            let Some(sock) = self.sock.as_mut() else {
                return;
            };
            if sock.connecting {
                return;
            }
            match sock.stream.read(&mut self.buf) {
                Ok(0) => {
                    // Hard close: the old socket must never answer for us (DG-027).
                    let sock = self.sock.take().expect("checked above");
                    close(&self.poll, sock, true);
                    self.tester.on_fin(now());
                    self.actions();
                    return;
                }
                Ok(n) => {
                    let t = now();
                    let data = self.buf[..n].to_vec();
                    self.tester.on_rx(t, &data);
                    self.actions();
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => {
                    let reason = if e.kind() == ErrorKind::ConnectionReset {
                        format!("reset by the entity (RST): {e}")
                    } else {
                        format!("read failed: {e}")
                    };
                    let sock = self.sock.take().expect("checked above");
                    close(&self.poll, sock, true);
                    self.tester.on_closed(now(), &reason);
                    self.actions();
                    return;
                }
            }
        }
    }

    fn publish(&mut self) {
        let t = now();
        let changed = self.tester.take_changed();
        let events = self.tester.take_events();
        let status = self.tester.status(t);
        let (local, peer) = match &self.sock {
            Some(s) if !s.connecting => (s.stream.local_addr().ok(), s.stream.peer_addr().ok()),
            _ => (None, None),
        };
        let Ok(mut inner) = self.shared.inner.lock() else {
            return;
        };
        inner.status = Some(status);
        inner.local = local;
        inner.peer = peer;
        for rec in changed {
            if rec.state == "done" {
                inner.done_order.push_back(rec.id);
            }
            inner.requests.insert(rec.id, rec);
        }
        while inner.done_order.len() > DONE_CAP {
            if let Some(id) = inner.done_order.pop_front() {
                inner.requests.remove(&id);
            }
        }
        inner.events.extend(events);
        while inner.events.len() > EVENT_CAP {
            inner.events.pop_front();
        }
        drop(inner);
        self.shared.cond.notify_all();
    }
}

/// DG-001: non-blocking connect, optional local bind, TCP_NODELAY.
fn open_socket(
    entity: SocketAddr,
    local_ip: Option<IpAddr>,
    limit_ms: u64,
) -> std::io::Result<TcpStream> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(
        Domain::for_address(entity),
        Type::STREAM,
        Some(Protocol::TCP),
    )?;
    socket.set_nonblocking(true)?;
    socket.set_tcp_nodelay(true)?;
    if let Some(ip) = local_ip {
        socket.bind(&SocketAddr::new(ip, 0).into())?;
    }
    #[cfg(windows)]
    refuse_early(&socket, limit_ms);
    #[cfg(not(windows))]
    let _ = limit_ms;
    match socket.connect(&entity.into()) {
        Ok(()) => {}
        Err(e) if e.raw_os_error() == Some(in_progress()) || e.kind() == ErrorKind::WouldBlock => {}
        Err(e) => return Err(e),
    }
    Ok(TcpStream::from_std(socket.into()))
}

/// DG-001: Windows answers a refused connect by trying again, four
/// times by default and 500 ms apart, so it reports "refused" only after 2 s,
/// when the connect limit has already passed. One retry leaves time to
/// say so. A lost first packet is still sent again, after 1 s; the second
/// repeat, after 3 s, only matters to a longer limit, which keeps the default.
/// Best effort: without it the connect still works.
#[cfg(windows)]
fn refuse_early(socket: &socket2::Socket, limit_ms: u64) {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        WSAIoctl, SIO_TCP_INITIAL_RTO, SOCKET, TCP_INITIAL_RTO_PARAMETERS,
    };
    if limit_ms > 3000 {
        return;
    }
    let params = TCP_INITIAL_RTO_PARAMETERS {
        Rtt: u16::MAX, // TCP_INITIAL_RTO_UNSPECIFIED_RTT: keep the system's
        MaxSynRetransmissions: 1,
    };
    let mut returned = 0u32;
    // SAFETY: a live socket, and an input buffer of the size passed; the call
    // is synchronous because no OVERLAPPED is given.
    unsafe {
        WSAIoctl(
            socket.as_raw_socket() as SOCKET,
            SIO_TCP_INITIAL_RTO,
            std::ptr::from_ref(&params).cast(),
            std::mem::size_of::<TCP_INITIAL_RTO_PARAMETERS>() as u32,
            std::ptr::null_mut(),
            0,
            &raw mut returned,
            std::ptr::null_mut(),
            None,
        );
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn in_progress() -> i32 {
    115 // EINPROGRESS on Linux
}

/// MO-001: BSD numbering.
#[cfg(target_os = "macos")]
fn in_progress() -> i32 {
    36 // EINPROGRESS on macOS
}

#[cfg(windows)]
fn in_progress() -> i32 {
    10036 // WSAEINPROGRESS
}
