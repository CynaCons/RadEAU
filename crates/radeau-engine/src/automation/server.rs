//! TCP JSON-RPC 2.0 transport for AU-001/AU-002/AU-009.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::host::Engine;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{methods, AutomationConfig};

const MAX_CLIENTS: usize = 4;
const MAX_LINE_BYTES: usize = 1024 * 1024;
/// AU-030: subscriptions one connection may hold.
const MAX_SUBSCRIPTIONS: usize = 16;
/// Longest a pusher sleeps, so a new subscription or a closed connection is
/// seen soon.
const PUSH_IDLE: Duration = Duration::from_millis(50);
/// A client that does not read its notifications for this long is dropped.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
struct RpcRequest {
    jsonrpc: Option<String>,
    id: Option<Value>,
    method: Option<String>,
    params: Option<Value>,
}

trait RpcHandler: Send + Sync {
    fn client_connected(&self);
    fn client_disconnected(&self);
    fn record_call(&self, method: &str, client: SocketAddr, ok: bool, elapsed: Duration);
    fn dispatch(
        &self,
        method: &str,
        params: Option<Value>,
        peer: SocketAddr,
    ) -> Result<Value, (i64, String)>;
    /// AU-016..AU-018: the response filter, `None` when it cannot run here.
    fn views(&self) -> Option<&radeau_view::ViewEngine>;
    /// AU-030: resolves `signal_subscribe` params into a subscription
    /// starting at the ring's head.
    fn signal_subscribe(
        &self,
        id: u64,
        params: Option<Value>,
    ) -> Result<crate::signals::Subscription, (i64, String)>;
    /// AU-030: one tick of a subscription.
    fn signal_poll(
        &self,
        sub: &mut crate::signals::Subscription,
    ) -> Option<crate::signals::SignalUpdate>;
}

struct AppRpcHandler {
    app: Engine,
    views: Option<radeau_view::ViewEngine>,
}

impl RpcHandler for AppRpcHandler {
    fn client_connected(&self) {
        super::client_connected(&self.app);
    }

    fn client_disconnected(&self) {
        super::client_disconnected(&self.app);
    }

    fn record_call(&self, method: &str, client: SocketAddr, ok: bool, elapsed: Duration) {
        super::record_call(&self.app, method, client, ok, elapsed);
    }

    fn dispatch(
        &self,
        method: &str,
        params: Option<Value>,
        peer: SocketAddr,
    ) -> Result<Value, (i64, String)> {
        methods::dispatch(&self.app, method, params, peer.ip().is_loopback())
    }

    fn views(&self) -> Option<&radeau_view::ViewEngine> {
        self.views.as_ref()
    }

    fn signal_subscribe(
        &self,
        id: u64,
        params: Option<Value>,
    ) -> Result<crate::signals::Subscription, (i64, String)> {
        let catalog = self.app.state::<crate::catalog::CatalogState>();
        let (signals, interval) =
            catalog.with_active(|c| crate::signals::subscribe_resolve(c, params))?;
        let start =
            crate::signals::ring_cursor(self.app.state::<crate::capture::CaptureState>().inner());
        Ok(crate::signals::Subscription::new(
            id, signals, interval, start,
        ))
    }

    fn signal_poll(
        &self,
        sub: &mut crate::signals::Subscription,
    ) -> Option<crate::signals::SignalUpdate> {
        crate::signals::poll_ring(
            sub,
            self.app.state::<crate::capture::CaptureState>().inner(),
            self.app.state::<crate::catalog::CatalogState>().inner(),
        )
    }
}

/// AU-016..AU-018: jq programs run in a copy of this executable started with
/// `--radeau-view-worker`; dumps go to `<app data>/automation-dumps`.
fn view_engine(app: &Engine) -> Option<radeau_view::ViewEngine> {
    let runner = match radeau_view::Runner::current_exe() {
        Ok(runner) => runner,
        Err(error) => {
            crate::log::log(
                crate::log::Level::Error,
                "automation",
                "response filter unavailable",
                json!({ "error": error }),
            );
            return None;
        }
    };
    let dumps = app
        .paths()
        .app_data_dir
        .as_ref()
        .map(|dir| radeau_view::dump_dir_in(dir));
    Some(radeau_view::ViewEngine::new(runner, dumps))
}

