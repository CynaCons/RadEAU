use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::env;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

mod subs;

const PROTOCOL_VERSION: &str = "2025-06-18";
const SERVER_NAME: &str = "radeau-mcp";
const DEFAULT_PORT: u16 = 5555;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
const READ_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
struct MethodSpec {
    name: &'static str,
    description: &'static str,
    schema: fn() -> Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToolCallParams {
    name: String,
    #[serde(default)]
    arguments: Option<Value>,
}

#[derive(Debug, Serialize)]
struct JsonRpcError {
    code: i32,
    message: String,
}

/// AU-008: MCP over stdio (initialize, tools/list, tools/call, ping).
pub fn run_stdio() -> io::Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    run(stdin.lock(), &mut stdout)
}

pub fn run<R, W>(reader: R, writer: &mut W) -> io::Result<()>
where
    R: BufRead,
    W: Write,
{
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(response) = handle_line(&line) {
            serde_json::to_writer(&mut *writer, &response)?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
    }
    Ok(())
}

pub fn handle_line(line: &str) -> Option<Value> {
    let value = match serde_json::from_str::<Value>(line) {
        Ok(value) => value,
        Err(error) => {
            return Some(error_response(
                &Value::Null,
                -32700,
                format!("parse error: {error}"),
            ));
        }
    };
    handle_message(&value)
}

pub fn handle_message(value: &Value) -> Option<Value> {
    let id = value.get("id").cloned();
    let Some(method) = value.get("method").and_then(Value::as_str) else {
        return Some(error_response(
            &id.unwrap_or(Value::Null),
            -32600,
            "invalid request: missing method",
        ));
    };

    id.as_ref()?;
    let id = id.unwrap_or(Value::Null);
    match method {
        "initialize" => Some(success_response(&id, &initialize_result())),
        "notifications/initialized" => None,
        "ping" => Some(success_response(&id, &json!({}))),
        "tools/list" => Some(success_response(&id, &json!({ "tools": tools() }))),
        "tools/call" => Some(handle_tools_call(
            &id,
            value.get("params").cloned().unwrap_or_else(|| json!({})),
        )),
        _ => Some(error_response(
            &id,
            -32601,
            format!("unknown method: {method}"),
        )),
    }
}

fn handle_tools_call(id: &Value, params: Value) -> Value {
    let params = match serde_json::from_value::<ToolCallParams>(params) {
        Ok(params) => params,
        Err(error) => {
            return error_response(id, -32602, format!("invalid params: {error}"));
        }
    };
    if !METHODS.iter().any(|method| method.name == params.name) {
        return error_response(
            id,
            -32602,
            format!("invalid params: unknown tool '{}'", params.name),
        );
    }
    let port = automation_port();
    let arguments = params.arguments.unwrap_or_else(|| json!({}));
    // AU-031: subscriptions keep their own connection; signal_poll is local.
    let result = if subs::is_subscription_tool(&params.name) {
        subs::call(&params.name, &arguments, port)
    } else {
        call_automation(&params.name, &arguments, port)
    };
    success_response(id, &tool_result(result))
}

fn initialize_result() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": { "tools": {} },
        "instructions": VIEW_INSTRUCTIONS,
        "serverInfo": {
            "name": SERVER_NAME,
            "version": env!("CARGO_PKG_VERSION")
        }
    })
}

fn tools() -> Vec<Value> {
    METHODS
        .iter()
        .map(|method| {
            let mut schema = (method.schema)();
            if let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) {
                properties.insert("view".into(), view_schema());
            }
            json!({
                "name": method.name,
                "description": method.description,
                "inputSchema": schema
            })
        })
        .collect()
}

/// AU-019: the optional response filter every tool takes (AU-016..AU-018).
/// Kept short because it repeats in all tools; the details are in the
/// server instructions ([`VIEW_INSTRUCTIONS`]).
const VIEW_DESCRIPTION: &str = "Optional filter for large answers, e.g. \
{\"jq\":\"[.rows[]|select(.name|test(\\\"speed\\\";\\\"i\\\"))|{idx,name}]\",\"maxBytes\":20000,\"dump\":true}. \
jq runs by jaq; more examples and limits in the server instructions.";

/// AU-019: sent once in `initialize`, so the per-tool schema stays small.
const VIEW_INSTRUCTIONS: &str = "Every RadEAU tool takes an optional `view` argument so you can keep only what \
you need from a large answer (raw frames, trace rows, catalogs). Without view, answers are unchanged.\n\
view.jq: a jq program run on the tool's normal answer by jaq (a Rust jq). Examples on a trace_query answer \
{total, rows}: pick fields [.rows[] | {idx, tNs, name}]; filter rows [.rows[] | select(.protocol == \"SOME/IP\" and \
.len > 100)]; count by key [.rows[].protocol] | group_by(.) | map({key: .[0], n: length}); regex (grep) \
[.rows[] | select(.name | test(\"speed\"; \"i\")) | .idx]. One output is returned as is; zero or \
several are returned as an array (view.outputs gives the count). jaq differs from jq: no env/$ENV, input/inputs, \
halt, @csv/@tsv, tostream, IN/INDEX, getpath/2; regexes (test, match, capture, sub) have no look-around or \
back-references. An invalid program is refused before the tool runs. A program gets 2 s and 64 MiB of output; \
past that the call fails, and the tool itself has already run.\n\
view.maxBytes: cut the answer to this many bytes of compact JSON, dropping whole trailing elements of the largest \
arrays first; view.cut lists each cut as {path, kept, of}. If nothing fits, result is null.\n\
view.dump: true writes the full unfiltered answer to a JSON file in RadEAU's automation-dumps folder and returns \
view.dumpPath and view.dumpBytes; read it with your own tools. No other path can be chosen; the folder keeps \
1 GiB, oldest first.\n\
The answer's view block always says what you did not see: fullBytes (unfiltered size), returnedBytes, outputs, \
truncated. A tool's own limits still apply: trace_query returns at most 500 rows per call (page with afterIdx), \
and export_jsonl writes a whole ring or file.";

fn view_schema() -> Value {
    json!({
        "type": "object",
        "description": VIEW_DESCRIPTION,
        "properties": {
            "jq": { "type": "string", "maxLength": 16384 },
            "maxBytes": { "type": "integer", "minimum": 1, "maximum": 67_108_864 },
            "dump": { "type": "boolean" }
        },
        "additionalProperties": false
    })
}

/// One automation connection held for the agent's whole session, so the app's
/// Agent chip stays up while an agent is attached (AU-009) and calls skip the
/// connect. A failure on a reused connection (the app restarted, the socket went
/// stale) reconnects once and retries; a failure on a fresh connection does not.
struct Connection {
    stream: TcpStream,
    reader: BufReader<TcpStream>,
    port: u16,
    next_id: u64,
}

static CONNECTION: std::sync::Mutex<Option<Connection>> = std::sync::Mutex::new(None);

fn call_automation(method: &str, params: &Value, port: u16) -> Result<Value, String> {
    let mut slot = CONNECTION
        .lock()
        .map_err(|_| "automation connection poisoned".to_string())?;
    if slot.as_ref().is_some_and(|c| c.port != port) {
        *slot = None;
    }
    let reused = slot.is_some();
    if slot.is_none() {
        *slot = Some(connect(port)?);
    }
    let first = call_on(slot.as_mut().expect("connection set above"), method, params);
    match first {
        Err(CallError::Transport(error)) => {
            *slot = None;
            if !reused {
                return Err(error);
            }
            let mut fresh = connect(port)?;
            let retried = call_on(&mut fresh, method, params);
            if !matches!(retried, Err(CallError::Transport(_))) {
                *slot = Some(fresh);
            }
            retried.map_err(CallError::into_message)
        }
        other => other.map_err(CallError::into_message),
    }
}

enum CallError {
    /// The connection failed; the request may not have been processed.
    Transport(String),
    /// The server answered with a JSON-RPC error.
    Rpc(String),
}

impl CallError {
    fn into_message(self) -> String {
        match self {
            Self::Transport(message) | Self::Rpc(message) => message,
        }
    }
}

fn connect(port: u16) -> Result<Connection, String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(|error| {
        if matches!(
            error.kind(),
            io::ErrorKind::ConnectionRefused | io::ErrorKind::TimedOut | io::ErrorKind::NotFound
        ) {
            not_running_message(port)
        } else {
            format!("failed to connect to RadEAU automation on port {port}: {error}")
        }
    })?;
    stream
        .set_read_timeout(Some(READ_TIMEOUT))
        .map_err(|error| format!("failed to set automation read timeout: {error}"))?;
    stream
        .set_write_timeout(Some(CONNECT_TIMEOUT))
        .map_err(|error| format!("failed to set automation write timeout: {error}"))?;
    let reader = BufReader::new(
        stream
            .try_clone()
            .map_err(|error| format!("failed to clone automation stream: {error}"))?,
    );
    let mut connection = Connection {
        stream,
        reader,
        port,
        next_id: 1,
    };
    if let Ok(token) = env::var("RADEAU_AUTOMATION_TOKEN") {
        if !token.is_empty() {
            call_on(&mut connection, "authenticate", &json!({ "token": token }))
                .map_err(CallError::into_message)?;
        }
    }
    Ok(connection)
}

fn call_on(connection: &mut Connection, method: &str, params: &Value) -> Result<Value, CallError> {
    let id = connection.next_id;
    connection.next_id += 1;
    let response = send_request(
        &mut connection.stream,
        &mut connection.reader,
        &json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
    )
    .map_err(CallError::Transport)?;
    if let Some(message) = rpc_error_message(&response) {
        return Err(CallError::Rpc(message));
    }
    response
        .get("result")
        .cloned()
        .ok_or_else(|| CallError::Rpc("automation response missing result".to_string()))
}

fn send_request(
    stream: &mut TcpStream,
    reader: &mut BufReader<TcpStream>,
    request: &Value,
) -> Result<Value, String> {
    serde_json::to_writer(&mut *stream, &request)
        .map_err(|error| format!("failed to encode automation request: {error}"))?;
    stream
        .write_all(b"\n")
        .map_err(|error| format!("failed to write automation request: {error}"))?;
    stream
        .flush()
        .map_err(|error| format!("failed to flush automation request: {error}"))?;

    loop {
        let mut line = String::new();
        let bytes = reader
            .read_line(&mut line)
            .map_err(|error| format!("failed to read automation response: {error}"))?;
        if bytes == 0 {
            return Err("automation server closed the connection".to_string());
        }
        let message: Value = serde_json::from_str(&line)
            .map_err(|error| format!("failed to decode automation response: {error}"))?;
        // AU-030: a notification is not the answer; skip it.
        if message.get("id").is_none() && message.get("method").is_some() {
            continue;
        }
        return Ok(message);
    }
}

fn rpc_error_message(response: &Value) -> Option<String> {
    response
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

fn tool_result(result: Result<Value, String>) -> Value {
    match result {
        Ok(value) => json!({
            "content": [{
                "type": "text",
                "text": serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string())
            }]
        }),
        Err(message) => json!({
            "content": [{
                "type": "text",
                "text": message
            }],
            "isError": true
        }),
    }
}

fn success_response(id: &Value, result: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn error_response(id: &Value, code: i32, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": JsonRpcError {
            code,
            message: message.into()
        }
    })
}

fn automation_port() -> u16 {
    env::var("RADEAU_AUTOMATION_PORT")
        .ok()
        .and_then(|port| port.parse().ok())
        .unwrap_or(DEFAULT_PORT)
}

fn not_running_message(port: u16) -> String {
    format!("RadEAU is not running — start the app (automation enabled, port {port})")
}

fn empty_object_schema() -> Value {
    json!({
        "type": "object",
        "properties": {},
        "additionalProperties": false
    })
}

fn sd_state_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {"type": "string", "description": "Build the SD state from this whole pcap/pcapng file (gzip allowed) instead of the current session; frame indices then count the file's frames from 0."}
        },
        "additionalProperties": false
    })
}

