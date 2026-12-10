//! AU-031: pushed signal updates for MCP clients.
//!
//! MCP tools are request/response, so the app's `signal_update`
//! notifications (AU-030) cannot reach an agent directly. radeau-mcp holds
//! one extra automation connection for subscriptions. Its reader thread
//! keeps, per subscription, the latest value of each signal pushed since the
//! last poll and counts what was overwritten; `signal_poll` hands that over,
//! waiting up to `waitMs` (≤ 25 s) for the first update. The subscriptions
//! live as long as this radeau-mcp process and its connection; when the app
//! goes away they end and a poll says so.

use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Longest a `signal_poll` waits.
pub(crate) const MAX_WAIT_MS: u64 = 25_000;
const REPLY_TIMEOUT: Duration = Duration::from_secs(30);

/// What a subscription received since the last poll.
#[derive(Default, Debug)]
pub(crate) struct Buffer {
    latest: BTreeMap<String, Value>,
    dropped: u64,
    updates: u64,
}

impl Buffer {
    /// Folds one `signal_update` in: the latest value per signal wins, the
    /// app's drop count and every value overwritten here are counted.
    pub(crate) fn merge(&mut self, params: &Value) {
        self.updates += 1;
        self.dropped += params.get("dropped").and_then(Value::as_u64).unwrap_or(0);
        for value in params
            .get("values")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(signal) = value.get("signal").and_then(Value::as_str) else {
                continue;
            };
            if self
                .latest
                .insert(signal.to_string(), value.clone())
                .is_some()
            {
                self.dropped += 1;
            }
        }
    }

    fn take(&mut self, sub: u64, waited: Duration) -> Value {
        let values: Vec<Value> = std::mem::take(&mut self.latest).into_values().collect();
        let answer = json!({
            "sub": sub,
            "values": values,
            "dropped": self.dropped,
            "updates": self.updates,
            "waitedMs": u64::try_from(waited.as_millis()).unwrap_or(u64::MAX),
        });
        self.dropped = 0;
        self.updates = 0;
        answer
    }
}

#[derive(Default)]
struct Shared {
    responses: HashMap<u64, Value>,
    buffers: HashMap<u64, Buffer>,
    /// Why the connection ended, once it has.
    closed: Option<String>,
}

type SharedRef = Arc<(Mutex<Shared>, Condvar)>;

struct SubConn {
    stream: TcpStream,
    port: u16,
    next_id: u64,
    shared: SharedRef,
}

static SUBS: Mutex<Option<SubConn>> = Mutex::new(None);

pub(crate) fn is_subscription_tool(name: &str) -> bool {
    matches!(
        name,
        "signal_subscribe" | "signal_unsubscribe" | "signal_poll"
    )
}

/// Serves the three subscription tools.
pub(crate) fn call(tool: &str, args: &Value, port: u16) -> Result<Value, String> {
    if tool == "signal_poll" {
        return poll(args);
    }
    let mut slot = SUBS
        .lock()
        .map_err(|_| "subscription connection poisoned".to_string())?;
    let stale = slot.as_ref().is_some_and(|c| {
        c.port != port || c.shared.0.lock().ok().is_none_or(|s| s.closed.is_some())
    });
    if stale {
        *slot = None;
    }
    if slot.is_none() {
        if tool == "signal_unsubscribe" {
            return Err("no subscriptions are open".into());
        }
        *slot = Some(connect(port)?);
    }
    let conn = slot.as_mut().expect("connection set above");
    let result = request(conn, tool, args)?;
    let mut shared = conn.shared.0.lock().map_err(|_| "poisoned".to_string())?;
    match tool {
        "signal_subscribe" => {
            if let Some(sub) = result.get("sub").and_then(Value::as_u64) {
                shared.buffers.insert(sub, Buffer::default());
            }
        }
        _ => {
            if let Some(sub) = args.get("sub").and_then(Value::as_u64) {
                shared.buffers.remove(&sub);
            }
        }
    }
    Ok(result)
}

fn poll(args: &Value) -> Result<Value, String> {
    if args.get("view").is_some_and(|v| !v.is_null()) {
        return Err("view is not available for signal_poll (its answer holds one value per subscribed signal)".into());
    }
    let sub = args
        .get("sub")
        .and_then(Value::as_u64)
        .ok_or("sub is required: the id signal_subscribe returned")?;
    let wait = Duration::from_millis(
        args.get("waitMs")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(MAX_WAIT_MS),
    );
    let shared = SUBS
        .lock()
        .map_err(|_| "subscription connection poisoned".to_string())?
        .as_ref()
        .map(|c| Arc::clone(&c.shared))
        .ok_or_else(|| format!("no subscription {sub}: call signal_subscribe first"))?;
    poll_shared(&shared, sub, wait)
}