/// Binds the port and serves it on a background thread. The bound address
/// comes back so a host can report it (HL-003); a bind failure (e.g. the
/// port is in use) comes back as the error.
pub fn start(app: Engine, config: AutomationConfig) -> std::io::Result<SocketAddr> {
    let addr = SocketAddr::new(config.bind, config.port);
    let listener = match TcpListener::bind(addr) {
        Ok(listener) => listener,
        Err(error) => {
            crate::log::log(
                crate::log::Level::Error,
                "automation",
                "automation listen failed",
                json!({ "addr": addr.to_string(), "error": error.to_string() }),
            );
            return Err(error);
        }
    };
    let bound = listener.local_addr().unwrap_or(addr);
    app.state::<super::AutomationState>().set_port(bound.port());
    let views = view_engine(&app);
    let handler = Arc::new(AppRpcHandler { app, views });
    start_listener(listener, handler, config);
    Ok(bound)
}

fn start_listener(listener: TcpListener, handler: Arc<dyn RpcHandler>, config: AutomationConfig) {
    let clients = Arc::new(AtomicUsize::new(0));
    let _ = std::thread::Builder::new()
        .name("automation-listener".into())
        .spawn(move || accept_loop(listener, handler, clients, config));
}

fn accept_loop(
    listener: TcpListener,
    handler: Arc<dyn RpcHandler>,
    clients: Arc<AtomicUsize>,
    config: AutomationConfig,
) {
    for accepted in listener.incoming() {
        let Ok(mut stream) = accepted else {
            continue;
        };
        let peer = stream
            .peer_addr()
            .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], 0)));
        if clients.load(Ordering::Acquire) >= MAX_CLIENTS {
            let _ = write_error(&mut stream, Value::Null, -32001, "too many clients");
            continue;
        }
        clients.fetch_add(1, Ordering::AcqRel);
        let thread_handler = Arc::clone(&handler);
        let thread_clients = Arc::clone(&clients);
        let thread_config = config.clone();
        let _ = std::thread::Builder::new()
            .name("automation-client".into())
            .spawn(move || {
                thread_handler.client_connected();
                serve_client(stream, peer, Arc::clone(&thread_handler), &thread_config);
                thread_handler.client_disconnected();
                thread_clients.fetch_sub(1, Ordering::AcqRel);
            });
    }
}

/// The write half of a connection, shared by the request loop and the
/// AU-030 pusher so a notification never splits a response line.
struct Out(Mutex<TcpStream>);

impl Out {
    fn line(&self, value: &Value) -> std::io::Result<()> {
        let mut text = value.to_string();
        text.push('\n');
        let mut stream = self
            .0
            .lock()
            .map_err(|_| std::io::Error::other("writer poisoned"))?;
        // A line that could not be written whole (a client that stopped
        // reading for WRITE_TIMEOUT) leaves the stream mid-line: end the
        // connection, so its reader and its subscriptions end too.
        stream.write_all(text.as_bytes()).inspect_err(|_| {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        })
    }