fn sim_fault_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "verb": {
                "type": "string",
                "enum": ["stop_offer", "resume_offer", "drop_events", "delay_events", "clock_step", "clock_drift", "reboot_node", "pause_node", "resume_node", "link_flap", "can_missing", "can_stuck", "can_cycle", "can_error_burst"]
            },
            "service": {"type": ["string", "integer"], "description": "stop_offer, resume_offer, drop_events, delay_events: service name (RadarTargets), id (4354 or \"0x1102\") or its node's name (radar)."},
            "node": {"type": "string", "enum": ["camera", "radar", "lidar", "dynamics", "fusion"], "description": "clock_step, clock_drift (not fusion, the gPTP grandmaster), reboot_node, pause_node, resume_node."},
            "port": {"type": ["string", "integer"], "description": "link_flap: switch port 1..6 or its name (camera, radar, lidar, dynamics, fusion, tester)."},
            "message": {"type": "string", "description": "can_missing, can_stuck, can_cycle: a CAN message of the simulator's schedule, by its DBC name (VehicleMotion, WheelSpeeds, MotorState, ...)."},
            "channel": {"type": "integer", "minimum": 0, "maximum": 1, "description": "can_error_burst: 0 the classical bus, 1 the CAN FD bus."},
            "count": {"type": "integer", "minimum": 1, "maximum": 1_000_000, "description": "drop_events: how many of the service's next events are lost; can_error_burst: how many error frames (at most 10000)."},
            "ms": {"type": "integer", "minimum": 1, "maximum": 60_000, "description": "delay_events: the delay, up to 10000; link_flap: how long the port is down; can_cycle: the new cycle time."},
            "durationMs": {"type": "integer", "minimum": 1, "maximum": 3_600_000, "description": "delay_events: how long events are delayed; can_missing, can_stuck, can_cycle: how long the fault lasts."},
            "us": {"type": "integer", "minimum": -1_000_000, "maximum": 1_000_000, "description": "clock_step: the jump in microseconds, not 0."},
            "ppm": {"type": "number", "minimum": -500, "maximum": 500, "description": "clock_drift: the clock's frequency error, not 0."}
        },
        "required": ["verb"],
        "additionalProperties": false
    })
}

fn sd_client_set_schema() -> Value {
    let id = json!({"type": ["integer", "string"], "description": "Number or \"0x...\" string"});
    json!({
        "type": "object",
        "properties": {
            "config": {
                "type": "object",
                "properties": {
                    "localIp": {"type": "string", "description": "IPv4 address of this machine on the ECU network; events are sent to it."},
                    "sdPort": {"type": "integer", "minimum": 1, "maximum": 65535, "description": "Default 30490."},
                    "group": {"type": "string", "description": "SD multicast group, default 224.244.224.245; a unicast address sends the finds there."},
                    "subscriptions": {
                        "type": "array",
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": {"type": "string"},
                                "serviceId": id,
                                "instanceId": {"type": ["integer", "string"], "description": "Default 0xFFFF (any offered instance)."},
                                "eventgroupId": id,
                                "majorVersion": {"type": "integer", "minimum": 0, "maximum": 255, "description": "Default 255 (any)."},
                                "ttl": {"type": "integer", "minimum": 1, "maximum": 16_777_215, "description": "Seconds, default 3; 16777215 = no expiry."},
                                "eventPort": {"type": "integer", "minimum": 1, "maximum": 65535, "description": "Local UDP port the events are sent to."},
                                "enabled": {"type": "boolean"}
                            },
                            "required": ["serviceId", "eventgroupId", "eventPort"],
                            "additionalProperties": false
                        }
                    }
                },
                "additionalProperties": false
            }
        },
        "required": ["config"],
        "additionalProperties": false
    })
}

const SET_NAME: &str =
    "Subscription set name: letters, digits, spaces, '-', '_' and '.'; at most 64 characters";

fn sd_client_preset_name_schema() -> Value {
    json!({
        "type": "object",
        "required": ["name"],
        "properties": { "name": { "type": "string", "description": SET_NAME } },
        "additionalProperties": false
    })
}

fn sd_client_preset_save_schema() -> Value {
    json!({
        "type": "object",
        "required": ["name"],
        "properties": {
            "name": { "type": "string", "description": SET_NAME },
            "overwrite": { "type": "boolean", "description": "Replace a set of that name" }
        },
        "additionalProperties": false
    })
}

fn sd_client_preset_import_schema() -> Value {
    json!({
        "type": "object",
        "required": ["path"],
        "properties": {
            "path": { "type": "string", "description": "The subscription set .json file to add (clients on this machine only)" },
            "name": { "type": "string", "description": "Default: the file name without .json" },
            "overwrite": { "type": "boolean", "description": "Replace a set of that name" }
        },
        "additionalProperties": false
    })
}

fn sd_client_preset_export_schema() -> Value {
    json!({
        "type": "object",
        "required": ["path"],
        "properties": {
            "name": { "type": "string", "description": "The set to write; omitted: the working list" },
            "path": { "type": "string", "description": "File to write (replaced); clients on this machine only" }
        },
        "additionalProperties": false
    })
}

fn sd_client_options_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "startWithSession": { "type": "boolean", "description": "Start the client with each live capture session and stop it when that session ends" },
            "defaultPreset": { "type": ["string", "null"], "description": "The saved set loaded into the working list at each start; null for none" }
        },
        "additionalProperties": false
    })
}

fn ptp_state_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {"type": "string", "description": "Build the gPTP model from this whole pcap/pcapng file (gzip allowed) instead of the current session."}
        },
        "additionalProperties": false
    })
}

fn can_state_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {"type": "string", "description": "Report on this whole capture file (pcap, pcapng, ASC, BLF or candump log) instead of the current session."}
        },
        "additionalProperties": false
    })
}

fn capture_start_schema() -> Value {
    json!({
        "type": "object",
        "required": ["source"],
        "properties": {
            "source": source_spec_schema()
        },
        "additionalProperties": false
    })
}

fn source_spec_schema() -> Value {
    json!({
        "oneOf": [
            {
                "type": "object",
                "required": ["kind"],
                "properties": { "kind": { "const": "virtual" } },
                "additionalProperties": false
            },
            {
                "type": "object",
                "required": ["kind", "addr"],
                "properties": {
                    "kind": { "const": "sim" },
                    "addr": { "type": "string" }
                },
                "additionalProperties": false
            },
            {
                "type": "object",
                "required": ["kind", "path", "pace"],
                "properties": {
                    "kind": { "const": "pcap" },
                    "path": { "type": "string" },
                    "pace": { "enum": ["realtime", "fast"] }
                },
                "additionalProperties": false
            },
            {
                "type": "object",
                "required": ["kind", "addr"],
                "properties": {
                    "kind": { "const": "pcapStream" },
                    "addr": { "type": "string" }
                },
                "additionalProperties": false
            },
            {
                "type": "object",
                "required": ["kind", "interfaceId"],
                "properties": {
                    "kind": { "const": "live" },
                    "interfaceId": { "type": "string" },
                    "filter": { "type": "string" }
                },
                "additionalProperties": false
            },
            // CN-043, CN-044, CN-048: CAN interfaces and adapter channels, listened to only.
            {
                "type": "object",
                "required": ["kind", "channels"],
                "properties": {
                    "kind": { "const": "can" },
                    "channels": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "required": ["id"],
                            "properties": {
                                "driver": { "enum": ["socketcan", "kvaser"] },
                                "id": { "type": "string", "description": "interface or adapter channel from capture_list_sources canInterfaces, e.g. can0" },
                                "bitrate": { "type": "integer", "description": "adapter channels only (kvaser): nominal bit rate, default 500000" },
                                "dataBitrate": { "type": "integer", "description": "adapter channels only: CAN FD data rate; leave out for classic CAN" },
                                "name": { "type": "string", "description": "channel name in the Trace and recordings; default is the interface name" }
                            },
                            "additionalProperties": false
                        }
                    }
                },
                "additionalProperties": false
            },
            // AU-015: remote capture through radeau-relay.
            {
                "type": "object",
                "required": ["kind", "address", "interface"],
                "properties": {
                    "kind": { "const": "remote" },
                    "address": { "type": "string", "description": "radeau-relay host:port, usually an SSH tunnel such as 127.0.0.1:47800" },
                    "interface": { "type": "string", "description": "interface on the relay host" },
                    "filter": { "type": "string", "description": "BPF filter applied by the relay's capture" },
                    "rules": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "reduction rules applied on the relay before sending, first match wins: \"drop <terms>\", \"headers <terms>\" (cut to Ethernet/VLAN/IP/UDP-TCP/SOME-IP or AVTP headers), \"keep N <terms>\"; terms: udp, tcp, proto N, avtp, ether N, vlan N, host|src|dst ADDR[/len], port|sport|dport N, greater N. Cut frames keep their length on the wire."
                    }
                },
                "additionalProperties": false
            },
            {
                "type": "object",
                "required": ["kind", "profile"],
                "properties": {
                    "kind": { "const": "devgen" },
                    "profile": { "enum": ["idle", "normal", "stress", "burst"] }
                },
                "additionalProperties": false
            }
        ]
    })
}

fn export_jsonl_schema() -> Value {
    json!({
        "type": "object",
        "required": ["path", "from"],
        "properties": {
            "path": { "type": "string" },
            "from": {
                "oneOf": [
                    {
                        "type": "object",
                        "required": ["kind"],
                        "properties": { "kind": { "const": "ring" } },
                        "additionalProperties": false
                    },
                    {
                        "type": "object",
                        "required": ["kind", "path"],
                        "properties": {
                            "kind": { "const": "file" },
                            "path": { "type": "string" }
                        },
                        "additionalProperties": false
                    }
                ]
            }
        },
        "additionalProperties": false
    })
}

fn replay_open_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "Absolute path of a .pcap or .pcapng file" },
            "set": { "type": "boolean", "description": "For a part of a rotated RadEAU recording (radeau-<start>.pcapng, -001, -002 ...): true (default) opens the whole set as one file, false opens this part alone" }
        },
        "required": ["path"],
        "additionalProperties": false
    })
}

fn replay_seek_schema() -> Value {
    object_schema(&[(
        "tNs",
        json!({ "type": "integer", "minimum": 0, "description": "Nanoseconds from the file's first frame" }),
    )])
}

fn replay_set_speed_schema() -> Value {
    object_schema(&[(
        "speed",
        json!({
            "type": ["number", "null"],
            "enum": [0.1, 0.25, 0.5, 1, 2, 5, 10, null],
            "description": "Multiple of real time; null = as fast as possible. Accepted between replay_open and the first replay_play: the replay then starts at that speed"
        }),
    )])
}

fn trace_query_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "protocols": {
                "type": "array",
                "items": { "type": "string" }
            },
            "nameContains": { "type": "string" },
            "key": { "type": "string" },
            "dir": { "enum": ["rx", "tx", "unknown"] },
            "fromNs": { "type": "integer", "minimum": 0, "description": "Session-relative ns, inclusive" },
            "toNs": { "type": "integer", "minimum": 0, "description": "Session-relative ns, inclusive" },
            "afterIdx": { "type": "integer", "minimum": 0, "description": "Return frames after this idx (the previous page's nextIdx)" },
            "limit": { "type": "integer", "minimum": 1, "maximum": 500 },
            "from": trace_from_schema(),
            "filter": { "type": "string", "description": "TR-027 display filter expression, as typed in the Trace filter bar, e.g. someip.service == 0x1234 && dir == rx, ip.src == 10.42.0.0/24 || doip && uds.sid == 0x22, name contains \"speed\"" }
        },
        "additionalProperties": false
    })
}

/// AU-029: read the ring (default) or a capture file.
fn trace_from_schema() -> Value {
    json!({
        "description": "Where to read: the frame ring (default) or a whole pcap/pcapng/.gz file, frames numbered from 1 as in Wireshark (no replay needed)",
        "oneOf": [
            {
                "type": "object",
                "required": ["kind"],
                "properties": { "kind": { "const": "ring" } },
                "additionalProperties": false
            },
            {
                "type": "object",
                "required": ["kind", "path"],
                "properties": { "kind": { "const": "file" }, "path": { "type": "string" } },
                "additionalProperties": false
            }
        ]
    })
}

