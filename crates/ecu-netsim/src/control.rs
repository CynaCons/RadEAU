//! NS-005: the control channel, JSON-RPC 2.0 over TCP (default
//! 127.0.0.1:5561), one request per line like RadEAU's automation surface.
//!
//! Methods: `scenario_status`, `nodes_list`, `services_list`, `authenticate`
//! and the fault verbs of SRS_ecu_netsim §7 (`stop_offer`, `resume_offer`,
//! `drop_events`, `delay_events`, `clock_step`, `clock_drift`,
//! `reboot_node`, `pause_node`, `resume_node`, `link_flap`). A verb becomes a
//! `Fault` applied at the next simulated millisecond, the same as one from
//! `--fault` or a scenario file.
//!
//! Security as the automation surface (PRD §8.1): loopback by default; a
//! non-loopback bind needs a token and an allowlist or the simulator refuses
//! to start; peers outside loopback and the allowlist are closed at once;
//! with a token, every call before `authenticate` is refused and three wrong
//! tokens close the connection.

use crate::can_bus::{message_names, CHANNELS};
use crate::{
    gptp_clock::GM,
    sd_lifecycle::{FaultKind, NODE_NAMES},
    topology::{NODES, PORT_NAMES, SERVICE_NAMES},
};
use serde_json::{json, Map, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::mpsc,
    thread,
    time::Duration,
};

pub const DEFAULT_PORT: u16 = 5561;
const MAX_LINE: usize = 64 * 1024;
const MIN_TOKEN_LEN: usize = 16;
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