    fn result(&self, id: Value, result: Value) -> std::io::Result<()> {
        self.line(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    fn error(&self, id: Value, code: i64, message: &str) -> std::io::Result<()> {
        self.line(
            &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
        )
    }
}

/// AU-030: one connection's subscriptions. They live while the connection
/// does; the pusher thread starts with the first one.
#[derive(Default)]
struct ConnSubs {
    list: Mutex<Vec<crate::signals::Subscription>>,
    next_id: AtomicU64,
    open: AtomicBool,
    pusher: AtomicBool,
}

fn serve_client(
    stream: TcpStream,
    peer: SocketAddr,
    handler: Arc<dyn RpcHandler>,
    config: &AutomationConfig,
) {
    let writer = match stream.try_clone() {
        Ok(writer) => writer,
        Err(_) => return,
    };
    let _ = writer.set_write_timeout(Some(WRITE_TIMEOUT));
    let out = Arc::new(Out(Mutex::new(writer)));
    let subs = Arc::new(ConnSubs::default());
    subs.open.store(true, Ordering::Release);
    serve_requests(stream, peer, &handler, config, &out, &subs);
    // A closed connection ends its subscriptions.
    subs.open.store(false, Ordering::Release);
    if let Ok(mut list) = subs.list.lock() {
        list.clear();
    };
}

fn serve_requests(
    stream: TcpStream,
    peer: SocketAddr,
    handler: &Arc<dyn RpcHandler>,
    config: &AutomationConfig,
    out: &Arc<Out>,
    subs: &Arc<ConnSubs>,
) {
    let mut reader = BufReader::new(stream);
    let mut authenticated = config.token.is_none();
    let mut auth_failures = 0_u8;
    loop {
        let mut raw = Vec::new();
        match read_capped_line(&mut reader, &mut raw) {
            Ok(0) => return,
            Ok(_) => {}
            Err(message) => {
                let _ = out.error(Value::Null, -32600, &message);
                return;
            }
        }
        // AU-032: a web page can make the browser POST to this port and
        // put a JSON-RPC line in the body (no CORS preflight for text/plain),
        // and the header lines before it are only parse errors. An HTTP
        // request line ends the connection before any body is read, so no
        // page can reach a method, `script_run` above all.
        if looks_like_http(&raw) {
            let _ = out.error(Value::Null, -32600, HTTP_REFUSED);
            handler.record_call("(http request)", peer, false, Duration::ZERO);
            return;
        }
        let request: RpcRequest = match serde_json::from_slice(&raw) {
            Ok(request) => request,
            Err(error) => {
                let _ = out.error(Value::Null, -32700, &error.to_string());
                continue;
            }
        };
        let Some(id) = request.id else {
            continue;
        };
        let Some(method) = request.method else {
            let _ = out.error(id, -32600, "method is required");
            continue;
        };
        if request.jsonrpc.as_deref() != Some("2.0") {
            let _ = out.error(id, -32600, "jsonrpc must be 2.0");
            continue;
        }
        if method == "authenticate" {
            let started = Instant::now();
            let ok = request
                .params
                .as_ref()
                .and_then(|params| params.get("token"))
                .and_then(Value::as_str)
                == config.token.as_deref();
            if ok {
                authenticated = true;
                let _ = out.result(id, json!({ "authenticated": true }));
            } else {
                auth_failures = auth_failures.saturating_add(1);
                let _ = out.error(id, -32002, "unauthenticated");
                handler.record_call("authenticate", peer, false, started.elapsed());
                if auth_failures >= 3 {
                    return;
                }
                continue;
            }
            handler.record_call("authenticate", peer, true, started.elapsed());
            continue;
        }
        if !authenticated {
            let _ = out.error(id, -32002, "unauthenticated");
            handler.record_call(&method, peer, false, Duration::ZERO);
            continue;
        }
        if !peer.ip().is_loopback() && writes_local_file(&method, request.params.as_ref()) {
            let _ = out.error(
                id,
                -32003,
                if method == "restbus_export" {
                    "writing a file is only allowed for clients on this machine; omit `path` to get the text"
                } else if method == "sd_client_preset_import" {
                    "reading a file is only allowed for clients on this machine"
                } else {
                    "writing a file is only allowed for clients on this machine"
                },
            );
            handler.record_call(&method, peer, false, Duration::ZERO);
            continue;
        }
        // AU-032: starting a program (and reading or stopping one) is for
        // clients on this machine only, whatever the bind.
        if !peer.ip().is_loopback() && runs_local_program(&method) {
            let _ = out.error(id, -32003, methods::SCRIPTS_LOCAL_ONLY);
            handler.record_call(&method, peer, false, Duration::ZERO);
            continue;
        }
        let started = Instant::now();
        let mut params = request.params;
        let prepared = match prepare_view(handler.as_ref(), &mut params) {
            Ok(prepared) => prepared,
            Err(message) => {
                let _ = out.error(id, -32602, &message);
                handler.record_call(&method, peer, false, started.elapsed());
                continue;
            }
        };
        let response = match method.as_str() {
            "signal_subscribe" => subscribe(handler, out, subs, params),
            "signal_unsubscribe" => unsubscribe(subs, params),
            _ => handler.dispatch(&method, params, peer),
        };
        let response = match (response, prepared, handler.views()) {
            (Ok(result), Some(prepared), Some(views)) => views
                .finish(&method, prepared, &result)
                .map_err(|message| (-32000, message)),
            (response, _, _) => response,
        };
        let ok = response.is_ok();
        handler.record_call(&method, peer, ok, started.elapsed());
        match response {
            Ok(result) => {
                let _ = out.result(id, result);
            }
            Err((code, message)) => {
                let _ = out.error(id, code, &message);
            }
        }
    }
}

/// AU-030 `signal_subscribe`: adds a subscription and starts the pusher.
fn subscribe(
    handler: &Arc<dyn RpcHandler>,
    out: &Arc<Out>,
    subs: &Arc<ConnSubs>,
    params: Option<Value>,
) -> Result<Value, (i64, String)> {
    let mut list = subs
        .list
        .lock()
        .map_err(|_| (-32000, "subscriptions poisoned".to_string()))?;
    if list.len() >= MAX_SUBSCRIPTIONS {
        return Err((
            -32000,
            format!("at most {MAX_SUBSCRIPTIONS} subscriptions per connection"),
        ));
    }
    let id = subs.next_id.fetch_add(1, Ordering::Relaxed) + 1;
    let sub = handler.signal_subscribe(id, params)?;
    let result = json!({
        "sub": id,
        "intervalMs": sub.interval.as_millis() as u64,
        "signals": sub.signals,
    });
    list.push(sub);
    drop(list);
    if !subs.pusher.swap(true, Ordering::AcqRel) {
        let (handler, out, subs) = (Arc::clone(handler), Arc::clone(out), Arc::clone(subs));
        let _ = std::thread::Builder::new()
            .name("automation-push".into())
            .spawn(move || push_loop(handler.as_ref(), &out, &subs));
    }
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnsubscribeParams {
    sub: u64,
}

/// AU-030 `signal_unsubscribe`.
fn unsubscribe(subs: &ConnSubs, params: Option<Value>) -> Result<Value, (i64, String)> {
    let p: UnsubscribeParams = serde_json::from_value(params.unwrap_or_else(|| json!({})))
        .map_err(|e| (-32602, e.to_string()))?;
    let mut list = subs
        .list
        .lock()
        .map_err(|_| (-32000, "subscriptions poisoned".to_string()))?;
    let before = list.len();
    list.retain(|s| s.id != p.sub);
    if list.len() == before {
        return Err((
            -32602,
            format!("no subscription {} on this connection", p.sub),
        ));
    }
    Ok(json!({ "sub": p.sub, "unsubscribed": true }))
}

/// AU-030: sends each due subscription's coalesced update as a
/// `signal_update` notification, at most one per interval. Ends with the
/// connection or when the client stops reading.
fn push_loop(handler: &dyn RpcHandler, out: &Out, subs: &ConnSubs) {
    while subs.open.load(Ordering::Acquire) {
        let now = Instant::now();
        let mut updates = Vec::new();
        let mut wake = now + PUSH_IDLE;
        if let Ok(mut list) = subs.list.lock() {
            for sub in list.iter_mut() {
                if sub.next_due <= now {
                    sub.next_due = now + sub.interval;
                    updates.extend(handler.signal_poll(sub));
                }
                wake = wake.min(sub.next_due);
            }
        }
        for update in updates {
            let note = json!({ "jsonrpc": "2.0", "method": "signal_update", "params": update });
            if out.line(&note).is_err() {
                subs.open.store(false, Ordering::Release);
                return;
            }
        }
        std::thread::sleep(wake.saturating_duration_since(Instant::now()));
    }
}

/// AU-016, AU-018: take `view` out of the params (methods deny unknown fields)
/// and compile its program before the method runs.
fn prepare_view(
    handler: &dyn RpcHandler,
    params: &mut Option<Value>,
) -> Result<Option<radeau_view::Prepared>, String> {
    let Some(spec) = radeau_view::take_view(params)? else {
        return Ok(None);
    };
    let views = handler
        .views()
        .ok_or("view: the response filter is not available in this build")?;
    views.prepare(spec).map(Some)
}

/// RB-028, MG-004, SC-012: calls that write (or read) a file named by the client run only for
/// clients on this machine, even when the server is opened to the network.
fn writes_local_file(method: &str, params: Option<&Value>) -> bool {
    matches!(
        method,
        "restbus_export"
            | "plot_export_csv"
            | "sd_client_preset_export"
            // SC-012: reads a file of this machine.
            | "sd_client_preset_import"
    ) && params
        .and_then(|p| p.get("path"))
        .is_some_and(|p| !p.is_null())
}

/// AU-032: the script runner's methods.
fn runs_local_program(method: &str) -> bool {
    matches!(method, "script_run" | "script_status" | "script_stop")
}

/// Reads one line of at most [`MAX_LINE_BYTES`]; a longer one is refused
/// after `MAX_LINE_BYTES + 1` bytes, not buffered whole.
fn read_capped_line(reader: &mut BufReader<TcpStream>, out: &mut Vec<u8>) -> Result<usize, String> {
    let count = reader
        .by_ref()
        .take(MAX_LINE_BYTES as u64 + 1)
        .read_until(b'\n', out)
        .map_err(|error| format!("read request: {error}"))?;
    if count > MAX_LINE_BYTES {
        return Err("request line exceeds 1 MiB".into());
    }
    Ok(count)
}

const HTTP_REFUSED: &str =
    "this port speaks newline-delimited JSON-RPC 2.0, not HTTP: the connection is closed";

/// An HTTP/1.x request line (`METHOD target HTTP/1.1`): what a browser sends
/// first when a page posts to this port.
fn looks_like_http(line: &[u8]) -> bool {
    let line = line.trim_ascii();
    let Some(space) = line.iter().position(|&b| b == b' ') else {
        return false;
    };
    let method = &line[..space];
    (1..=16).contains(&method.len())
        && method.iter().all(u8::is_ascii_uppercase)
        && line.windows(6).any(|w| w == b" HTTP/")
}

fn write_error(stream: &mut TcpStream, id: Value, code: i64, message: &str) -> std::io::Result<()> {
    writeln!(
        stream,
        "{}",
        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
    )
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use serde_json::{json, Value};

    use super::*;
    use crate::codes::{DIR_RX, PROTO_SOMEIP, SOMEIP_TY_REQUEST};
    use crate::frame::{GenFrame, SNAP_LEN};

    struct TestHandler {
        capture: crate::capture::CaptureState,
        connected: AtomicUsize,
        calls: Mutex<Vec<(String, bool)>>,
        dispatched: Mutex<Vec<Option<Value>>>,
        views: radeau_view::ViewEngine,
    }

    impl Default for TestHandler {
        fn default() -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let dumps = std::env::temp_dir().join(format!(
                "radeau-server-dumps-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            Self {
                capture: crate::capture::CaptureState::default(),
                connected: AtomicUsize::new(0),
                calls: Mutex::new(Vec::new()),
                dispatched: Mutex::new(Vec::new()),
                views: radeau_view::ViewEngine::new(radeau_view::Runner::Inline, Some(dumps)),
            }
        }
    }

    impl TestHandler {
        fn with_frame() -> Self {
            let handler = Self::default();
            handler.capture.retain_frame_for_test(
                GenFrame {
                    bus: Default::default(),
                    idx: 7,
                    t_s: 0.001,
                    dir: DIR_RX,
                    src_ep: 0,
                    proto: PROTO_SOMEIP,
                    svc: 0x1234,
                    method: 0x5678,
                    msg_type: SOMEIP_TY_REQUEST,
                    session: -1,
                    wire_len: 64,
                    snap: [0; SNAP_LEN],
                    src_ip: u32::from_be_bytes([10, 0, 0, 1]),
                    dst_ip: u32::from_be_bytes([10, 0, 0, 2]),
                    src_mac: 1,
                    vlan: -1,
                    payload_off: 42,
                    rc: -1,
                    more: None,
                },
                vec![0; 64],
            );
            handler
        }
    }

    impl RpcHandler for TestHandler {
        fn client_connected(&self) {
            self.connected.fetch_add(1, Ordering::AcqRel);
        }

        fn client_disconnected(&self) {
            self.connected.fetch_sub(1, Ordering::AcqRel);
        }

        fn record_call(&self, method: &str, _client: SocketAddr, ok: bool, _elapsed: Duration) {
            self.calls.lock().unwrap().push((method.to_string(), ok));
        }

        fn views(&self) -> Option<&radeau_view::ViewEngine> {
            Some(&self.views)
        }

        fn signal_subscribe(
            &self,
            id: u64,
            params: Option<Value>,
        ) -> Result<crate::signals::Subscription, (i64, String)> {
            let catalog = crate::signals::test_catalog();
            let (signals, interval) = crate::signals::subscribe_resolve(Some(&catalog), params)?;
            let start = crate::signals::ring_cursor(&self.capture);
            Ok(crate::signals::Subscription::new(
                id, signals, interval, start,
            ))
        }

        fn signal_poll(
            &self,
            sub: &mut crate::signals::Subscription,
        ) -> Option<crate::signals::SignalUpdate> {
            let catalog = crate::signals::test_catalog();
            let _ = self
                .capture
                .with_frame_ring(|ring| sub.tick(ring, Some(&catalog)));
            sub.take_update()
        }

        fn dispatch(
            &self,
            method: &str,
            params: Option<Value>,
            _peer: SocketAddr,
        ) -> Result<Value, (i64, String)> {
            self.dispatched.lock().unwrap().push(params.clone());
            match method {
                "capture_status" => serde_json::to_value(self.capture.automation_status())
                    .map_err(|e| (-32000, e.to_string())),
                "trace_query" => {
                    let query: crate::rows::TraceQuery =
                        serde_json::from_value(params.unwrap_or_else(|| json!({})))
                            .map_err(|e| (-32602, e.to_string()))?;
                    if query.limit.is_some_and(|limit| !(1..=500).contains(&limit)) {
                        return Err((-32602, "limit must be 1..=500".into()));
                    }
                    serde_json::to_value(crate::rows::trace_query(&self.capture, &query).map_err(
                        |e| {
                            if e.contains("limit") || e.contains("dir") {
                                (-32602, e)
                            } else {
                                (-32000, e)
                            }
                        },
                    )?)
                    .map_err(|e| (-32000, e.to_string()))
                }
                _ => Err((-32601, "unknown method".into())),
            }
        }
    }

    fn spawn(handler: Arc<TestHandler>) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        start_listener(
            listener,
            handler,
            AutomationConfig {
                bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
                port: addr.port(),
                token: None,
                allowlist: Vec::new(),
            },
        );
        addr
    }

    fn request(addr: SocketAddr, method: &str, params: Option<Value>) -> Value {
        let mut stream = TcpStream::connect(addr).unwrap();
        let line = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params.unwrap_or_else(|| json!({})),
        });
        writeln!(stream, "{line}").unwrap();
        let mut response = String::new();
        BufReader::new(stream).read_line(&mut response).unwrap();
        serde_json::from_str(&response).unwrap()
    }