fn recording_start_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "Write the recording to exactly this .pcapng file" }
        },
        "additionalProperties": false
    })
}

fn message_stats_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "protocols": {
                "type": "array",
                "items": { "type": "string" }
            },
            "nameContains": { "type": "string" },
            "key": { "type": "string", "description": "Exact row key, as in trace_query" },
            "dir": { "enum": ["rx", "tx", "unknown"] },
            "minCount": { "type": "integer", "minimum": 0 },
            "limit": { "type": "integer", "minimum": 1, "maximum": 5000 }
        },
        "additionalProperties": false
    })
}

fn trace_frame_schema() -> Value {
    json!({
        "type": "object",
        "required": ["idx"],
        "properties": {
            "idx": { "type": "integer", "minimum": 0, "description": "Frame index from trace_query (the frame number from 1 with from.kind = file)" },
            "from": trace_from_schema()
        },
        "additionalProperties": false
    })
}

fn analysis_from_schema() -> Value {
    json!({
        "oneOf": [
            {
                "type": "object",
                "required": ["kind"],
                "properties": { "kind": { "const": "ring" } },
                "additionalProperties": false
            },
            {
                "type": "object",
                "required": ["kind", "path"],
                "properties": {
                    "kind": { "const": "file" },
                    "path": { "type": "string" }
                },
                "additionalProperties": false
            }
        ]
    })
}

fn catalog_import_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "An ARXML file (adaptive communication extract or classic System Description) on the app's machine" },
            "text": { "type": "string", "description": "The ARXML itself (requests are capped at 1 MiB; use path for larger files)" },
            "paths": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Several ARXML files of one delivery, imported as one description; instead of path" }
        },
        "additionalProperties": false
    })
}

fn signal_samples_schema() -> Value {
    json!({
        "type": "object",
        "required": ["keys"],
        "properties": {
            "keys": {
                "type": "array",
                "minItems": 1,
                "maxItems": 64,
                "items": {
                    "type": "object",
                    "required": ["service", "event", "signal"],
                    "properties": {
                        "service": { "type": "integer", "minimum": 0, "maximum": 131_071 },
                        "event": { "type": "integer", "minimum": 0, "maximum": 4_294_967_295_u32 },
                        "signal": { "type": "string", "description": "Signal name as catalog_signals lists it" }
                    }
                }
            },
            "after": { "type": ["integer", "null"], "description": "`next` of the previous answer; omit to start at the first frame" },
            "generation": { "type": ["integer", "null"], "description": "`generation` of the previous answer" }
        }
    })
}

/// AU-030, AU-031: subscribe to catalog signals by path or ids.
fn signal_subscribe_schema() -> Value {
    json!({
        "type": "object",
        "required": ["signals"],
        "properties": {
            "signals": {
                "type": "array",
                "minItems": 1,
                "maxItems": 64,
                "items": plot_signal_ref_schema()
            },
            "minIntervalMs": {
                "type": "integer",
                "minimum": 10,
                "maximum": 60000,
                "description": "Shortest time between two updates of this subscription (default 100, floor 10)"
            }
        },
        "additionalProperties": false
    })
}

fn signal_unsubscribe_schema() -> Value {
    object_schema(&[(
        "sub",
        json!({ "type": "integer", "minimum": 1, "description": "The id signal_subscribe returned" }),
    )])
}

fn signal_poll_schema() -> Value {
    json!({
        "type": "object",
        "required": ["sub"],
        "properties": {
            "sub": { "type": "integer", "minimum": 1, "description": "The id signal_subscribe returned" },
            "waitMs": {
                "type": "integer",
                "minimum": 0,
                "maximum": subs::MAX_WAIT_MS,
                "description": "Wait up to this long for the first update when none is pending (default 0)"
            }
        },
        "additionalProperties": false
    })
}

/// AU-032: the script runner.
fn script_run_schema() -> Value {
    json!({
        "type": "object",
        "required": ["path"],
        "properties": {
            "path": { "type": "string", "description": "Absolute path of a Python script on the machine running RadEAU" },
            "args": { "type": "array", "maxItems": 32, "items": { "type": "string" }, "description": "Command-line arguments (no shell)" }
        },
        "additionalProperties": false
    })
}

fn script_status_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": { "type": "integer", "minimum": 1, "description": "A script id; omit to list the scripts" },
            "afterLine": { "type": "integer", "minimum": 0, "description": "Only lines numbered above this (nextLine - 1 of the previous answer)" }
        },
        "additionalProperties": false
    })
}

fn script_stop_schema() -> Value {
    object_schema(&[(
        "id",
        json!({ "type": "integer", "minimum": 1, "description": "The id script_run returned" }),
    )])
}

/// AU-026: a signal named by `Service.Event.Signal` or by its ids.
fn plot_signal_ref_schema() -> Value {
    json!({
        "oneOf": [
            { "type": "string", "description": "Service.Event.Signal as catalog_signals lists it (case-insensitive), e.g. \"VehicleDynamics.DynamicsState.VehicleSpeed\"" },
            {
                "type": "object",
                "required": ["service", "event", "signal"],
                "properties": {
                    "service": { "type": "integer", "minimum": 0, "maximum": 131_071 },
                    "event": { "type": "integer", "minimum": 0, "maximum": 4_294_967_295_u32 },
                    "signal": { "type": "string", "description": "Signal name as catalog_signals lists it" },
                    "visible": { "type": "boolean", "description": "false plots the signal hidden (its eye off); default true" }
                }
            },
            {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Service.Event.Signal" },
                    "visible": { "type": "boolean" }
                },
                "additionalProperties": false
            }
        ]
    })
}

fn plot_set_schema() -> Value {
    json!({
        "type": "object",
        "required": ["panes"],
        "properties": {
            "panes": {
                "type": "array",
                "minItems": 1,
                "maxItems": 2,
                "description": "One list of signals per graph pane, top first: one list = one pane, two = split view. Replaces everything plotted; [[]] clears the graph. At most 64 signals in all.",
                "items": { "type": "array", "items": plot_signal_ref_schema() }
            }
        },
        "additionalProperties": false
    })
}

fn plot_add_schema() -> Value {
    json!({
        "type": "object",
        "required": ["signals"],
        "properties": {
            "signals": { "type": "array", "minItems": 1, "items": plot_signal_ref_schema() },
            "pane": { "type": "integer", "enum": [1, 2], "description": "Graph pane, default 1; 2 splits the view. A signal plotted in the other pane moves here." }
        },
        "additionalProperties": false
    })
}

fn plot_export_csv_schema() -> Value {
    json!({
        "type": "object",
        "required": ["path"],
        "properties": {
            "pane": { "type": "integer", "enum": [1, 2], "description": "Graph pane, default 1; 2 only when the view is split." },
            "path": { "type": "string", "description": "Absolute path of the CSV file to write (overwritten)." }
        },
        "additionalProperties": false
    })
}

fn plot_remove_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "signals": { "type": "array", "items": plot_signal_ref_schema() },
            "all": { "type": "boolean", "description": "Remove every plotted signal; the panes stay" }
        },
        "additionalProperties": false
    })
}

fn catalog_signals_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "serviceId": { "type": "integer", "minimum": 0, "maximum": 131_071 },
            "eventId": { "type": "integer", "minimum": 0, "maximum": 4_294_967_295_u32 },
            "name": { "type": "string", "description": "Case-insensitive substring of Service.Event.Signal" },
            "limit": { "type": "integer", "minimum": 1, "maximum": 20000, "description": "Maximum signals returned (default 500)" }
        },
        "additionalProperties": false
    })
}

fn diag_db_import_schema() -> Value {
    json!({
        "type": "object",
        "required": ["path"],
        "properties": {
            "path": { "type": "string", "description": "A diagnostic database on the app's machine: ODX-D as .pdx (zip) or bare .odx-d (ODX 2.2 or 2.0.1), or a classic AUTOSAR Diagnostic Extract (.arxml)" }
        },
        "additionalProperties": false
    })
}

fn diag_services_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "ecu": { "type": "string", "description": "ECU id from diag_db_status (an ODX ECU variant, a base variant, or the DEXT ECU); all ECUs when omitted" },
            "query": { "type": "string", "description": "Words that must all appear (case-insensitive) in the service's name, long name, description or DID/RID hex, e.g. \"read VIN\" or \"f190\"" },
            "sid": { "description": "UDS service id, as a number or a hex string such as \"0x22\"", "oneOf": [{ "type": "integer", "minimum": 0, "maximum": 255 }, { "type": "string" }] },
            "limit": { "type": "integer", "minimum": 1, "maximum": 2000, "description": "Maximum services returned (default 50)" }
        },
        "additionalProperties": false
    })
}

fn diag_service_schema() -> Value {
    json!({
        "type": "object",
        "required": ["name"],
        "properties": {
            "ecu": { "type": "string", "description": "ECU id; needed when the service exists in several ECUs" },
            "name": { "type": "string", "description": "Service short name (or long name), case-insensitive, as diag_services lists it" }
        },
        "additionalProperties": false
    })
}

fn restbus_load_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "A rest-bus JSON config file on the app's machine" },
            "text": { "type": "string", "description": "The rest-bus JSON config itself" },
            "example": { "type": "boolean", "description": "true loads the bundled example rest-bus" }
        },
        "additionalProperties": false
    })
}

fn restbus_start_schema() -> Value {
    json!({
        "type": "object",
        "required": ["target"],
        "properties": {
            "target": {
                "oneOf": [
                    {
                        "type": "object",
                        "required": ["kind"],
                        "properties": { "kind": { "const": "virtual" } },
                        "additionalProperties": false
                    },
                    {
                        "type": "object",
                        "required": ["kind", "interfaceId"],
                        "properties": {
                            "kind": { "const": "interface" },
                            "interfaceId": { "type": "string" }
                        },
                        "additionalProperties": false
                    },
                    {
                        "type": "object",
                        "required": ["kind", "address"],
                        "properties": {
                            "kind": { "const": "remote" },
                            "address": { "type": "string", "description": "host:port of a radeau-relay, usually the local end of an SSH tunnel (127.0.0.1:47800)" }
                        },
                        "additionalProperties": false
                    }
                ]
            }
        },
        "additionalProperties": false
    })
}

fn restbus_update_schema() -> Value {
    json!({
        "type": "object",
        "required": ["name"],
        "properties": {
            "name": { "type": "string" },
            "enabled": { "type": "boolean" },
            "cycleMs": { "type": "number", "minimum": 0 },
            "payload": { "type": "string", "description": "Hex bytes, e.g. \"01 02 0A\"" },
            "pdu": { "type": "integer", "minimum": 0, "description": "PDU index inside a pduContainer message" }
        },
        "additionalProperties": false
    })
}

fn restbus_send_schema() -> Value {
    json!({
        "type": "object",
        "required": ["name"],
        "properties": { "name": { "type": "string" } },
        "additionalProperties": false
    })
}

fn restbus_catalog_add_schema() -> Value {
    let id_or_name =
        json!({ "oneOf": [ { "type": "integer", "minimum": 0 }, { "type": "string" } ] });
    json!({
        "type": "object",
        "required": ["service", "event"],
        "properties": {
            "service": id_or_name.clone(),
            "event": id_or_name,
            "name": { "type": "string", "description": "Message name; default <Service>.<Event>" },
            "node": { "type": "string", "description": "Sender node of the loaded config; default its first node with an IP" },
            "cycleMs": { "type": "number", "minimum": 0, "description": "Default 100; 0 = on demand" },
            "dst": {
                "type": "object",
                "properties": {
                    "ip": { "type": "string", "description": "Default 239.192.0.1" },
                    "port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "Default 30501" },
                    "mac": { "type": "string", "description": "Required for a unicast IP (no ARP)" }
                },
                "additionalProperties": false
            },
            "srcPort": { "type": "integer", "minimum": 1, "maximum": 65535 },
            "enabled": { "type": "boolean" },
            "sender": {
                "type": "object",
                "description": "Sending station: the node with this IP, else a new node (takes precedence over node)",
                "required": ["mac", "ip"],
                "properties": {
                    "mac": { "type": "string" },
                    "ip": { "type": "string" },
                    "name": { "type": "string", "description": "Name of a new node; default Node_<ip>" }
                },
                "additionalProperties": false
            }
        },
        "additionalProperties": false
    })
}