fn poll_shared(shared: &SharedRef, sub: u64, wait: Duration) -> Result<Value, String> {
    let started = Instant::now();
    let (lock, ready) = &**shared;
    let mut state = lock.lock().map_err(|_| "poisoned".to_string())?;
    loop {
        let closed = state.closed.clone();
        let Some(buffer) = state.buffers.get_mut(&sub) else {
            return Err(match closed {
                Some(why) => format!("subscription {sub} ended: {why}; subscribe again"),
                None => format!("no subscription {sub}: call signal_subscribe first"),
            });
        };
        let elapsed = started.elapsed();
        if let (Some(why), true) = (&closed, buffer.latest.is_empty()) {
            // Values that arrived before the end were handed over by the
            // previous poll; from now on a poll says the subscription ended
            // instead of answering an empty list forever.
            state.buffers.remove(&sub);
            return Err(format!("subscription {sub} ended: {why}; subscribe again"));
        }
        if !buffer.latest.is_empty() || elapsed >= wait {
            return Ok(buffer.take(sub, elapsed));
        }
        state = ready
            .wait_timeout(state, wait.saturating_sub(elapsed))
            .map_err(|_| "poisoned".to_string())?
            .0;
    }
}

fn connect(port: u16) -> Result<SubConn, String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let stream = TcpStream::connect_timeout(&addr, crate::CONNECT_TIMEOUT)
        .map_err(|_| crate::not_running_message(port))?;
    let reader = stream
        .try_clone()
        .map_err(|e| format!("failed to clone automation stream: {e}"))?;
    let shared: SharedRef = Arc::default();
    let thread_shared = Arc::clone(&shared);
    std::thread::Builder::new()
        .name("radeau-mcp-subs".into())
        .spawn(move || read_loop(reader, &thread_shared))
        .map_err(|e| format!("failed to start the subscription reader: {e}"))?;
    let mut conn = SubConn {
        stream,
        port,
        next_id: 1,
        shared,
    };
    if let Ok(token) = std::env::var("RADEAU_AUTOMATION_TOKEN") {
        if !token.is_empty() {
            request(&mut conn, "authenticate", &json!({ "token": token }))?;
        }
    }
    Ok(conn)
}

fn read_loop(stream: TcpStream, shared: &SharedRef) {
    let mut reader = BufReader::new(stream);
    let (lock, ready) = &**shared;
    let why = loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break "the automation connection closed (RadEAU quit?)".to_string(),
            Err(e) => break format!("the automation connection failed: {e}"),
            Ok(_) => {}
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Ok(mut state) = lock.lock() else {
            return;
        };
        match message.get("id").and_then(Value::as_u64) {
            Some(id) => {
                state.responses.insert(id, message);
            }
            None if message.get("method").and_then(Value::as_str) == Some("signal_update") => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                if let Some(buffer) = params
                    .get("sub")
                    .and_then(Value::as_u64)
                    .and_then(|sub| state.buffers.get_mut(&sub))
                {
                    buffer.merge(&params);
                }
            }
            None => {}
        }
        ready.notify_all();
    };
    if let Ok(mut state) = lock.lock() {
        state.closed = Some(why);
    }
    ready.notify_all();
}