    // AU-002: with a token configured, calls before `authenticate` are refused
    // and three wrong tokens close the connection.
    #[test]
    fn au_002_token_is_required_and_three_failures_disconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        start_listener(
            listener,
            Arc::new(TestHandler::default()),
            AutomationConfig {
                bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
                port: addr.port(),
                token: Some("t".repeat(32)),
                allowlist: Vec::new(),
            },
        );
        let mut stream = TcpStream::connect(addr).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut send = |method: &str, params: Value| -> Option<Value> {
            writeln!(
                stream,
                "{}",
                json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
            )
            .ok()?;
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => None,
                Ok(_) => serde_json::from_str(&line).ok(),
            }
        };
        let refused = send("capture_status", json!({})).unwrap();
        assert_eq!(refused["error"]["code"], -32002);
        for _ in 0..3 {
            let wrong = send("authenticate", json!({"token": "nope"})).unwrap();
            assert_eq!(wrong["error"]["code"], -32002);
        }
        assert!(
            send("capture_status", json!({})).is_none(),
            "connection closed after 3 failures"
        );
    }

    #[test]
    fn au_001_tcp_client_calls_capture_status_and_logs_call() {
        let handler = Arc::new(TestHandler::default());
        let addr = spawn(Arc::clone(&handler));
        let response = request(addr, "capture_status", None);
        assert_eq!(response["result"]["running"], false);
        assert_eq!(
            handler.calls.lock().unwrap().as_slice(),
            &[("capture_status".into(), true)]
        );
    }

    #[test]
    fn au_001_unknown_method_returns_json_rpc_error() {
        let response = request(
            spawn(Arc::new(TestHandler::default())),
            "missing_method",
            None,
        );
        assert_eq!(response["error"]["code"], -32601);
    }

    #[test]
    fn au_001_invalid_params_return_json_rpc_error() {
        let response = request(
            spawn(Arc::new(TestHandler::default())),
            "trace_query",
            Some(json!({ "unknownField": true })),
        );
        assert_eq!(response["error"]["code"], -32602);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknownField"));
    }

    #[test]
    fn au_001_fifth_client_gets_too_many_clients_error() {
        let addr = spawn(Arc::new(TestHandler::default()));
        let _held = (0..MAX_CLIENTS)
            .map(|_| TcpStream::connect(addr).unwrap())
            .collect::<Vec<_>>();
        let mut fifth = TcpStream::connect(addr).unwrap();
        let mut response = String::new();
        BufReader::new(&mut fifth).read_line(&mut response).unwrap();
        let response: Value = serde_json::from_str(&response).unwrap();
        assert_eq!(response["error"]["code"], -32001);
    }

    #[test]
    fn au_001_oversize_line_is_rejected() {
        let addr = spawn(Arc::new(TestHandler::default()));
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.write_all(&vec![b' '; MAX_LINE_BYTES + 1]).unwrap();
        stream.write_all(b"\n").unwrap();
        let mut response = String::new();
        BufReader::new(stream).read_line(&mut response).unwrap();
        let response: Value = serde_json::from_str(&response).unwrap();
        assert_eq!(response["error"]["code"], -32600);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("1 MiB"));
    }

    #[test]
    fn au_005_trace_query_dispatches_to_rows() {
        let response = request(
            spawn(Arc::new(TestHandler::with_frame())),
            "trace_query",
            Some(json!({ "protocols": ["some/ip"], "limit": 1 })),
        );
        assert_eq!(response["result"]["total"], 1);
        assert_eq!(response["result"]["rows"][0]["idx"], 7);
        assert_eq!(response["result"]["rows"][0]["protocol"], "SOME/IP");
    }

    // AU-016: `view` is removed before dispatch (methods deny unknown fields)
    // and the answer without it is unchanged.
    #[test]
    fn au_016_view_is_stripped_before_dispatch_and_plain_answers_are_unchanged() {
        let handler = Arc::new(TestHandler::with_frame());
        let addr = spawn(Arc::clone(&handler));
        let plain = request(addr, "trace_query", Some(json!({ "limit": 1 })));
        let viewed = request(
            addr,
            "trace_query",
            Some(json!({ "limit": 1, "view": { "jq": ".rows[0] | {idx, protocol}" } })),
        );
        assert_eq!(
            viewed["result"]["result"],
            json!({"idx": 7, "protocol": "SOME/IP"})
        );
        let meta = &viewed["result"]["view"];
        assert_eq!(meta["outputs"], 1);
        assert_eq!(meta["truncated"], false);
        assert_eq!(
            meta["fullBytes"],
            serde_json::to_vec(&plain["result"]).unwrap().len()
        );
        assert_eq!(
            handler.dispatched.lock().unwrap().as_slice(),
            &[Some(json!({"limit": 1})), Some(json!({"limit": 1}))]
        );
    }

    // AU-018: an invalid program is refused before the method runs.
    #[test]
    fn au_018_invalid_program_is_refused_before_dispatch() {
        let handler = Arc::new(TestHandler::with_frame());
        let addr = spawn(Arc::clone(&handler));
        let refused = request(
            addr,
            "trace_query",
            Some(json!({ "view": { "jq": ".rows[" } })),
        );
        assert_eq!(refused["error"]["code"], -32602);
        assert!(refused["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("view: jq"));
        let unknown = request(
            addr,
            "capture_status",
            Some(json!({ "view": { "dumpPath": "/tmp/x" } })),
        );
        assert_eq!(unknown["error"]["code"], -32602);
        assert!(handler.dispatched.lock().unwrap().is_empty());
    }

    // AU-016, AU-017: methods without params accept `view` too, and `dump`
    // writes the unfiltered answer.
    #[test]
    fn au_017_dump_through_the_server_holds_the_unfiltered_answer() {
        let handler = Arc::new(TestHandler::default());
        let addr = spawn(Arc::clone(&handler));
        let plain = request(addr, "capture_status", None);
        let viewed = request(
            addr,
            "capture_status",
            Some(json!({ "view": { "jq": ".running", "dump": true } })),
        );
        assert_eq!(viewed["result"]["result"], false);
        let path = viewed["result"]["view"]["dumpPath"].as_str().unwrap();
        let dumped: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(dumped, plain["result"]);
        let _ = std::fs::remove_dir_all(std::path::Path::new(path).parent().unwrap());
    }

    fn motion_frame(idx: u64, t_s: f64, raw: u16) -> (GenFrame, Vec<u8>) {
        let mut wire = vec![0u8; 42];
        wire.extend(crate::signals::test_someip_msg(
            0x1104,
            0x8001,
            &[(raw >> 8) as u8, raw as u8, 0, 0],
        ));
        let frame = GenFrame {
            bus: Default::default(),
            idx,
            t_s,
            dir: DIR_RX,
            src_ep: 0,
            proto: PROTO_SOMEIP,
            svc: 0x1104,
            method: 0x8001,
            msg_type: 2,
            session: -1,
            wire_len: wire.len() as u32,
            snap: [0; SNAP_LEN],
            src_ip: 0,
            dst_ip: 0,
            src_mac: 0,
            vlan: -1,
            payload_off: 42,
            rc: -1,
            more: None,
        };
        (frame, wire)
    }

    // AU-030 over TCP: a subscription on a 1 kHz feed is pushed as
    // `signal_update` notifications at most once per 100 ms interval, with
    // the latest value and the overwritten ones counted; unsubscribing
    // stops them; an unknown subscription is refused.
    #[test]
    fn au_030_subscription_pushes_coalesced_updates_on_the_connection() {
        let handler = Arc::new(TestHandler::default());
        let addr = spawn(Arc::clone(&handler));
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut read = || -> Option<Value> {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(n) if n > 0 => serde_json::from_str(&line).ok(),
                _ => None,
            }
        };
        writeln!(
            stream,
            "{}",
            json!({"jsonrpc": "2.0", "id": 1, "method": "signal_subscribe",
                   "params": {"signals": ["VehicleDynamics.Motion.speed"]}})
        )
        .unwrap();
        let reply = read().unwrap();
        assert_eq!(reply["result"]["sub"], 1);
        assert_eq!(reply["result"]["intervalMs"], 100);
        assert_eq!(
            reply["result"]["signals"][0]["signal"],
            "VehicleDynamics.Motion.speed"
        );
        let feeder = Arc::clone(&handler);
        let feed = std::thread::spawn(move || {
            let start = std::time::Instant::now();
            for idx in 0..1_000u64 {
                let (frame, wire) = motion_frame(idx, idx as f64 / 1000.0, idx as u16);
                feeder.capture.retain_frame_for_test(frame, wire);
                let due = start + Duration::from_millis(idx + 1);
                std::thread::sleep(due.saturating_duration_since(std::time::Instant::now()));
            }
        });
        let started = std::time::Instant::now();
        let mut updates = Vec::new();
        while started.elapsed() < Duration::from_millis(1_000) {
            if let Some(note) = read() {
                assert_eq!(note["method"], "signal_update");
                assert!(note.get("id").is_none());
                updates.push((started.elapsed(), note["params"].clone()));
            }
        }
        feed.join().unwrap();
        assert!(
            (5..=11).contains(&updates.len()),
            "{} updates in 1 s",
            updates.len()
        );
        for pair in updates.windows(2) {
            assert!(pair[1].0 - pair[0].0 >= Duration::from_millis(60));
        }
        let (_, last) = updates.last().unwrap();
        assert_eq!(last["sub"], 1);
        assert_eq!(last["values"][0]["signal"], "VehicleDynamics.Motion.speed");
        assert!(last["dropped"].as_u64().unwrap() > 0);
        let t = last["values"][0]["t"].as_f64().unwrap();
        let v = last["values"][0]["value"].as_f64().unwrap();
        assert!((v - (t * 1000.0).round() * 0.1).abs() < 1e-6, "t {t} v {v}");
        writeln!(
            stream,
            "{}",
            json!({"jsonrpc": "2.0", "id": 2, "method": "signal_unsubscribe", "params": {"sub": 1}})
        )
        .unwrap();
        let mut answer = None;
        while let Some(line) = read() {
            if line.get("id").is_some() {
                answer = Some(line);
                break;
            }
        }
        assert_eq!(answer.unwrap()["result"]["unsubscribed"], true);
        let (frame, wire) = motion_frame(5_000, 5.0, 7);
        handler.capture.retain_frame_for_test(frame, wire);
        std::thread::sleep(Duration::from_millis(250));
        assert!(read().is_none(), "no updates after unsubscribe");
        writeln!(
            stream,
            "{}",
            json!({"jsonrpc": "2.0", "id": 3, "method": "signal_unsubscribe", "params": {"sub": 9}})
        )
        .unwrap();
        assert_eq!(read().unwrap()["error"]["code"], -32602);
    }

    // AU-032: a browser POST whose body is a JSON-RPC line (what a web page
    // can send to 127.0.0.1 without a preflight) is refused at its request
    // line and the connection closed: the body never reaches a method.
    #[test]
    fn au_032_an_http_request_is_refused_before_its_body_is_read() {
        let handler = Arc::new(TestHandler::default());
        let addr = spawn(Arc::clone(&handler));
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "script_run",
                          "params": {"path": "/tmp/x.py"}})
        .to_string();
        let request = format!(
            "POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://example.invalid\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}\n",
            body.len() + 1
        );
        // The server may close after the request line while the rest is
        // still being written (macOS then fails the write with a broken
        // pipe): that is the refusal under test, not an error.
        match stream.write_all(request.as_bytes()) {
            Ok(()) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                ) => {}
            Err(e) => panic!("write: {e}"),
        }
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        let first: Value = serde_json::from_str(&first).unwrap();
        assert_eq!(first["error"]["code"], -32600);
        assert!(first["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not HTTP"));
        // The server closes without reading the headers and body. When those
        // bytes have already reached it, the kernel answers the close with a
        // reset instead of an orderly end: both mean closed, and either way
        // nothing more may arrive.
        let mut rest = String::new();
        match reader.read_to_string(&mut rest) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
            Err(e) => panic!("unexpected error after the refusal: {e}"),
        }
        assert_eq!(rest, "", "closed after the request line");
        assert!(super::looks_like_http(b"GET /ws HTTP/1.1\r\n"));
        assert!(!super::looks_like_http(br#"{"method":"GET / HTTP/1.1"}"#));
    }

    #[test]
    fn au_032_script_methods_are_for_local_clients_only() {
        for method in ["script_run", "script_status", "script_stop"] {
            assert!(super::runs_local_program(method));
        }
        assert!(!super::runs_local_program("signal_subscribe"));
    }

    #[test]
    fn rb_028_file_writes_are_for_local_clients_only() {
        use serde_json::json;
        assert!(super::writes_local_file(
            "restbus_export",
            Some(&json!({ "path": "/tmp/a.json" }))
        ));
        assert!(!super::writes_local_file(
            "restbus_export",
            Some(&json!({}))
        ));
        assert!(!super::writes_local_file("restbus_export", None));
        // MG-004: a pane's CSV is written where the client says.
        assert!(super::writes_local_file(
            "plot_export_csv",
            Some(&json!({ "pane": 1, "path": "/tmp/pane.csv" }))
        ));
        assert!(!super::writes_local_file(
            "restbus_export",
            Some(&json!({ "path": null }))
        ));
        assert!(!super::writes_local_file(
            "restbus_load",
            Some(&json!({ "path": "/tmp/a.json" }))
        ));
        // SC-012: subscription set files in and out.
        for m in ["sd_client_preset_import", "sd_client_preset_export"] {
            assert!(super::writes_local_file(
                m,
                Some(&json!({ "path": "/tmp/s.json" }))
            ));
        }
        assert!(!super::writes_local_file(
            "sd_client_preset_save",
            Some(&json!({ "name": "bench" }))
        ));
    }
}