fn restbus_preset_schema() -> Value {
    json!({
        "type": "object",
        "required": ["name"],
        "properties": {
            "name": { "type": "string", "description": "Letters, digits, spaces, '-', '_' and '.'; at most 64 characters" },
            "overwrite": { "type": "boolean", "description": "restbus_preset_save: replace a preset of that name" }
        },
        "additionalProperties": false
    })
}

fn restbus_export_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "Write the config to this file instead of returning its text; the file is replaced" }
        },
        "additionalProperties": false
    })
}

fn restbus_preset_import_schema() -> Value {
    json!({
        "type": "object",
        "required": ["path"],
        "properties": {
            "path": { "type": "string", "description": "The rest-bus config .json file to add" },
            "name": { "type": "string", "description": "Preset name (letters, digits, spaces, '-', '_' and '.'; at most 64 characters); default: the file name without .json" },
            "overwrite": { "type": "boolean", "description": "Replace a preset of that name" }
        },
        "additionalProperties": false
    })
}

fn addr_schema(desc: &str) -> Value {
    json!({ "type": ["string", "integer"], "description": desc })
}

fn conn_schema() -> Value {
    json!({ "type": "string", "description": "Connection name; default \"default\"" })
}

fn doip_discover_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "address": { "type": "string", "description": "ip[:port] to ask; default broadcast 255.255.255.255:13400" },
            "localIp": { "type": "string", "description": "Send from this local address (bench laptops have several NICs)" },
            "timeoutMs": { "type": "integer", "minimum": 50, "maximum": 10000, "description": "Collect announcements this long; default 2000" }
        },
        "additionalProperties": false
    })
}

fn doip_connect_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "conn": conn_schema(),
            "entity": { "type": ["string", "object"], "description": "DoIP entity (ECU or edge node): \"ip[:port]\" or {ip, port}; port default 13400. Omit everything but conn to reconnect with the saved config" },
            "localIp": { "type": "string", "description": "Bind to this local address" },
            "protocolVersion": { "type": "integer", "enum": [2, 3], "description": "Default 3 (ISO 13400-2:2019)" },
            "testerAddress": addr_schema("Tester logical address, default 0x0E80"),
            "targets": {
                "type": "array",
                "minItems": 1,
                "description": "ECUs to talk to; the first is the default target",
                "items": {
                    "type": "object",
                    "required": ["address"],
                    "properties": {
                        "name": { "type": "string" },
                        "address": addr_schema("Logical address, e.g. \"0x1001\""),
                        "p2Ms": { "type": "integer", "description": "Default 1000" },
                        "p2StarMs": { "type": "integer", "description": "Default 5200" }
                    },
                    "additionalProperties": false
                }
            },
            "functionalAddress": addr_schema("Default 0xE400"),
            "activationType": { "type": "integer", "minimum": 0, "maximum": 255, "description": "0x00 default, 0x01 WWH-OBD, 0xE0 central security" },
            "oemData": { "type": "string", "description": "4 bytes of hex sent with routing activation" },
            "timings": {
                "type": "object",
                "properties": {
                    "connectMs": { "type": "integer", "description": "TCP connect, default 2000" },
                    "routingResponseMs": { "type": "integer", "description": "Wait for the routing activation response, default 3000" },
                    "routingRetryMs": { "type": "integer", "description": "Keep retrying 0x01/0x03 refusals this long, default 10000" },
                    "ackMs": { "type": "integer", "description": "Wait for the diagnostic ack; missing = connection lost; default 2000" },
                    "p2Ms": { "type": "integer" },
                    "p2StarMs": { "type": "integer" },
                    "retryMs": { "type": "integer", "description": "Retry interval, default 200" },
                    "giveUpMs": { "type": "integer", "description": "Reconnect gives up after this, default 60000" }
                },
                "additionalProperties": false
            },
            "maxMessageBytes": { "type": "integer", "description": "Largest UDS message, default 65536" },
            "reconnect": { "type": "boolean", "description": "Reconnect after a loss, default true" },
            "silent": { "type": "boolean", "description": "Write nothing on our own initiative, default false" }
        },
        "additionalProperties": false
    })
}

fn doip_conn_only_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "conn": conn_schema() },
        "additionalProperties": false
    })
}

fn doip_events_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "conn": conn_schema(),
            "afterSeq": { "type": "integer", "description": "Only entries after this seq (use the last answer's nextSeq)" },
            "kinds": { "type": "array", "items": { "type": "string", "enum": ["tx", "rx", "connection", "connectionLost", "idleClosedByEntity", "request", "unsolicited", "violation", "p2Exceeded", "testerPresent", "testerPresentAnswer", "writeDropped", "silent", "sessionLost", "recoveryArmed", "recoveryDisarmed", "recovery", "probe", "probeRefused"] } },
            "limit": { "type": "integer", "minimum": 1, "maximum": 2000, "description": "Default 200" }
        },
        "additionalProperties": false
    })
}

fn uds_request_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "conn": conn_schema(),
            "hex": { "type": "string", "description": "UDS request in hex, e.g. \"22 F1 90\" (spaces, 0x and : ignored)" },
            "hexFile": { "type": "string", "description": "Read the request from a file instead (hex text, or raw bytes for a .bin file), e.g. a 0x29 certificate" },
            "target": { "type": ["string", "integer"], "description": "Target name or logical address; default the first target" },
            "addressing": { "type": "string", "enum": ["physical", "functional"], "description": "Default physical; functional goes to functionalAddress and collects every answer for P2" },
            "p2Ms": { "type": "integer" },
            "p2StarMs": { "type": "integer" },
            "giveUpMs": { "type": "integer", "description": "End with outcome timeout if no final answer by then; default none (late answers are measured)" },
            "wait": { "type": "boolean", "description": "Default true: wait for the end, at most waitMs" },
            "waitMs": { "type": "integer", "minimum": 0, "maximum": 20000, "description": "Default 20000; still pending then = state pending + id for uds_result" }
        },
        "additionalProperties": false
    })
}

fn uds_result_schema() -> Value {
    json!({
        "type": "object",
        "required": ["id"],
        "properties": {
            "id": { "type": "integer" },
            "waitMs": { "type": "integer", "minimum": 0, "maximum": 25000, "description": "Long-poll until the request ends, at most this; default 0" }
        },
        "additionalProperties": false
    })
}

fn doip_tester_present_schema() -> Value {
    json!({
        "type": "object",
        "required": ["enabled"],
        "properties": {
            "conn": conn_schema(),
            "enabled": { "type": "boolean", "description": "false returns only after the tester loop dropped the schedule: no TesterPresent leaves after the reply" },
            "periodMs": { "type": "integer", "minimum": 100, "maximum": 4000, "description": "Default 2000" },
            "addressing": { "type": "string", "enum": ["functional", "physical"], "description": "Default functional: fixed cadence to functionalAddress, holds every ECU's session. Physical: to one target, only after periodMs without a request to it" },
            "target": { "type": ["string", "integer"], "description": "Physical target name or address; default the first target" },
            "suppressResponse": { "type": "boolean", "description": "Default true (3E 80); false sends 3E 00 and counts the answers" }
        },
        "additionalProperties": false
    })
}

fn doip_silent_schema() -> Value {
    json!({
        "type": "object",
        "required": ["silent"],
        "properties": {
            "conn": conn_schema(),
            "silent": { "type": "boolean", "description": "true: TesterPresent off, no reconnect, no recovery probe; only alive-check answers and explicit requests are written" }
        },
        "additionalProperties": false
    })
}

fn doip_recovery_arm_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "conn": conn_schema(),
            "target": { "type": ["string", "integer"], "description": "Target name or address; default the first target" },
            "probe": { "type": "string", "description": "Probe request in hex; default \"3E 00\". Sent one at a time every retryMs until the first positive answer" }
        },
        "additionalProperties": false
    })
}

fn doip_trace_history_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "from": {
                "description": "Default: the recording opened for replay (or replaying) when there is one, else the capture's frame ring",
                "oneOf": [
                    { "type": "object", "properties": { "kind": { "const": "ring" } }, "required": ["kind"], "additionalProperties": false },
                    { "type": "object", "properties": { "kind": { "const": "file" }, "path": { "type": "string", "description": "pcap or pcapng file, read whole without playing it" } }, "required": ["kind", "path"], "additionalProperties": false }
                ]
            },
            "ecu": { "type": ["string", "integer"], "description": "ECU logical address (target or responder), e.g. \"0x1001\"" },
            "tester": { "type": ["string", "integer"], "description": "Tester logical address" },
            "sid": { "type": ["string", "integer"], "description": "Request service ID, e.g. \"0x22\"" },
            "outcome": { "type": "string", "description": "One or more of positive, negative, pending, noResponse, superseded, nack, suppressed, open (comma separated)" },
            "text": { "type": "string", "description": "Words that must all appear in the request hex, service name, NRC name, connection or event text" },
            "events": { "type": "boolean", "description": "Include connection events (routing activation, alive check, entity status, announcements, TCP open/close); default false" },
            "afterSeq": { "type": "integer", "description": "Only rows after this seq (use the last answer's nextSeq)" },
            "changedSince": { "type": "integer", "description": "Only rows new or changed since this rev (the last answer's rev)" },
            "limit": { "type": "integer", "minimum": 1, "maximum": 20000, "description": "Default 500" },
            "wait": { "type": "boolean", "description": "File source: wait (at most 20 s) until the file is read whole" },
            "brief": { "type": "boolean", "description": "Leave out each row's messages" }
        },
        "additionalProperties": false
    })
}

fn uds_cancel_schema() -> Value {
    json!({
        "type": "object",
        "required": ["id"],
        "properties": { "id": { "type": "integer" } },
        "additionalProperties": false
    })
}

fn restbus_signals_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "name": { "type": "string", "description": "One message; omit for every message with signals" } },
        "additionalProperties": false
    })
}

fn restbus_set_signal_schema() -> Value {
    json!({
        "type": "object",
        "required": ["name", "signal", "value"],
        "properties": {
            "name": { "type": "string", "description": "Message name" },
            "signal": { "type": "string" },
            "value": {
                "oneOf": [ { "type": "number" }, { "type": "string" } ],
                "description": "Physical value, or a value-table label such as \"Drive\""
            },
            "pdu": { "type": "integer", "minimum": 0, "description": "PDU index inside a pduContainer message" }
        },
        "additionalProperties": false
    })
}

fn trace_analyze_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "from": analysis_from_schema(),
            "sections": {
                "type": "object",
                "properties": {
                    "overview": { "type": "boolean" },
                    "someip": { "type": "boolean" },
                    "sd": { "type": "boolean" },
                    "ptp": { "type": "boolean" },
                    "bursts": { "type": "boolean" }
                },
                "additionalProperties": false
            }
        },
        "additionalProperties": false
    })
}

fn service_summary_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "from": analysis_from_schema(),
            "service": { "type": "integer", "minimum": 0, "maximum": 65535 }
        },
        "additionalProperties": false
    })
}

fn timing_report_schema() -> Value {
    json!({
        "type": "object",
        "required": ["service", "method"],
        "properties": {
            "from": analysis_from_schema(),
            "service": { "type": "integer", "minimum": 0, "maximum": 65535 },
            "method": { "type": "integer", "minimum": 0, "maximum": 65535 }
        },
        "additionalProperties": false
    })
}

