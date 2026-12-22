//! AU-036, AU-037: the simulator control client (PRD §3.2, §8.2), for agents.
//!
//! `sim_status` and `sim_fault` go to the control channel (NS-005) of the
//! simulator the running Simulator link capture is connected to. That
//! simulator names its control port in the monitor link's handshake (NS-007),
//! so the same call reaches the in-process demo simulator (DM-001) and a
//! separate `ecu-netsim`, on whatever ports they listen, and never another
//! simulator than the one in the trace. Only the port comes from the
//! handshake; the host is the link's own peer.

use crate::capture::{CaptureState, SourceSpec};
use serde_json::{json, Map, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    sync::{Arc, Mutex},
    time::Duration,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
/// Longer than the simulator's own 2 s answer limit.
const REPLY_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_REPLY: u64 = 1024 * 1024;

/// The fault verbs of SRS_ecu_netsim §7. `verb` is one of these and nothing
/// else, so it cannot name another method of the control channel.
const VERBS: [&str; 14] = [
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

/// Where the connected simulator takes control calls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SimControl {
    /// The link is down (or its handshake has not arrived yet).
    #[default]
    Disconnected,
    /// Connected, but the simulator named no control port.
    Unavailable,
    At(SocketAddr),
}

/// Shared between the Simulator link source, which writes it at every
/// (re)connect, and the capture state, which reads it.
pub type SimControlHandle = Arc<Mutex<SimControl>>;

type RpcError = (i64, String);

fn failed(message: impl Into<String>) -> RpcError {
    (-32000, message.into())
}

/// The control channel of the simulator being captured, or why there is none.
fn control_addr(capture: &CaptureState) -> Result<SocketAddr, RpcError> {
    if !capture.is_running() || !matches!(capture.current_source(), Some(SourceSpec::Sim { .. })) {
        return Err(failed(
            "no simulator is being captured: press Try demo, or capture_start with source {kind:\"sim\", addr:\"127.0.0.1:5560\"}",
        ));
    }
    match capture.sim_control() {
        SimControl::At(addr) => Ok(addr),
        SimControl::Disconnected => Err(failed(
            "the simulator link is not connected (is the simulator running?)",
        )),
        SimControl::Unavailable => Err(failed(
            "this simulator offers no control channel without a token (ecu-netsim before v0.1.81, --control-port off or in use, or --control-token)",
        )),
    }
}

/// One request on a connection of its own.
fn call(addr: SocketAddr, method: &str, params: &Value) -> Result<Value, RpcError> {
    let link = |e: std::io::Error| failed(format!("simulator control channel {addr}: {e}"));
    let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(link)?;
    stream.set_read_timeout(Some(REPLY_TIMEOUT)).map_err(link)?;
    stream
        .set_write_timeout(Some(REPLY_TIMEOUT))
        .map_err(link)?;
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    stream
        .write_all(format!("{request}\n").as_bytes())
        .map_err(link)?;
    let mut line = String::new();
    BufReader::new(stream.take(MAX_REPLY))
        .read_line(&mut line)
        .map_err(link)?;
    let mut reply: Value = serde_json::from_str(&line).map_err(|e| {
        failed(format!(
            "simulator control channel {addr}: bad answer ({e})"
        ))
    })?;
    if let Some(error) = reply.get("error") {
        let message = error["message"].as_str().unwrap_or("refused").to_string();
        // A refused parameter stays a parameter error for our caller.
        let code = if error["code"] == -32602 {
            -32602
        } else {
            -32000
        };
        return Err((code, message));
    }
    Ok(reply["result"].take())
}

/// AU-036: the simulator's scenario, faults, nodes and services.
pub fn status(capture: &CaptureState) -> Result<Value, RpcError> {
    let addr = control_addr(capture)?;
    let none = json!({});
    let scenario = call(addr, "scenario_status", &none)?;
    let mut nodes = call(addr, "nodes_list", &none)?;
    let mut services = call(addr, "services_list", &none)?;
    Ok(json!({
        "control": addr.to_string(),
        "scenario": scenario,
        "nodes": nodes["nodes"].take(),
        "services": services["services"].take(),
    }))
}

/// AU-037: triggers one fault. The answer carries the trace position from
/// just before it, so every consequence is after `trace.afterIdx`.
pub fn fault(capture: &CaptureState, params: Option<Value>) -> Result<Value, RpcError> {
    let (verb, params) = parse_fault(params)?;
    let addr = control_addr(capture)?;
    let before = capture
        .with_frame_ring(crate::dissect::FrameRing::last_position)
        .map_err(failed)?;
    let applied = call(addr, &verb, &params)
        .map_err(|(code, m)| (code, m.replace("duration_ms", "durationMs")))?;
    crate::log::log(
        crate::log::Level::Info,
        "simctl",
        "simulator fault",
        json!({ "control": addr.to_string(), "fault": applied }),
    );
    let trace = before.map(|(idx, t_ns)| {
        json!({
            "afterIdx": idx,
            "tNs": t_ns,
            "utc": capture.axis_zero_ns().map(|zero| crate::rows::utc_string(zero.saturating_add(t_ns))),
        })
    });
    Ok(json!({ "applied": applied, "trace": trace }))
}

/// `{verb, ...}` as the control channel takes it: the verb apart, and
/// `durationMs` (this surface's spelling) as `duration_ms`. The simulator
/// checks everything else and names the field that is wrong.
fn parse_fault(params: Option<Value>) -> Result<(String, Value), RpcError> {
    let invalid = |m: String| (-32602, m);
    let Some(Value::Object(mut params)) = params else {
        return Err(invalid("params must be an object with `verb`".into()));
    };
    let verb = match params.remove("verb") {
        Some(Value::String(verb)) if VERBS.contains(&verb.as_str()) => verb,
        other => {
            return Err(invalid(format!(
                "verb: expected one of {}, got {}",
                VERBS.join(", "),
                other.unwrap_or(Value::Null)
            )))
        }
    };
    if params.contains_key("duration_ms") {
        return Err(invalid(
            "duration_ms: unknown parameter (it is durationMs)".into(),
        ));
    }
    let params: Map<String, Value> = params
        .into_iter()
        .map(|(key, value)| match key.as_str() {
            "durationMs" => ("duration_ms".to_string(), value),
            _ => (key, value),
        })
        .collect();
    Ok((verb, Value::Object(params)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// Answers one control request with `answer` and returns the request.
    fn control(answer: Value) -> (SocketAddr, std::thread::JoinHandle<Value>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(stream.try_clone().unwrap())
                .read_line(&mut line)
                .unwrap();
            writeln!(stream, "{answer}").unwrap();
            serde_json::from_str(&line).unwrap()
        });
        (addr, worker)
    }

    /// AU-037: only fault verbs pass, and `durationMs` reaches the simulator
    /// under its name.
    #[test]
    fn au_037_fault_params() {
        let (verb, params) = parse_fault(Some(
            json!({ "verb": "delay_events", "service": "RadarTargets", "ms": 80, "durationMs": 5000 }),
        ))
        .unwrap();
        assert_eq!(verb, "delay_events");
        assert_eq!(
            params,
            json!({ "service": "RadarTargets", "ms": 80, "duration_ms": 5000 })
        );
        for bad in [
            None,
            Some(json!([])),
            Some(json!({ "service": "RadarTargets" })),
            Some(json!({ "verb": "authenticate", "token": "x" })),
            Some(json!({ "verb": "scenario_status" })),
            Some(json!({ "verb": "delay_events", "duration_ms": 1 })),
        ] {
            let (code, message) = parse_fault(bad.clone()).unwrap_err();
            assert_eq!(code, -32602, "{bad:?}: {message}");
        }
    }

    /// AU-036, AU-037: without a simulator capture both say what to do.
    #[test]
    fn au_036_no_simulator_captured() {
        let capture = CaptureState::default();
        let fault = fault(
            &capture,
            Some(json!({ "verb": "pause_node", "node": "radar" })),
        );
        for result in [status(&capture), fault] {
            let (code, message) = result.unwrap_err();
            assert_eq!(code, -32000);
            assert!(message.contains("Try demo"), "{message}");
        }
    }

    /// AU-037: the simulator's parameter errors stay parameter errors.
    #[test]
    fn au_037_simulator_errors_keep_their_meaning() {
        let (addr, worker) = control(
            json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": -32602, "message": "count: required for drop_events" } }),
        );
        let error = call(addr, "drop_events", &json!({ "service": 4354 })).unwrap_err();
        assert_eq!(error, (-32602, "count: required for drop_events".into()));
        let request = worker.join().unwrap();
        assert_eq!(request["method"], "drop_events");
        assert_eq!(request["params"], json!({ "service": 4354 }));

        let (addr, worker) = control(
            json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": -32002, "message": "unauthenticated" } }),
        );
        assert_eq!(call(addr, "nodes_list", &json!({})).unwrap_err().0, -32000);
        worker.join().unwrap();
    }
}