/// The fault verbs, in SRS §7 order.
pub const VERBS: [&str; 14] = [
    "stop_offer",
    "resume_offer",
    "drop_events",
    "delay_events",
    "clock_step",
    "clock_drift",
    "reboot_node",
    "pause_node",
    "resume_node",
    "link_flap",
    "can_missing",
    "can_stuck",
    "can_cycle",
    "can_error_burst",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    Status,
    NodesList,
    ServicesList,
    /// A fault verb on node `node` (for `link_flap`: switch port `node + 1`).
    Fault {
        kind: FaultKind,
        node: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// One call for the simulation loop, with the channel its answer goes back on.
pub struct Request {
    pub call: Call,
    pub reply: mpsc::Sender<Result<Value, RpcError>>,
}

/// Parses a method and its params into a call.
pub fn parse_call(method: &str, params: Option<&Value>) -> Result<Call, RpcError> {
    let empty = Map::new();
    let params = match params {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(map)) => map,
        Some(_) => return Err(RpcError::new(-32602, "params must be an object")),
    };
    let no_params = |call: Call| {
        if let Some(key) = params.keys().next() {
            Err(RpcError::new(
                -32602,
                format!("unknown parameter `{key}` ({method} takes none)"),
            ))
        } else {
            Ok(call)
        }
    };
    match method {
        "scenario_status" => no_params(Call::Status),
        "nodes_list" => no_params(Call::NodesList),
        "services_list" => no_params(Call::ServicesList),
        verb if VERBS.contains(&verb) => parse_verb(verb, params)
            .map(|(kind, node)| Call::Fault { kind, node })
            .map_err(|message| RpcError::new(-32602, message)),
        _ => Err(RpcError::new(
            -32601,
            format!(
                "unknown method `{method}` (expected scenario_status, nodes_list, services_list, authenticate or a fault verb: {})",
                VERBS.join(", ")
            ),
        )),
    }
}

/// NS-005 / NS-006: a verb's parameters, shared by the control channel and
/// the scenario file. Messages name the field: `count: must be 1..=1000000`.
pub fn parse_verb(verb: &str, params: &Map<String, Value>) -> Result<(FaultKind, usize), String> {
    let (target, numbers): (&str, &[&str]) = match verb {
        "stop_offer" | "resume_offer" => ("service", &[]),
        "drop_events" => ("service", &["count"]),
        "delay_events" => ("service", &["ms", "duration_ms"]),
        "clock_step" => ("node", &["us"]),
        "clock_drift" => ("node", &["ppm"]),
        "reboot_node" | "pause_node" | "resume_node" => ("node", &[]),
        "link_flap" => ("port", &["ms"]),
        "can_missing" | "can_stuck" => ("message", &["duration_ms"]),
        "can_cycle" => ("message", &["ms", "duration_ms"]),
        "can_error_burst" => ("channel", &["count"]),
        _ => {
            return Err(format!(
                "unknown verb `{verb}` (expected one of {})",
                VERBS.join(", ")
            ))
        }
    };
    for key in params.keys() {
        if key != target && !numbers.contains(&key.as_str()) {
            let mut expected = vec![target];
            expected.extend_from_slice(numbers);
            return Err(format!(
                "{key}: unknown parameter for {verb} (expected {})",
                expected.join(", ")
            ));
        }
    }
    let value = |key: &str| {
        params
            .get(key)
            .ok_or_else(|| format!("{key}: required for {verb}"))
    };
    let node = match target {
        "service" => service(value("service")?).map_err(|e| format!("service: {e}"))?,
        "node" => node(value("node")?).map_err(|e| format!("node: {e}"))?,
        "message" => can_message(value("message")?).map_err(|e| format!("message: {e}"))?,
        "channel" => value("channel")?
            .as_u64()
            .filter(|c| *c < CHANNELS as u64)
            .ok_or("channel: must be 0 (classical) or 1 (CAN FD)")? as usize,
        _ => port(value("port")?).map_err(|e| format!("port: {e}"))?,
    };
    let int = |key: &str, lo: i64, hi: i64| -> Result<i64, String> {
        let v = value(key)?;
        v.as_i64()
            .filter(|n| (lo..=hi).contains(n))
            .ok_or_else(|| format!("{key}: must be an integer in {lo}..={hi}, got {v}"))
    };
    let not_gm = |node: usize| {
        if node == GM {
            Err(format!(
                "node: fusion is the gPTP grandmaster, the reference time; {verb} applies to camera, radar, lidar or dynamics"
            ))
        } else {
            Ok(node)
        }
    };
    let kind = match verb {
        "stop_offer" => FaultKind::StopOffer,
        "resume_offer" => FaultKind::ResumeOffer,
        "reboot_node" => FaultKind::RebootNode,
        "pause_node" => FaultKind::PauseNode,
        "resume_node" => FaultKind::ResumeNode,
        "can_missing" => FaultKind::CanMissing {
            duration_ms: int("duration_ms", 1, 3_600_000)? as u64,
        },
        "can_stuck" => FaultKind::CanStuck {
            duration_ms: int("duration_ms", 1, 3_600_000)? as u64,
        },
        "can_cycle" => FaultKind::CanCycle {
            cycle_ms: int("ms", 1, 60_000)? as u64,
            duration_ms: int("duration_ms", 1, 3_600_000)? as u64,
        },
        "can_error_burst" => FaultKind::CanErrorBurst {
            count: int("count", 1, 10_000)? as u32,
        },
        "drop_events" => FaultKind::DropEvents {
            count: int("count", 1, 1_000_000)? as u32,
        },
        "delay_events" => FaultKind::DelayEvents {
            delay_ms: int("ms", 1, 10_000)? as u64,
            duration_ms: int("duration_ms", 1, 3_600_000)? as u64,
        },
        "clock_step" => {
            not_gm(node)?;
            let us = int("us", -1_000_000, 1_000_000)?;
            if us == 0 {
                return Err("us: must not be 0".into());
            }
            FaultKind::ClockStep { ns: us * 1000 }
        }
        "clock_drift" => {
            not_gm(node)?;
            let v = value("ppm")?;
            let ppm = v
                .as_f64()
                .filter(|p| p.is_finite() && p.abs() <= 500.0 && *p != 0.0)
                .ok_or_else(|| format!("ppm: must be a non-zero number in -500..=500, got {v}"))?;
            FaultKind::ClockDrift {
                ppb: (ppm * 1000.0).round() as i64,
            }
        }
        _ => FaultKind::LinkFlap {
            ms: int("ms", 1, 60_000)? as u64,
        },
    };
    Ok((kind, node))
}

/// A service by id (4353 or "0x1101"), service name or node name.
fn service(v: &Value) -> Result<usize, String> {
    let known = || {
        NODES
            .iter()
            .zip(SERVICE_NAMES)
            .map(|(n, name)| format!("0x{:04x} {name}", n.service))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let id = match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            Some(hex) => u64::from_str_radix(hex, 16).ok(),
            None => {
                if let Some(i) = SERVICE_NAMES.iter().position(|n| n == s) {
                    return Ok(i);
                }
                if let Some(i) = NODE_NAMES.iter().position(|n| n == s) {
                    return Ok(i);
                }
                s.parse().ok()
            }
        },
        _ => None,
    };
    id.and_then(|id| NODES.iter().position(|n| u64::from(n.service) == id))
        .ok_or_else(|| format!("unknown service {v} (expected one of {})", known()))
}

/// A CAN message of the schedule, by name; its index there.
fn can_message(v: &Value) -> Result<usize, String> {
    let names = message_names();
    v.as_str()
        .and_then(|s| names.iter().position(|n| n == s))
        .ok_or_else(|| {
            format!(
                "unknown CAN message {v} (expected one of {})",
                names.join(", ")
            )
        })
}

fn node(v: &Value) -> Result<usize, String> {
    v.as_str()
        .and_then(|s| NODE_NAMES.iter().position(|n| *n == s))
        .ok_or_else(|| {
            format!(
                "unknown node {v} (expected one of {})",
                NODE_NAMES.join(", ")
            )
        })
}

/// A switch port by id (1..=6) or name; returns port − 1.
fn port(v: &Value) -> Result<usize, String> {
    let index = match v {
        Value::Number(n) => n
            .as_u64()
            .filter(|p| (1..=PORT_NAMES.len() as u64).contains(p))
            .map(|p| p as usize - 1),
        Value::String(s) => PORT_NAMES.iter().position(|n| n == s),
        _ => None,
    };
    index.ok_or_else(|| {
        format!(
            "unknown port {v} (expected 1..=6 or one of {})",
            PORT_NAMES.join(", ")
        )
    })
}