fn object_schema(required_properties: &[(&str, Value)]) -> Value {
    let properties = required_properties
        .iter()
        .map(|(name, schema)| ((*name).to_string(), schema.clone()))
        .collect::<serde_json::Map<String, Value>>();
    let required = required_properties
        .iter()
        .map(|(name, _)| Value::String((*name).to_string()))
        .collect::<Vec<_>>();
    json!({
        "type": "object",
        "required": required,
        "properties": properties,
        "additionalProperties": false
    })
}

const METHODS: &[MethodSpec] = &[
    MethodSpec {
        name: "capture_list_sources",
        description: "List what RadEAU can capture from: the source kinds this build supports the live network interfaces (id, name, description, addresses) and, on Linux, the CAN interfaces (canInterfaces: id, up, fd, bit rates). Call this before capture_start with kind \"live\" or \"can\".",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "capture_start",
        description: "Start a capture session from one source; only one session runs at a time (stop the current one first). Kinds: \"sim\" (the ECU network simulator, addr \"127.0.0.1:5560\"), \"pcap\" (replay a .pcap/.pcapng file; pace \"realtime\" or \"fast\" — prefer replay_open + replay_play for transport control), \"pcapStream\" (pcap records over TCP, addr host:port), \"live\" (a NIC from capture_list_sources, optional BPF filter), \"can\" (Linux: one or more SocketCAN interfaces, classical and FD; RadEAU only listens and never changes an interface; a lost channel shows in capture_status under link), \"remote\" (capture on a radeau-relay host's interface, with rules that drop or cut streams on the relay before they cross a slow link; capture_status then carries the relay's counters under stats.remote, with lost packets), \"devgen\" (synthetic traffic, development builds only). Frames then appear in the trace (trace_query) and in the UI.",
        schema: capture_start_schema,
    },
    MethodSpec {
        name: "capture_stop",
        description: "Stop the running capture or replay session. The trace and the frame ring stay inspectable afterwards; an active recording is closed.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "capture_status",
        description: "Whether a session is running, its source, session info (epoch, timestamp source) and live counters (received, emitted, drops, malformed, per-class counts, recording counters; for a remote capture, stats.remote holds the relay's counters: captured, forwarded, droppedByRule, cut, queueDropped, kernelDropped, ifDropped, linkBytes, per-rule counts).",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "recording_start",
        description: "Start recording frames to a pcapng file in the recordings directory, or to exactly `path` when given (parent folders are created; refused if the file exists or a recording is open; such a file is never rotated). If a session is running the file opens now; otherwise it opens when the next session starts. Returns the recording state (path, frames, bytes, dropped, nextPath while a path waits for the session).",
        schema: recording_start_schema,
    },
    MethodSpec {
        name: "recording_stop",
        description: "Stop recording: closes the current pcapng file (the session keeps running). Returns the recording state.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "recording_status",
        description: "The current recording state: armed, active, file path, frames, bytes, dropped frames, rotation size, files written, last error.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "recording_list",
        description: "List the recordings in the recordings directory, newest first: path, size in bytes, frame count, start time. Use a path with replay_open or export_jsonl.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "export_jsonl",
        description: "Write frames as decoded JSONL (one JSON object per line: idx, tNs, direction, length, protocol, name, type, key, every protocol layer with its fields, payload hex, decoded signals when a catalog is loaded) to `path`, from the in-memory ring ({\"kind\":\"ring\"}) or from a recording file ({\"kind\":\"file\",\"path\":...}). Use it to analyse a whole trace offline with your own tools.",
        schema: export_jsonl_schema,
    },
    MethodSpec {
        name: "replay_open",
        description: "Open a capture file for replay: RadEAU's own recordings and Wireshark files (.pcap, .pcapng, .cap, gzip-compressed .gz; link types Ethernet, Linux cooked SLL/SLL2, raw IP, loopback and SocketCAN (CAN and CAN FD, one channel per interface); several sections and interfaces). CAN logs (Vector .asc and .blf, candump -L .log) open the same way, recognised by content; summary.log then names the format, counts what was not a CAN frame and, for a damaged file, says where reading stopped. Prepares a seek index and returns its metadata (frames, first/last timestamp, duration in ns, interfaces, section comment) and `summary`, like capinfos: format, compressed, sections, links (interface name, linkType, linkName, read), skipped frames by reason (interfaces of link types not read), oversizeCut, comments. A part of a rotated recording opens its whole set as one file (frame numbers and times run on; `set` lists the parts with their first frame and frame count, and `gaps` names a missing, unreadable or foreign part where the set stops); pass set:false to open one part alone. It becomes the session source at 1x speed; call replay_play to start, or read it whole without playing through trace_query/trace_frame with from {kind:\"file\", path} and signal_samples.",
        schema: replay_open_schema,
    },
    MethodSpec {
        name: "replay_play",
        description: "Play the opened replay: starts the replay session if none is running, otherwise resumes from a pause. Returns the replay position.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "replay_pause",
        description: "Pause the replay; the position holds until replay_play, replay_step or replay_seek. Returns the replay position.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "replay_step",
        description: "Advance exactly one frame while paused. Returns the replay position.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "replay_seek",
        description: "Jump to a time in the replay: tNs is nanoseconds from the file's first frame (0 = start, replay_open's durationNs = end). The trace is cleared and continues from the first frame at or after the target; play/pause state is kept.",
        schema: replay_seek_schema,
    },
    MethodSpec {
        name: "replay_set_speed",
        description: "Set the replay speed: 0.1, 0.25, 0.5, 1, 2, 5 or 10 times real time, or null for as fast as possible (no frame is ever dropped). Can be set after replay_open and before replay_play. Returns the replay position.",
        schema: replay_set_speed_schema,
    },
    MethodSpec {
        name: "replay_status",
        description: "The opened replay's metadata and its current position (state playing/paused/ended, tNs, frame, frames, durationNs, speed).",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "replay_close",
        description: "Close the opened capture file: a running replay of it is stopped (a capture from any other source keeps running), the Trace leaves file mode, and the Signals view and DoIP console read the frame ring again. The UI's capture source goes back to the one used before the file was opened. Returns {path (the file that was open, or null), stopped}.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "trace_query",
        description: "Read frames from RadEAU's in-memory frame ring (the most recent ~65k frames of the current or last session) as compact rows {idx, tNs, dir, len, protocol, name, type, key, src, dst}. Filters combine with AND: protocols (e.g. [\"SOME/IP\",\"SD\",\"gPTP\",\"DoIP\",\"ARP\",\"DNS\"], case-insensitive), nameContains (case-insensitive substring of the name column, e.g. a service or signal name), key (exact row key), dir (rx|tx|unknown), fromNs/toNs (session-relative ns), afterIdx (page after this frame idx). Each row also carries `utc`, the frame's absolute time on the capture source's clock (RFC 3339 UTC, ns). Returns at most `limit` rows (default 100, max 500), `total` matching rows, `nextIdx` to pass as afterIdx for the next page, and the ring span. Use trace_frame on an idx for its full dissection. from {kind:\"file\", path} reads a whole capture file instead (a Wireshark pcap/pcapng/.gz, any length, no replay needed): idx is then the frame number from 1 as in Wireshark, tNs is relative to the file's first frame and ring is the file's span.",
        schema: trace_query_schema,
    },
    MethodSpec {
        name: "trace_frame",
        description: "The full dissection of one frame by idx (from trace_query): every protocol layer (Ethernet, VLAN, IP, UDP/TCP, SOME/IP, SD, gPTP, DoIP/UDS, ...) with named fields and byte offsets, the frame bytes as hex, and decoded catalog signals. Fails with \"frame no longer buffered\" when the frame left the ring. With from {kind:\"file\", path} it dissects frame idx (from 1) of that file; a frame captured on a cooked (SLL/SLL2), raw IP or loopback link starts with a Link layer naming it.",
        schema: trace_frame_schema,
    },
    MethodSpec {
        name: "trace_stats",
        description: "An overview of the trace: session state and source, live counters, the ring's span (first/last idx and time) and frame counts per protocol. A good first call to see what is on the bus before querying.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "message_stats",
        description: "Per-message statistics over the whole capture session (every frame since the start or the last trace_clear, not only the ring): one row per message (protocol, ids, message type, sender, receiver, direction) with key/name/type/src/dst like trace_query rows, count, bytes, firstUtc/lastUtc, firstTNs/lastTNs and intervalMinNs/intervalMeanNs/intervalMaxNs between consecutive frames (null when seen once). Use it for cycle-time checks instead of paging trace_query. Filters: protocols, nameContains, key, dir, minCount; limit default 500, max 5000.",
        schema: message_stats_schema,
    },
    MethodSpec {
        name: "trace_clear",
        description: "Empty the trace while the capture keeps running: the frame ring and the per-message statistics start again; the time axis and frame numbering go on, and an open recording is not touched. Use between test cases. Returns clearedFrames and whether a session is running.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "trace_analyze",
        description: "Analyze either the buffered trace or a capture file and return one structured report with optional overview, SOME/IP, service discovery, gPTP, and burst sections.",
        schema: trace_analyze_schema,
    },
    MethodSpec {
        name: "service_summary",
        description: "Return the SOME/IP service and sender summary from the buffered trace or a capture file, optionally narrowed to one numeric service id.",
        schema: service_summary_schema,
    },
    MethodSpec {
        name: "timing_report",
        description: "Return timing details for one SOME/IP service and method, including sender periods, latency, and all detected gaps from the selected trace source.",
        schema: timing_report_schema,
    },
    MethodSpec {
        name: "catalog_import",
        description: "Import a network description (AUTOSAR ARXML: an adaptive communication extract, or a classic System Description whose SOME/IP PDU routes lead to I-signal I-PDUs) from `path` or inline `text` and make it the active catalog for decoding, analysis and the rest-bus. A .dbc file (or inline DBC text) is added beside the ARXML instead, as a CAN database named after the file. Returns the source, service and signal counts and every import diagnostic. A failed import returns an error naming the first error diagnostics and keeps the previously active catalog.",
        schema: catalog_import_schema,
    },
    MethodSpec {
        name: "catalog_status",
        description: "Active catalog: loaded, source, counts, errors/warnings, last import error, the first 200 diagnostics, and per service its id, instance, interface version, methods and events (event id, kind, byte order, payload length, whether the layout is complete, signal count, E2E profile/data id/offset). `databases` lists the CAN databases with their channels and counts.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "catalog_signals",
        description: "Signal layout of the active catalog, filtered by serviceId, eventId and/or a name substring of Service.Event.Signal (CAN: Database.Message.Signal, serviceId 65536 plus the database id, eventId the identifier with bit 31 set for a 29-bit one): per event the byte order, payload length and E2E protection, and per signal its name (element path), byteOffset, byteLen, base type, byteOrder, factor, offset, unit, value table and bitfield. E2E header fields are the leading E2E_* signals.",
        schema: catalog_signals_schema,
    },
    MethodSpec {
        name: "signal_samples",
        description: "Decoded values of up to 64 catalog signals ({service, event, signal}) as columns over one time axis (seconds since the first frame): one row per SOME/IP message carrying any of them, null where a row does not carry a signal. When a recording is opened (replay_open) or replaying, the whole file is read, in pages of up to 50,000 frames, with no need to play it; otherwise the retained capture frames. Page with `after: next` and `generation` while `more` is true; `reset` means start over. `file` names the recording read. Use `view` to reduce large answers.",
        schema: signal_samples_schema,
    },
    MethodSpec {
        name: "signal_subscribe",
        description: "Subscribe to up to 64 catalog signals (paths Service.Event.Signal, for CAN Database.Message.Signal, or {service, event, signal}) of the live capture or replay: RadEAU then pushes their newly decoded values, at most one update per minIntervalMs (default 100 ms), keeping the latest value per signal. Returns the subscription id `sub`, intervalMs and the resolved signals with units. Read the updates with signal_poll; end with signal_unsubscribe. Values are the same as signal_samples on the retained frames; only frames arriving after the call are reported.",
        schema: signal_subscribe_schema,
    },
    MethodSpec {
        name: "signal_unsubscribe",
        description: "End a subscription made with signal_subscribe; values not yet polled are discarded. Subscriptions also end when this MCP server or RadEAU stops.",
        schema: signal_unsubscribe_schema,
    },
    MethodSpec {
        name: "signal_poll",
        description: "The values pushed for a subscription since the last poll: the latest value per signal ({signal, t (seconds since the first frame), value, unit}), `dropped` (values overwritten before you read them), `updates` (pushes received). With waitMs (up to 25000) it waits for the first update when none is pending; an empty `values` means nothing new arrived.",
        schema: signal_poll_schema,
    },
    MethodSpec {
        name: "plot_get",
        description: "The signals plotted in the app's Signals view (the graph): per pane (1, or 1 and 2 when split) each signal's path Service.Event.Signal, service, event, signal, unit, series color and visible flag, plus split, signalCount and reportAgeMs (age of the view's last report; null if the view never reported). The plotted values themselves come from signal_samples.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "plot_set",
        description: "Replace the signals plotted in the Signals view: one list per pane (two lists = split view). Signals are Service.Event.Signal strings or {service, event, signal} objects from the active catalog (catalog_signals); add visible:false to plot one hidden. Unknown signals are refused and named, nothing changes. Answers like plot_get plus applied: true once the window shows the change (waits up to 1.5 s). Not supported by radeau-headless.",
        schema: plot_set_schema,
    },
    MethodSpec {
        name: "plot_add",
        description: "Add signals to a pane of the Signals view (pane 1 by default; pane 2 splits the view), like dragging them onto it: a signal already in the other pane moves, one already in this pane stays. Same signal forms, answer and limits as plot_set.",
        schema: plot_add_schema,
    },
    MethodSpec {
        name: "plot_remove",
        description: "Remove signals from the Signals view (any pane), or all: true to clear it. Refs that name no plotted signal are listed in notPlotted, not an error. Answers like plot_get plus applied.",
        schema: plot_remove_schema,
    },
    MethodSpec {
        name: "plot_export_csv",
        description: "Write the CSV the Signals view's Export button writes for a pane: the visible time window, time first (seconds, file-relative for a recording, session-relative live), one column per visible signal headed `name [unit]`, one row per captured sample, empty cells where a signal only holds its earlier value. Answers {pane, path, rows, columns, bytes} once the file is written (waits up to 10 s). Not supported by radeau-headless.",
        schema: plot_export_csv_schema,
    },
    MethodSpec {
        name: "diag_db_import",
        description: "Import a diagnostic database (ODX-D .pdx / .odx-d, or AUTOSAR DEXT .arxml) from `path` and make it the active one. Returns the kind, version, ECU ids, service count and import diagnostics (per element, never a silent skip). A failed import returns an error and keeps the previous database.",
        schema: diag_db_import_schema,
    },
    MethodSpec {
        name: "diag_db_status",
        description: "Active diagnostic database: loaded, source, kind (odx/dext), version, counts, errors/warnings, last import error, the first 200 diagnostics, and per ECU its id, DoIP logical/functional/tester/gateway addresses, timings (p2Ms, p2StarMs, s3Ms), sessions (with their 0x10 sub-function) and security levels (with the 0x27 requestSeed). Absent values are null, never guessed.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "diag_services",
        description: "Search the active diagnostic database's services: by ECU, by words (all must appear in name, long name, description or DID/RID hex) and/or by UDS SID. Each hit has its ECU, name, SID, sub-function, DID, RID, request template (hex bytes with {Name:N} placeholders of N bytes, {Name:*} for variable length), addressing, and the sessions and security levels it needs.",
        schema: diag_services_schema,
    },
    MethodSpec {
        name: "diag_service",
        description: "Everything about one diagnostic service: request template and parameters (byte/bit position, bit length or length kind, base type, coded value, unit, compu method), positive response layout, negative response codes with names, sessions and security needed, addressing, the ECU's DoIP addresses and P2/P2* timings, and the DID record(s) it reads or writes.",
        schema: diag_service_schema,
    },
    MethodSpec {
        name: "topology_snapshot",
        description: "The network topology RadEAU derived passively from the current (or last) session's traffic: nodes keyed by MAC address (kind station/switch/multicast/broadcast, name from the scenario, LLDP or a well-known group, IPv4 addresses, VLANs, frames/bytes sent and received, protocols, SOME/IP services offered and consumed with catalog names, roles such as gPTP master, DoIP or bridge) and directed edges source MAC -> destination MAC (frames, bytes, protocols, VLANs, SOME/IP services, first/last time in seconds). The same data the Network view's topology canvas draws. Switches are only visible when they speak for themselves (LLDP).",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "sd_state",
        description: "The SOME/IP-SD state machine RadEAU derived passively from observed SD traffic of the current (or last) session, or of a whole capture file with `path`: service instances (service, instance, server IPv4 and name, state up/down with the reason Offer / StopOffer / TTL expired, TTL and seconds remaining, last offer time, frame index of the last offer), subscriptions (service, instance, eventgroup, client and server, state requested/acked/nacked/expired/stopped, TTL remaining), reboots detected from the reboot flag and session-id regression (which discard what the sender had learnt), and the transitions list (time, frame index to open in the Trace, from, to, reason). A live session's clock runs on past its last frame, so a silent service goes down when its TTL runs out.",
        schema: sd_state_schema,
    },
    MethodSpec {
        name: "can_state",
        description: "The CAN channels of the current (or last) session, or of a whole capture file with `path`: per channel its name, controller state (active/warning/passive/bus-off/lost), bit rates (ratesAssumed when the source states none: 500 kbit/s and 2 Mbit/s), bus load in percent (last second, average and peak, counted from the real frame bits with stuff bits), frame and error counts; per identifier its database name and sender, count, expected (GenMsgCycleTime) and measured cycle, jitter, gaps and age; and the nodes of the databases, seen only while their messages arrive, since a CAN frame names no sender.",
        schema: can_state_schema,
    },
    MethodSpec {
        name: "ptp_state",
        description: "The gPTP (802.1AS) domain RadEAU derived passively from the current (or last) session's gPTP traffic, or a whole capture file with `path`: the grandmaster (clock identity, MAC and name, Announce priorities, clock class/accuracy, time source, Sync count and mean interval), every clock (identity, MAC, name, role grandmaster/bridge/endStation, ports, state synced/converging/measuring/silent, offset to the grandmaster in ns, rate ratio in ppm, mean path delay in ns, the bridge port that measured it, and its offset/rate history as index-aligned arrays), the peer-delay links with their mean path delay, and message counts by type. Offsets come from Pdelay exchanges asked by a bridge port, t1/t4 at the capture point mapped to grandmaster time through Sync/Follow_Up, correction fields consumed. A live session's clock runs on past its last frame, so a clock that falls silent shows it.",
        schema: ptp_state_schema,
    },
    MethodSpec {
        name: "sim_status",
        description: "The simulator behind the running Simulator link capture (the Try demo one inside the app, or a separate ecu-netsim), read from its control channel: scenario (name, seed, simulated time, faultsApplied, faultsScheduled, counters of events dropped/delayed and frames lost), nodes (name, switch port, IP, MAC, running/paused, gPTP role, true clock offset in ns) and services (id, name, node, offering, eventsFlowing, cycleMs, subscribers, dropEventsLeft, delayMs). This is the simulator's ground truth, for checking a diagnosis; what a real bench would show is in sd_state, ptp_state, timing_report and trace_query.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "sim_fault",
        description: "Trigger one fault in the captured simulator (never on a real network), to see its consequence in the trace and the plots. stop_offer {service}: StopOffer, subscriptions end, no more events, until resume_offer {service}. drop_events {service, count}: the next events are lost. delay_events {service, ms, durationMs}: events arrive late. clock_step {node, us} and clock_drift {node, ppm}: the node's gPTP clock goes wrong, then the servo corrects it. reboot_node {node}: Service Discovery restarts with the reboot flag. pause_node {node}: the node falls silent until resume_node {node}. link_flap {port, ms}: the port carries nothing for ms. Returns {applied, trace: {afterIdx, tNs, utc}}: the trace position just before the fault, so trace_query {afterIdx} lists what followed. Then look at sd_state (services down, reboots), timing_report and message_stats (gaps), ptp_state (offsets), and plot the service's signals with plot_set.",
        schema: sim_fault_schema,
    },
    MethodSpec {
        name: "sd_client_get",
        description: "The SOME/IP-SD client's saved config (local IPv4 address, SD port, SD group, and the subscriptions: name, serviceId, instanceId (0xFFFF any), eventgroupId, majorVersion (255 any), ttl in s, eventPort, enabled) and its status. The config is kept in settings.json and restored at start; the client itself never starts by itself.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "sd_client_set",
        description: "Replace the SOME/IP-SD client's config: {config: {localIp, sdPort?, group?, subscriptions: [{name?, serviceId, instanceId?, eventgroupId, majorVersion?, ttl?, eventPort, enabled?}]}}. Ids as numbers or \"0x...\" strings. Every problem is named with its place (unknown keys, duplicates, ttl 0, event port = SD port); refused while the client runs. Saved in settings.json. Returns {config, status}.",
        schema: sd_client_set_schema,
    },
    MethodSpec {
        name: "sd_client_start",
        description: "Start the SOME/IP-SD client on the saved config: ordinary UDP sockets on localIp (SD port, joined to the SD multicast group, and each event port). Sends FindService for every enabled subscription until an offer is seen, answers each matching OfferService with a SubscribeEventgroup to the server's SD endpoint (IPv4 endpoint option localIp/UDP/eventPort), follows Ack/Nack, renews at half the TTL when no offer did, and counts the events arriving on the event ports. Socket errors (port taken, address not on this machine) come back here. Returns the status.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "sd_client_stop",
        description: "Stop the SOME/IP-SD client: StopSubscribeEventgroup (TTL 0) for every subscription that was asked or acked, then the sockets close. The final status stays readable with sd_client_status.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "sd_client_status",
        description: "The SOME/IP-SD client's status: running, counters (finds, subscribes, stop-subscribes sent; SD messages and offers received; malformed; events on an event port matching no subscription; send errors), one row per subscription (state off/searching/subscribing/acked/nacked/expired with the reason, server SD endpoint, offered instance, acks, nacks, seconds of Ack TTL left, events and bytes received, seconds since the last event) the transitions log (newest last), startedBySession, and sessionNote (why the last live capture did not start it).",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "sd_client_presets",
        description: "The saved SOME/IP-SD subscription sets (name, path, subscriptions, modifiedMs, error when the file does not read) and the default set's name. A set is a JSON file in the settings folder's sd-subscription-presets/: sd_client_set's config without localIp.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "sd_client_preset_save",
        description: "Save the working subscription list (sd_client_get's config, without the local address) as a named set. Refused when the name exists unless overwrite.",
        schema: sd_client_preset_save_schema,
    },
    MethodSpec {
        name: "sd_client_preset_load",
        description: "Copy a saved set into the working list (saved in settings.json); the local address stays. Refused while the client runs. Returns {config, options, status}.",
        schema: sd_client_preset_name_schema,
    },
    MethodSpec {
        name: "sd_client_preset_delete",
        description: "Delete a saved subscription set; a deleted default is no longer the default.",
        schema: sd_client_preset_name_schema,
    },
    MethodSpec {
        name: "sd_client_preset_import",
        description: "Add a subscription set file from disk to the saved sets; it is checked like sd_client_set's config and a bad file adds nothing. Clients on this machine only.",
        schema: sd_client_preset_import_schema,
    },
    MethodSpec {
        name: "sd_client_preset_export",
        description: "Write a saved set (or, without name, the working list) to a file. Clients on this machine only.",
        schema: sd_client_preset_export_schema,
    },
    MethodSpec {
        name: "sd_client_options",
        description: "Set the SOME/IP-SD client's options and return them: startWithSession (start with each live or remote capture session, stop at its end; a client started by hand is left alone) and defaultPreset (a saved set loaded into the working list at each start, or null). Saved in settings.json.",
        schema: sd_client_options_schema,
    },
    MethodSpec {
        name: "restbus_load",
        description: "Load a rest-bus simulation config (JSON) from `path`, inline `text`, or the bundled `example`: sender nodes (MAC, IPv4, optional VLAN) and messages of type someipEvent, someipSdOffer, udpNm, pduContainer (SoAd PDU header, optional SecOC per PDU), udp or raw, each with cycleMs, offsetMs, destination, alive counters and optional SecOC (AES-128-CMAC). Validation errors list every problem with its JSON path. The config also tells the trace how to decode UdpNm, PDU containers and SecOC.",
        schema: restbus_load_schema,
    },
    MethodSpec {
        name: "restbus_start",
        description: "Start sending the loaded rest-bus cyclically. target {\"kind\":\"interface\",\"interfaceId\":...} transmits on a NIC through Npcap/libpcap (ids from capture_list_sources); {\"kind\":\"virtual\"} sends on an in-process virtual bus and starts a `virtual` capture session if none runs, so the frames show in the trace. {\"kind\":\"remote\",\"address\":\"127.0.0.1:47800\"} hands the schedule to a radeau-relay on another host, which sends on its own clock onto its network (UDP or raw mode); status.remote reports the session, and restbus_update / restbus_send are forwarded live. Returns the rest-bus status.",
        schema: restbus_start_schema,
    },
    MethodSpec {
        name: "restbus_stop",
        description: "Stop the rest-bus transmission. The loaded config, live edits and every per-message counter stay readable through restbus_status; restbus_start resumes with fresh schedules.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "restbus_status",
        description: "Rest-bus state: loaded config, running, target, elapsed time, totals (sent, errors, missed slots, frames/s) and per message: type, node, enabled, cycleMs, frame length, payload hex, sent, errors, missed, late max/mean in microseconds, last error.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "restbus_update",
        description: "Edit one message by name while running or stopped: enabled, cycleMs (0 = on demand only), payload hex (for a pduContainer give `pdu`, the PDU index). Alive counters and SecOC freshness carry over a payload change.",
        schema: restbus_update_schema,
    },
    MethodSpec {
        name: "restbus_send",
        description: "Send one message by name once, now, on the running rest-bus (works for on-demand messages with cycleMs 0).",
        schema: restbus_send_schema,
    },
    MethodSpec {
        name: "restbus_catalog_add",
        description: "Add a SOME/IP event from the loaded catalog (NCD) to the rest-bus, by service and event id or name. Its payload is encoded from named signal values with the catalog layout and byte order; the interface version comes from the catalog and a Profile 6 E2E header is stamped per send when the event has one. Starts a new rest-bus with one simulated node when none is loaded; added while running, it starts sending at once. Returns the message name, notes on anything not carried over, and the status.",
        schema: restbus_catalog_add_schema,
    },
    MethodSpec {
        name: "restbus_signals",
        description: "List the signals of one rest-bus message (or of every message with signals): layout, byte order, factor/offset, unit, physical min/max/step, current value, raw hex, value-table label and labels, and source (signal = editable, e2e = stamped per send, wire = UdpNm NodeId/ControlBitVector/PNC bits).",
        schema: restbus_signals_schema,
    },
    MethodSpec {
        name: "restbus_set_signal",
        description: "Set one signal of a rest-bus message by physical value or value-table label. Applies on the next send; alive counters, SOME/IP session, E2E counter and SecOC freshness carry over. Out-of-range values are refused with the allowed range. Returns the message's signals.",
        schema: restbus_set_signal_schema,
    },
    MethodSpec {
        name: "restbus_export",
        description: "The rest-bus config as currently edited (live edits, signal values, enabled flags and catalog-added messages), loadable again with restbus_load. Without `path` it comes back as JSON text in `text`; with `path` it is written to that file (absolute path on the RadEAU machine; clients on other machines are refused) and the result is {path, bytes}.",
        schema: restbus_export_schema,
    },
    MethodSpec {
        name: "settings_get",
        description: "The whole settings.json RadEAU keeps between starts: autosave (off = nothing is being saved), the capture source, the rest-bus target of the last start, how the last rest-bus config comes back (path, example or snapshot), the last imported network description and diagnostic database files, recording folder, DoIP connections, the plotted signals (plot), every view choice (ui, key -> value), plus the settings folder (dir), savedAtMs and restoreNotes naming anything that could not be restored at this start.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "restbus_presets",
        description: "List the saved rest-bus presets (Simulation > Presets): name, file path, config title, message and node counts, modified time (ms since epoch) and, for a file that does not load, the error.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "restbus_preset_save",
        description: "Save the rest-bus as currently edited (live edits, signal values and catalog-added messages) as a preset. Refused when the name exists unless overwrite is true.",
        schema: restbus_preset_schema,
    },
    MethodSpec {
        name: "restbus_preset_load",
        description: "Load a saved preset as the rest-bus config (replaces the loaded one; refused while running). It is also the config restored at the next start.",
        schema: restbus_preset_schema,
    },
    MethodSpec {
        name: "restbus_preset_import",
        description: "Add a rest-bus config JSON file from anywhere on disk to the presets (Simulation > Presets > Import). The file is checked like restbus_load; a bad file is refused with the config errors and adds nothing. name defaults to the file name without .json; an existing preset is replaced only with overwrite true. Returns the preset's entry.",
        schema: restbus_preset_import_schema,
    },
    MethodSpec {
        name: "doip_discover",
        description: "DoIP vehicle discovery: send one vehicle identification request over UDP 13400 (broadcast by default) and list the announcements: VIN, logical address, EID, GID, further action, source address.",
        schema: doip_discover_schema,
    },
    MethodSpec {
        name: "doip_connect",
        description: "Open a named DoIP tester connection to an entity (ECU or edge node/gateway): non-blocking TCP connect, then routing activation (protocol version 3 by default) with the tester address and activation type. Refusals 0x01/0x03 are retried for routingRetryMs; others fail with the ISO name. Alive check requests are answered at once. The config is saved by name and restored at start (not connected): later, {conn} alone reconnects with it. Returns the connection status (state active/failed, routing code, entity address, last error).",
        schema: doip_connect_schema,
    },
    MethodSpec {
        name: "doip_disconnect",
        description: "Close a DoIP connection (outstanding requests end connectionLost; never followed by a reconnect). Its log and request results stay readable.",
        schema: doip_conn_only_schema,
    },
    MethodSpec {
        name: "doip_status",
        description: "DoIP connections: state (connecting/activating/active/retrying/failed/idle) and since, entity and routing code, last error, lastRxAgeMs, writes by kind, queued and outstanding requests, local/peer address, saved config, and captureClock (whether host stamps are on the capture's time axis, frames matched, host-minus-wire offset). With conn: that connection only.",
        schema: doip_conn_only_schema,
    },
    MethodSpec {
        name: "doip_events",
        description: "The tester log of one connection, oldest first: every DoIP message sent (tx) and received (rx) with hex, ISO names, NRC names, request id, epochNs, tNs on the capture axis (local live capture only) and frameIdx when the frame was captured; connection state changes, losses, request ends, unsolicited and late answers, header violations. Page with afterSeq = nextSeq; filter with kinds.",
        schema: doip_events_schema,
    },
    MethodSpec {
        name: "uds_request",
        description: "Send a raw UDS request in hex (or from hexFile) over a DoIP connection, physical to a target or functional. Requests queue per target (one outstanding per ECU; ECUs behind one gateway in parallel). Reports the diagnostic ack/NACK (by name), every 0x78 response pending with its stamp, the positive or negative response (NRC name), latency from the request's write, p2Exceeded/p2ExceededByMs for late answers (measured, not dropped). Suppress-positive-response (sub-function bit 7) only counts for services with a sub-function; then no answer within P2 = outcome noResponse (success). With wait (default) returns when done or after 20 s with state pending and the id: then long-poll uds_result. Service 0x29 authentication: send 29 01/29 03 (or 29 05..08) as raw frames; RadEAU does no crypto.",
        schema: uds_request_schema,
    },
    MethodSpec {
        name: "uds_result",
        description: "The result of a uds_request by id; with waitMs (at most 25000) waits until it ends. Outcomes: positive, negative, noResponse, nack, connectionLost, cancelled, timeout (giveUpMs). latencySource is wire when request and answer were matched to captured frames.",
        schema: uds_result_schema,
    },
    MethodSpec {
        name: "uds_cancel",
        description: "Stop waiting for a queued or pending request (nothing is sent to the ECU) and free its target's queue. A late answer to it is logged unsolicited and never credited to the next request.",
        schema: uds_cancel_schema,
    },
    MethodSpec {
        name: "doip_tester_present",
        description: "Cyclic TesterPresent on or off. Functional (default) runs on a fixed cadence whatever other traffic flows; physical goes to one target only after periodMs without a request to it. Switching off is applied inside the tester loop: when the call returns, no TesterPresent can leave. doip_status.testerPresent shows the cadence (min/mean/max of the last 100 periods). Refused in silent mode.",
        schema: doip_tester_present_schema,
    },
    MethodSpec {
        name: "doip_silent",
        description: "Silent mode on or off. Silent: TesterPresent off, no reconnect, no recovery probe, no UDP; the tester writes only alive-check answers and the requests you send (doip_status.writes counts every write by kind). An entity's idle close is reported idleClosedByEntity and never reconnected in any mode.",
        schema: doip_silent_schema,
    },
    MethodSpec {
        name: "doip_recovery_arm",
        description: "Measure how long a target takes to answer positively again: probes it one request at a time every retryMs until the first positive answer, then reports a recovery (doip_events kind recovery, doip_status.lastRecovery) with every anchor (resetTx, resetRx, tcpDown, tcpUp, routingActive, firstPositive; each with tNs/epochNs), the durations, NRC and NACK counts and the resolution. Armed automatically by an ECU reset (11 xx) and by a connection loss; use this for anything else.",
        schema: doip_recovery_arm_schema,
    },
    MethodSpec {
        name: "doip_trace_history",
        description: "Diagnostic console over captured traffic (DG-049..053): every UDS request seen on DoIP TCP/UDP 13400, from any tester (RadEAU's own, a flashing tool, a script), paired with its ACK/NACK, 0x78 pendings and final answer. One row per request: {seq, tNs, epochNs, conn, tester, target, functional, responders, sid, service (database name, else SID name), requestHex, outcome positive|negative|pending|noResponse|superseded|nack|suppressed, nrc, nrcName, pendings, latencyMs, messages [{kind, tNs, frameIdx, hex}]}. Reads the live/replay frame ring (followed in the background, rows kept when the ring wraps) or a whole pcap/pcapng file without playing it. Read-only: allowed for remote clients. Answers {rows, matched, more, nextSeq, rev, total, counters, source, generation, progress (file)}.",
        schema: doip_trace_history_schema,
    },
    MethodSpec {
        name: "app_shutdown",
        description: "Stop the rest-bus and the capture, close the recording, then end RadEAU (radeau-headless exits with code 0; the desktop app closes). Replies {shuttingDown:true} before it goes.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "ui_stats",
        description: "Renderer health while a capture or replay runs: WebView animation frames per second (fps), long frames in the last 1 s window (interval > 1.5 x the window median), median and max frame interval ms, frame batches received per second, batchAgeMs (ms since the last batch reached the UI), graph (charts per engine webgl2/canvas2d and WebGL2 contextLosses, contextRecoveries, fallbacks) and reportAgeMs (age of this report; large means the UI stopped reporting). active is false while no session runs.",
        schema: empty_object_schema,
    },
    MethodSpec {
        name: "script_run",
        description: "Run a Python script on the machine running RadEAU (python3 -u, or the interpreter in RADEAU_PYTHON; no shell), with RADEAU_PORT and RADEAU_HOST in its environment so it can call this automation port. Returns the script's id, pid and state. At most 4 run at once. stdout and stderr are captured line by line (50 lines/s per stream kept, the rest counted) and shown in the app's Automation view. Only for clients on the same machine.",
        schema: script_run_schema,
    },
    MethodSpec {
        name: "script_status",
        description: "Without id: the scripts (running and the last finished) with their state, exit code and line counts. With id: one script and its output lines {n, stream, tMs, text} numbered above afterLine (up to 1000 per call; page with afterLine = nextLine - 1), plus droppedStdout/droppedStderr for lines over the rate limit.",
        schema: script_status_schema,
    },
    MethodSpec {
        name: "script_stop",
        description: "Stop a running script: SIGTERM, then SIGKILL after 2 s, and reap it. Answers once it has ended with its exit code (or the signal that ended it) and stopped: true.",
        schema: script_stop_schema,
    },
    MethodSpec {
        name: "nodes_list",
        description: "External nodes on the node plane (TCP 5562, PRD §8.3): attached ones first, then the last 16 that closed or were rejected. Per node {serial, id, name, peer, state CONNECTED|DECLARED|ACTIVE|CLOSED|REJECTED, reason, connectedMs, stateMs, injected, injectErrors, delivered, dropped}, plus {attached, active, max (16), queueFrames (4096), port, injectChannel (virtual|sim while a session can carry node frames, else null)}. A node's frames show in the trace with source node:<id>.",
        schema: empty_object_schema,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Read};
    use std::net::TcpListener;
    use std::sync::{Mutex, OnceLock};
    use std::thread;

    const SRS_AUTOMATION_METHODS: &[&str] = &[
        "capture_list_sources",
        "capture_start",
        "capture_stop",
        "capture_status",
        "recording_start",
        "recording_stop",
        "recording_status",
        "recording_list",
        "export_jsonl",
        "replay_open",
        "replay_play",
        "replay_pause",
        "replay_step",
        "replay_seek",
        "replay_set_speed",
        "replay_status",
        "replay_close",
        "trace_query",
        "trace_frame",
        "trace_stats",
        "message_stats",
        "trace_clear",
        "trace_analyze",
        "service_summary",
        "timing_report",
        "catalog_import",
        "catalog_status",
        "catalog_signals",
        "signal_samples",
        "signal_subscribe",
        "signal_unsubscribe",
        "signal_poll",
        "plot_get",
        "plot_set",
        "plot_add",
        "plot_remove",
        "plot_export_csv",
        "diag_db_import",
        "diag_db_status",
        "diag_services",
        "diag_service",
        // NV-008: the topology canvas's snapshot for agents.
        "topology_snapshot",
        // NV-002: the SD state machine.
        "sd_state",
        // CN-032: the CAN channels.
        "can_state",
        // NV-003: the gPTP sync tree.
        "ptp_state",
        // AU-036, AU-037: the captured simulator and its faults.
        "sim_status",
        "sim_fault",
        // SC-008: the SOME/IP-SD client.
        "sd_client_get",
        "sd_client_set",
        "sd_client_start",
        "sd_client_stop",
        "sd_client_status",
        "sd_client_presets",
        "sd_client_preset_save",
        "sd_client_preset_load",
        "sd_client_preset_delete",
        "sd_client_preset_import",
        "sd_client_preset_export",
        "sd_client_options",
        "restbus_load",
        "restbus_start",
        "restbus_stop",
        "restbus_status",
        "restbus_update",
        "restbus_send",
        "restbus_catalog_add",
        "restbus_signals",
        "restbus_set_signal",
        "restbus_export",
        "settings_get",
        "restbus_presets",
        "restbus_preset_save",
        "restbus_preset_load",
        "restbus_preset_import",
        // DG-001..019: the DoIP tester and raw UDS (SRS_diagnostics §11).
        "doip_discover",
        "doip_connect",
        "doip_disconnect",
        "doip_status",
        "doip_events",
        "uds_request",
        "uds_result",
        "uds_cancel",
        "doip_tester_present",
        "doip_silent",
        "doip_recovery_arm",
        "doip_trace_history",
        "app_shutdown",
        "ui_stats",
        "script_run",
        "script_status",
        "script_stop",
        // AU-035: the node plane's nodes.
        "nodes_list",
    ];

    fn env_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    fn fake_server(response: Value) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake automation server");
        let port = listener.local_addr().expect("local addr").port();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept automation client");
            let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
            let mut line = String::new();
            reader.read_line(&mut line).expect("read request");
            let request: Value = serde_json::from_str(&line).expect("request json");
            let id = request.get("id").cloned().unwrap_or(Value::Null);
            let mut response = response;
            response["id"] = id;
            if response["result"] == "echo params" {
                response["result"] = request["params"].clone();
            }
            serde_json::to_writer(&mut stream, &response).expect("write response");
            stream.write_all(b"\n").expect("write newline");
        });
        port
    }

    // AU-015: agents can start a remote capture with reduction rules.
    #[test]
    fn au_015_capture_start_schema_lists_remote_capture() {
        let schema = source_spec_schema();
        let remote = schema["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["properties"]["kind"]["const"] == "remote")
            .expect("remote source in the schema");
        assert_eq!(remote["required"], json!(["kind", "address", "interface"]));
        assert_eq!(remote["properties"]["rules"]["type"], "array");
        let rules = remote["properties"]["rules"]["description"]
            .as_str()
            .unwrap();
        assert!(
            rules.contains("headers") && rules.contains("greater N"),
            "{rules}"
        );
    }

    #[test]
    fn au_020_signal_samples_takes_catalog_keys_and_a_cursor() {
        // AU-020: the Signals view's reads, for agents.
        let schema = signal_samples_schema();
        assert_eq!(schema["required"], json!(["keys"]));
        let key = &schema["properties"]["keys"]["items"];
        assert_eq!(key["required"], json!(["service", "event", "signal"]));
        assert!(schema["properties"]["after"].is_object());
        assert!(schema["properties"]["generation"].is_object());
        assert!(tools().iter().any(|t| t["name"] == "signal_samples"));
    }

    #[test]
    fn au_008_initialize_returns_mcp_capabilities() {
        let response = handle_line(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#)
            .expect("initialize response");
        assert_eq!(response["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(response["result"]["capabilities"], json!({ "tools": {} }));
        assert_eq!(response["result"]["serverInfo"]["name"], SERVER_NAME);
    }

    #[test]
    fn au_008_tools_list_contains_every_automation_method() {
        let response = handle_line(r#"{"jsonrpc":"2.0","id":"tools","method":"tools/list"}"#)
            .expect("tools response");
        let tools = response["result"]["tools"].as_array().expect("tools array");
        let tool_names = tools
            .iter()
            .map(|tool| tool["name"].as_str().expect("tool name"))
            .collect::<Vec<_>>();
        assert_eq!(tool_names, SRS_AUTOMATION_METHODS);
        for tool in tools {
            let description = tool["description"].as_str().expect("tool description");
            assert!(
                description.len() >= 60 && !description.contains("AU-"),
                "{} needs a substantive agent-facing description (no requirement IDs)",
                tool["name"]
            );
            assert_eq!(
                tool["inputSchema"]["type"], "object",
                "{} is missing an object inputSchema",
                tool["name"]
            );
        }
    }

    // AU-019
    #[test]
    fn au_019_every_tool_schema_lists_view_with_examples() {
        for tool in tools() {
            let view = &tool["inputSchema"]["properties"]["view"];
            assert_eq!(view["type"], "object", "{} has no view", tool["name"]);
            assert_eq!(view["additionalProperties"], false);
            for key in ["jq", "maxBytes", "dump"] {
                assert!(
                    view["properties"][key].is_object(),
                    "{} view lacks {key}",
                    tool["name"]
                );
            }
            let description = view["description"].as_str().unwrap();
            for needle in ["\"jq\"", "maxBytes", "dump", "test(", "server instructions"] {
                assert!(description.contains(needle), "{needle}");
            }
            assert!(
                description.len() < 300,
                "the view description repeats in every tool"
            );
        }
    }

    // AU-019
    #[test]
    fn au_019_initialize_explains_view_once() {
        let response = handle_line(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#)
            .expect("initialize");
        let instructions = response["result"]["instructions"].as_str().unwrap();
        for needle in [
            "view.jq",
            "view.maxBytes",
            "view.dump",
            "2 s",
            "1 GiB",
            "afterIdx",
        ] {
            assert!(instructions.contains(needle), "{needle}");
        }
    }

    // AU-019
    #[test]
    fn au_019_view_reaches_the_app_unchanged() {
        let _guard = env_lock().lock().expect("env lock");
        env::remove_var("RADEAU_AUTOMATION_TOKEN");
        let port = fake_server(json!({ "jsonrpc": "2.0", "result": "echo params" }));
        env::set_var("RADEAU_AUTOMATION_PORT", port.to_string());
        let response = handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {"name": "trace_query", "arguments": {"limit": 5, "view": {"jq": "[.rows[].idx]"}}}
        }))
        .unwrap();
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        let echoed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(echoed, json!({"limit": 5, "view": {"jq": "[.rows[].idx]"}}));
        env::remove_var("RADEAU_AUTOMATION_PORT");
    }

    #[test]
    fn au_008_method_table_stays_in_sync_with_srs_catalog() {
        let method_names = METHODS.iter().map(|method| method.name).collect::<Vec<_>>();
        assert_eq!(method_names, SRS_AUTOMATION_METHODS);
    }

    #[test]
    fn au_008_tools_call_returns_pretty_json_text_content() {
        let _guard = env_lock().lock().expect("env lock");
        env::remove_var("RADEAU_AUTOMATION_TOKEN");
        let port = fake_server(json!({
            "jsonrpc": "2.0",
            "result": { "running": false, "stats": { "frames": 0 } }
        }));
        env::set_var("RADEAU_AUTOMATION_PORT", port.to_string());
        let response = handle_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"capture_status","arguments":{}}}"#,
        )
        .expect("tools/call response");
        assert!(response["result"]["isError"].is_null());
        assert_eq!(response["result"]["content"][0]["type"], "text");
        assert!(response["result"]["content"][0]["text"]
            .as_str()
            .expect("text")
            .contains("\"running\": false"));
        env::remove_var("RADEAU_AUTOMATION_PORT");
    }

    #[test]
    fn au_008_tools_call_maps_domain_error_to_tool_error() {
        let _guard = env_lock().lock().expect("env lock");
        env::remove_var("RADEAU_AUTOMATION_TOKEN");
        let port = fake_server(json!({
            "jsonrpc": "2.0",
            "error": { "code": -32000, "message": "frame no longer buffered" }
        }));
        env::set_var("RADEAU_AUTOMATION_PORT", port.to_string());
        let response = handle_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"trace_frame","arguments":{"idx":42}}}"#,
        )
        .expect("tools/call response");
        assert_eq!(response["result"]["isError"], true);
        assert_eq!(
            response["result"]["content"][0]["text"],
            "frame no longer buffered"
        );
        env::remove_var("RADEAU_AUTOMATION_PORT");
    }

    #[test]
    fn au_008_tools_call_reports_not_running_when_connection_refused() {
        let _guard = env_lock().lock().expect("env lock");
        env::remove_var("RADEAU_AUTOMATION_TOKEN");
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("reserve port");
        let port = listener.local_addr().expect("local addr").port();
        drop(listener);
        env::set_var("RADEAU_AUTOMATION_PORT", port.to_string());
        let response = handle_line(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"capture_status","arguments":{}}}"#,
        )
        .expect("tools/call response");
        assert_eq!(response["result"]["isError"], true);
        assert_eq!(
            response["result"]["content"][0]["text"],
            not_running_message(port)
        );
        env::remove_var("RADEAU_AUTOMATION_PORT");
    }

    #[test]
    fn au_008_run_ignores_initialized_notification() {
        let input = br#"{"jsonrpc":"2.0","method":"notifications/initialized","params":{}}
{"jsonrpc":"2.0","id":1,"method":"ping"}
"#;
        let mut output = Vec::new();
        run(&input[..], &mut output).expect("run stdio");
        let mut text = String::new();
        output.as_slice().read_to_string(&mut text).expect("utf8");
        let lines = text.lines().collect::<Vec<_>>();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains(r#""result":{}"#));
    }
}