fn request(conn: &mut SubConn, method: &str, params: &Value) -> Result<Value, String> {
    let id = conn.next_id;
    conn.next_id += 1;
    let mut line =
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string();
    line.push('\n');
    conn.stream
        .write_all(line.as_bytes())
        .map_err(|e| format!("failed to write automation request: {e}"))?;
    let deadline = Instant::now() + REPLY_TIMEOUT;
    let (lock, ready) = &*conn.shared;
    let mut state = lock.lock().map_err(|_| "poisoned".to_string())?;
    loop {
        if let Some(response) = state.responses.remove(&id) {
            if let Some(message) = crate::rpc_error_message(&response) {
                return Err(message);
            }
            return response
                .get("result")
                .cloned()
                .ok_or_else(|| "automation response missing result".to_string());
        }
        if let Some(why) = &state.closed {
            return Err(why.clone());
        }
        let now = Instant::now();
        if now >= deadline {
            return Err("RadEAU did not answer within 30 s".into());
        }
        state = ready
            .wait_timeout(state, deadline - now)
            .map_err(|_| "poisoned".to_string())?
            .0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    // AU-031: the latest value per signal wins; the app's drops and the
    // values overwritten between polls are counted.
    #[test]
    fn au_031_poll_buffer_keeps_latest_values_and_counts_drops() {
        let mut buffer = Buffer::default();
        buffer.merge(&json!({ "sub": 1, "dropped": 9, "values": [
            { "signal": "A.B.speed", "t": 0.1, "value": 1.0, "unit": "km/h" },
            { "signal": "A.B.yaw", "t": 0.1, "value": 5.0, "unit": "" }
        ] }));
        buffer.merge(&json!({ "sub": 1, "dropped": 4, "values": [
            { "signal": "A.B.speed", "t": 0.2, "value": 2.0, "unit": "km/h" }
        ] }));
        let answer = buffer.take(1, Duration::ZERO);
        assert_eq!(answer["updates"], 2);
        assert_eq!(answer["dropped"], 9 + 4 + 1);
        assert_eq!(answer["values"][0]["signal"], "A.B.speed");
        assert_eq!(answer["values"][0]["value"], 2.0);
        assert_eq!(answer["values"][1]["value"], 5.0);
        let empty = buffer.take(1, Duration::ZERO);
        assert_eq!(empty["values"], json!([]));
        assert_eq!(empty["dropped"], 0);
    }

    // AU-031: subscribe through the subscription connection, receive pushed
    // notifications, poll them (waiting for the first), unsubscribe.
    #[test]
    fn au_031_subscribe_poll_and_unsubscribe_over_a_connection() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["method"], "signal_subscribe");
            let reply = json!({ "jsonrpc": "2.0", "id": request["id"], "result": { "sub": 7, "intervalMs": 100, "signals": [] } });
            writeln!(stream, "{reply}").unwrap();
            std::thread::sleep(Duration::from_millis(300));
            for value in [1.0, 2.0] {
                let note = json!({ "jsonrpc": "2.0", "method": "signal_update", "params": {
                    "sub": 7, "dropped": 3,
                    "values": [{ "signal": "S.E.speed", "t": value / 10.0, "value": value, "unit": "km/h" }] } });
                writeln!(stream, "{note}").unwrap();
            }
            line.clear();
            reader.read_line(&mut line).unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["method"], "signal_unsubscribe");
            let reply = json!({ "jsonrpc": "2.0", "id": request["id"], "result": { "sub": 7, "unsubscribed": true } });
            writeln!(stream, "{reply}").unwrap();
        });
        let subscribed = call(
            "signal_subscribe",
            &json!({ "signals": ["S.E.speed"] }),
            port,
        )
        .unwrap();
        assert_eq!(subscribed["sub"], 7);
        let started = Instant::now();
        let first = call("signal_poll", &json!({ "sub": 7, "waitMs": 5000 }), port).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(200), "it waited");
        assert!(started.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(100));
        let second = call("signal_poll", &json!({ "sub": 7 }), port).unwrap();
        let values: Vec<f64> = [&first, &second]
            .iter()
            .flat_map(|a| a["values"].as_array().unwrap().clone())
            .map(|v| v["value"].as_f64().unwrap())
            .collect();
        assert_eq!(values.last(), Some(&2.0));
        let dropped = first["dropped"].as_u64().unwrap() + second["dropped"].as_u64().unwrap();
        assert_eq!(dropped, 6 + (2 - values.len() as u64));
        let unknown = call("signal_poll", &json!({ "sub": 8 }), port).unwrap_err();
        assert!(unknown.contains("no subscription 8"));
        let gone = call("signal_unsubscribe", &json!({ "sub": 7 }), port).unwrap();
        assert_eq!(gone["unsubscribed"], true);
        assert!(call("signal_poll", &json!({ "sub": 7 }), port).is_err());
        server.join().unwrap();
    }

    // AU-031: when the app goes away, a poll says the subscription ended
    // (after handing over what arrived before), not an empty answer forever.
    #[test]
    fn au_031_a_poll_after_the_app_went_away_says_the_subscription_ended() {
        let shared: SharedRef = Arc::default();
        {
            let mut state = shared.0.lock().unwrap();
            let mut buffer = Buffer::default();
            buffer.merge(&json!({ "sub": 3, "dropped": 0, "values": [
                { "signal": "S.E.speed", "t": 0.1, "value": 1.0, "unit": "" }
            ] }));
            state.buffers.insert(3, buffer);
            state.closed = Some("the automation connection closed".into());
        }
        let last = poll_shared(&shared, 3, Duration::ZERO).unwrap();
        assert_eq!(last["values"][0]["value"], 1.0);
        let ended = poll_shared(&shared, 3, Duration::from_secs(5)).unwrap_err();
        assert!(ended.contains("subscription 3 ended"), "{ended}");
        assert!(poll_shared(&shared, 3, Duration::ZERO).is_err());
    }
}