/// Where and how the channel listens (`--control-*`).
#[derive(Clone, Debug)]
pub struct ControlConfig {
    pub bind: IpAddr,
    pub port: u16,
    pub token: Option<String>,
    pub allow: Vec<IpAddr>,
}

impl Default for ControlConfig {
    fn default() -> Self {
        Self {
            bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: DEFAULT_PORT,
            token: None,
            allow: Vec::new(),
        }
    }
}

impl ControlConfig {
    /// NS-005: a non-loopback bind without a token and an allowlist is
    /// refused at startup.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(token) = &self.token {
            if token.len() < MIN_TOKEN_LEN {
                return Err(format!(
                    "--control-token must be at least {MIN_TOKEN_LEN} characters"
                ));
            }
        }
        if self.bind.is_loopback() {
            return Ok(());
        }
        if self.token.is_none() || self.allow.is_empty() {
            return Err(format!(
                "refusing to bind the control channel to {}: a non-loopback bind needs --control-token and --control-allow",
                self.bind
            ));
        }
        Ok(())
    }

    /// NS-007: the port the monitor link's handshake names, for a client on
    /// this machine that has no token.
    pub fn announced(&self, bound: u16) -> Option<u16> {
        (self.token.is_none() && self.bind == IpAddr::V4(Ipv4Addr::LOCALHOST)).then_some(bound)
    }

    fn admits(&self, peer: IpAddr) -> bool {
        peer.is_loopback() || self.allow.contains(&peer)
    }
}

/// The simulation loop's end of a running control channel.
pub struct ControlLink {
    pub calls: mpsc::Receiver<Request>,
    /// NS-007: the port to name in the monitor link's handshake.
    pub announce: Option<u16>,
}

/// Serves `listener` on background threads; calls arrive on the link.
pub fn start(listener: TcpListener, config: ControlConfig) -> ControlLink {
    let announce = listener
        .local_addr()
        .ok()
        .and_then(|addr| config.announced(addr.port()));
    let (calls, receiver) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("control-listener".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let Ok(peer) = stream.peer_addr() else {
                    continue;
                };
                if !config.admits(peer.ip()) {
                    continue;
                }
                let config = config.clone();
                let calls = calls.clone();
                let _ = thread::Builder::new()
                    .name("control-client".into())
                    .spawn(move || serve(stream, peer, &config, &calls));
            }
        });
    ControlLink {
        calls: receiver,
        announce,
    }
}

fn serve(
    stream: TcpStream,
    _peer: SocketAddr,
    config: &ControlConfig,
    calls: &mpsc::Sender<Request>,
) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut authenticated = config.token.is_none();
    let mut failures = 0u8;
    loop {
        let mut line = Vec::new();
        match (&mut reader)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if line.len() > MAX_LINE {
            let _ = reply(
                &mut writer,
                Value::Null,
                Err(RpcError::new(-32600, "request line over 64 KiB")),
            );
            return;
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let request: Value = match serde_json::from_slice(&line) {
            Ok(v) => v,
            Err(e) => {
                let _ = reply(
                    &mut writer,
                    Value::Null,
                    Err(RpcError::new(-32700, e.to_string())),
                );
                continue;
            }
        };
        let Some(id) = request.get("id").cloned() else {
            continue; // a notification: no answer
        };
        let result = (|| {
            if request.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
                return Err(RpcError::new(-32600, "jsonrpc must be 2.0"));
            }
            let method = request
                .get("method")
                .and_then(Value::as_str)
                .ok_or_else(|| RpcError::new(-32600, "method is required"))?;
            if method == "authenticate" {
                let given = request
                    .get("params")
                    .and_then(|p| p.get("token"))
                    .and_then(Value::as_str);
                return if config.token.is_none() || given == config.token.as_deref() {
                    authenticated = true;
                    Ok(json!({ "authenticated": true }))
                } else {
                    failures += 1;
                    Err(RpcError::new(-32002, "unauthenticated"))
                };
            }
            if !authenticated {
                return Err(RpcError::new(-32002, "unauthenticated"));
            }
            let call = parse_call(method, request.get("params"))?;
            let (tx, rx) = mpsc::channel();
            calls
                .send(Request { call, reply: tx })
                .map_err(|_| RpcError::new(-32000, "simulator stopped"))?;
            rx.recv_timeout(REPLY_TIMEOUT)
                .map_err(|_| RpcError::new(-32000, "simulator did not answer"))?
        })();
        if reply(&mut writer, id, result).is_err() || failures >= 3 {
            return;
        }
    }
}

fn reply(
    writer: &mut TcpStream,
    id: Value,
    result: Result<Value, RpcError>,
) -> std::io::Result<()> {
    let body = match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(e) => {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": e.code, "message": e.message } })
        }
    };
    let mut line = serde_json::to_vec(&body).unwrap_or_default();
    line.push(b'\n');
    writer.write_all(&line)
}
