//! DoIP tester in the app (SRS_diagnostics §3–§9): named connections, the
//! automation methods, settings, and timestamps on the capture's clock.
//!
//! The protocol and timing live in `radeau-doip` (sans-I/O core + one thread
//! per connection). This module resolves configs, keeps the connections by
//! name, matches tester messages to captured frames (DG-034) and puts every
//! stamp on the capture session's axis where that is honest (DG-035).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use radeau_doip::core::Event;
use radeau_doip::runner::{next_request_id, ConnectSpec, Connection};
use radeau_doip::{codec, TesterConfig, TesterPresentSpec, UdsSubmit};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::capture::CaptureState;
use crate::diagdb::DiagDbState;
use crate::settings::SettingsState;

pub const DEFAULT_CONN: &str = "default";
/// `uds_request` with `wait` returns by this, under radeau-mcp's 30 s (DG-016).
/// Half a second short of the 20 s (and 25 s for `uds_result`) the client is
/// promised, so the answer is on the client's side within them: measured
/// through radeau-mcp, the round trip around the wait adds about 0.1 s.
const MAX_WAIT_MS: u64 = 19_500;
const MAX_RESULT_WAIT_MS: u64 = 24_500;
const MATCH_WINDOW_NS: u64 = 1_000_000_000;
const WIRE_HITS_CAP: usize = 50_000;
const WIRE_PAYLOAD_CAP: usize = 2048;
const NEEDLE: usize = 64;

#[derive(Default)]
pub struct DoipState {
    conns: Mutex<BTreeMap<String, Arc<Entry>>>,
}

struct Entry {
    name: String,
    conn: Connection,
    /// The resolved config as stored in settings.
    stored: Value,
    wire: Mutex<WireIndex>,
}

// ------------------------------------------------------------------ params

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConnParams {
    #[serde(default)]
    conn: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EventsParams {
    #[serde(default)]
    conn: Option<String>,
    #[serde(default)]
    after_seq: Option<u64>,
    #[serde(default)]
    kinds: Option<Vec<String>>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DiscoverParams {
    #[serde(default)]
    address: Option<String>,
    #[serde(default)]
    local_ip: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TargetRef {
    Num(u64),
    Text(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UdsParams {
    #[serde(default)]
    conn: Option<String>,
    #[serde(default)]
    hex: Option<String>,
    #[serde(default)]
    hex_file: Option<String>,
    #[serde(default)]
    target: Option<TargetRef>,
    #[serde(default)]
    addressing: Option<String>,
    #[serde(default)]
    p2_ms: Option<u64>,
    #[serde(default)]
    p2_star_ms: Option<u64>,
    #[serde(default)]
    give_up_ms: Option<u64>,
    #[serde(default)]
    wait: Option<bool>,
    #[serde(default)]
    wait_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ResultParams {
    id: u64,
    #[serde(default)]
    wait_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CancelParams {
    id: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TesterPresentParams {
    #[serde(default)]
    conn: Option<String>,
    enabled: bool,
    #[serde(default)]
    period_ms: Option<u64>,
    #[serde(default)]
    addressing: Option<String>,
    #[serde(default)]
    target: Option<TargetRef>,
    #[serde(default)]
    suppress_response: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SilentParams {
    #[serde(default)]
    conn: Option<String>,
    silent: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecoveryArmParams {
    #[serde(default)]
    conn: Option<String>,
    #[serde(default)]
    target: Option<TargetRef>,
    #[serde(default)]
    probe: Option<String>,
}

/// DG-048: P2/P2* from the loaded diagnostic database, below the request's
/// own values and the connection's per-target values, above the
/// connection-wide defaults. Returns the values to submit and whether the
/// database supplied one.
fn database_timings(
    cfg: &TesterConfig,
    target: Option<u16>,
    functional: bool,
    p: &UdsParams,
    diagdb: &DiagDbState,
) -> (Option<u64>, Option<u64>, bool) {
    let address = if functional {
        cfg.functional_address
    } else {
        target.unwrap_or(cfg.targets[0].address)
    };
    let per_target = cfg.targets.iter().find(|t| t.address == address);
    let need_p2 = p.p2_ms.is_none() && per_target.and_then(|t| t.p2_ms).is_none();
    let need_star = p.p2_star_ms.is_none() && per_target.and_then(|t| t.p2_star_ms).is_none();
    if !need_p2 && !need_star {
        return (p.p2_ms, p.p2_star_ms, false);
    }
    let Some(db) = diagdb.timings_for_address(address) else {
        return (p.p2_ms, p.p2_star_ms, false);
    };
    let ms = |v: Option<f64>| {
        v.filter(|x| x.is_finite() && *x >= 1.0)
            .map(|x| x.round() as u64)
    };
    let p2 = if need_p2 { ms(db.p2_ms) } else { None };
    let star = if need_star { ms(db.p2_star_ms) } else { None };
    (
        p.p2_ms.or(p2),
        p.p2_star_ms.or(star),
        p2.is_some() || star.is_some(),
    )
}

fn resolve_target(cfg: &TesterConfig, target: Option<&TargetRef>) -> Result<Option<u16>, String> {
    Ok(match target {
        None => None,
        Some(TargetRef::Num(n)) => {
            Some(u16::try_from(*n).map_err(|_| "target must be a 16-bit address")?)
        }
        Some(TargetRef::Text(t)) => Some(
            cfg.target_by_name_or_address(t)
                .map(|t| t.address)
                .or_else(|| radeau_doip::config::parse_addr(t).ok())
                .ok_or_else(|| format!("unknown target {t:?}"))?,
        ),
    })
}

fn parse<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, String> {
    serde_json::from_value(params).map_err(|e| format!("invalid params: {e}"))
}

fn conn_name(name: Option<String>) -> Result<String, String> {
    let name = name.unwrap_or_else(|| DEFAULT_CONN.to_string());
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        Ok(name)
    } else {
        Err("conn must be 1..64 letters, digits, '-', '_' or '.'".into())
    }
}

fn parse_entity(v: &Value) -> Result<SocketAddr, String> {
    let text = match v {
        Value::String(s) => s.clone(),
        Value::Object(o) => {
            let ip = o
                .get("ip")
                .and_then(Value::as_str)
                .ok_or("entity.ip is required")?;
            let port = o.get("port").and_then(Value::as_u64).unwrap_or(13_400);
            let port = u16::try_from(port).map_err(|_| "entity.port must be 1..65535")?;
            let ip: IpAddr = ip
                .parse()
                .map_err(|_| format!("entity.ip {ip:?} is not an IP address"))?;
            return Ok(SocketAddr::new(ip, port));
        }
        _ => return Err("entity must be \"ip[:port]\" or {ip, port}".into()),
    };
    text.parse::<SocketAddr>()
        .or_else(|_| text.parse::<IpAddr>().map(|ip| SocketAddr::new(ip, 13_400)))
        .map_err(|_| format!("entity {text:?} is not ip[:port]"))
}

/// Splits `doip_connect` params into the name, the connect spec and the
/// resolved config to store. With only `conn`, the stored config is used.
fn resolve_connect(
    params: Value,
    stored: Option<&Value>,
) -> Result<(String, ConnectSpec, Value), String> {
    let mut map = match params {
        Value::Object(m) => m,
        Value::Null => Map::new(),
        _ => return Err("params must be an object".into()),
    };
    let name = conn_name(
        map.remove("conn")
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or("conn must be a string")
            })
            .transpose()?,
    )?;
    if map.is_empty() {
        let stored = stored.ok_or_else(|| {
            format!("no saved config for connection {name:?}: give entity and targets")
        })?;
        map = stored.as_object().cloned().unwrap_or_default();
    }
    let entity = parse_entity(map.remove("entity").as_ref().ok_or("entity is required")?)?;
    let local_ip = match map.remove("localIp") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => Some(
            s.parse::<IpAddr>()
                .map_err(|_| format!("localIp {s:?} is not an IP address"))?,
        ),
        Some(_) => return Err("localIp must be a string".into()),
    };
    let config: TesterConfig = parse(Value::Object(map))?;
    config.validate()?;
    let mut stored = serde_json::to_value(&config).map_err(|e| e.to_string())?;
    stored["entity"] = json!(entity.to_string());
    if let Some(ip) = local_ip {
        stored["localIp"] = json!(ip.to_string());
    }
    Ok((
        name,
        ConnectSpec {
            entity,
            local_ip,
            config,
        },
        stored,
    ))
}

fn read_request(p: &UdsParams) -> Result<Vec<u8>, String> {
    match (&p.hex, &p.hex_file) {
        (Some(h), None) => codec::parse_hex(h),
        (None, Some(path)) => {
            let bytes = std::fs::read(path).map_err(|e| format!("hexFile {path}: {e}"))?;
            if std::path::Path::new(path)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("bin"))
            {
                return Ok(bytes);
            }
            let text = String::from_utf8(bytes).map_err(|_| {
                format!("hexFile {path}: not hex text (use a .bin file for raw bytes)")
            })?;
            codec::parse_hex(&text).map_err(|e| format!("hexFile {path}: {e}"))
        }
        (Some(_), Some(_)) => Err("give hex or hexFile, not both".into()),
        (None, None) => Err("hex or hexFile is required".into()),
    }
}

// ------------------------------------------------------------------ state

impl DoipState {
    fn entry(&self, name: &str) -> Result<Arc<Entry>, String> {
        self.conns
            .lock()
            .map_err(|_| "doip state poisoned".to_string())?
            .get(name)
            .cloned()
            .ok_or_else(|| format!("no DoIP connection {name:?}: call doip_connect first"))
    }

    fn entries(&self) -> Vec<Arc<Entry>> {
        self.conns
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }

    fn connect(
        &self,
        params: Value,
        settings: &SettingsState,
        capture: &CaptureState,
    ) -> Result<Value, String> {
        let name_hint = params
            .get("conn")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_CONN)
            .to_string();
        let stored = settings.get().doip.connections.get(&name_hint).cloned();
        let (name, spec, stored) = resolve_connect(params, stored.as_ref())?;
        let timings = spec.config.timings.clone();
        // Replace a connection of the same name: close the old one first.
        let old = self
            .conns
            .lock()
            .map_err(|_| "doip state poisoned")?
            .remove(&name);
        if let Some(old) = old {
            let _ = old.conn.exec(|t, now| t.disconnect(now));
        }
        let conn = Connection::spawn(&name, spec)
            .map_err(|e| format!("cannot start connection thread: {e}"))?;
        conn.exec(|t, now| t.open(now))??;
        let entry = Arc::new(Entry {
            name: name.clone(),
            conn,
            stored: stored.clone(),
            wire: Mutex::new(WireIndex::default()),
        });
        self.conns
            .lock()
            .map_err(|_| "doip state poisoned")?
            .insert(name.clone(), Arc::clone(&entry));
        let _ = settings.update(|s| {
            s.doip.connections.insert(name.clone(), stored);
        });
        let budget = (timings.connect_ms + timings.routing_retry_ms + 1000).min(MAX_WAIT_MS);
        entry.conn.wait_settled(Duration::from_millis(budget));
        Ok(entry.status(capture))
    }

    fn disconnect(&self, params: Value, capture: &CaptureState) -> Result<Value, String> {
        let p: ConnParams = parse(params)?;
        let entry = self.entry(&conn_name(p.conn)?)?;
        entry.conn.exec(|t, now| t.disconnect(now))?;
        Ok(entry.status(capture))
    }

    fn status(
        &self,
        params: Value,
        settings: &SettingsState,
        capture: &CaptureState,
    ) -> Result<Value, String> {
        let p: ConnParams = parse(params)?;
        let s = settings.get().doip;
        let saved: Vec<&String> = s.connections.keys().collect();
        if let Some(name) = p.conn {
            let entry = self.entry(&conn_name(Some(name))?)?;
            return Ok(entry.status(capture));
        }
        let connections: Vec<Value> = self.entries().iter().map(|e| e.status(capture)).collect();
        Ok(json!({
            "connections": connections,
            "saved": saved,
            "allowRemoteClients": s.allow_remote_clients,
        }))
    }

    fn events(&self, params: Value, capture: &CaptureState) -> Result<Value, String> {
        let p: EventsParams = parse(params)?;
        let entry = self.entry(&conn_name(p.conn)?)?;
        let limit = p.limit.unwrap_or(200).clamp(1, 2000);
        let after = p.after_seq.unwrap_or(0);
        let kinds: Option<HashSet<String>> = p.kinds.map(|k| k.into_iter().collect());
        let ctx = entry.clock(capture);
        let mut out = Vec::new();
        let mut cursor = after;
        let mut first_seq = None;
        // Kind filtering may skip many entries: page through until `limit`.
        loop {
            let (batch, first) = entry.conn.events_after(cursor, 2000);
            first_seq = first_seq.or(first);
            if batch.is_empty() {
                break;
            }
            for ev in &batch {
                cursor = ev.seq;
                if kinds.as_ref().is_none_or(|k| k.contains(ev.kind)) {
                    out.push(ctx.event(ev));
                    if out.len() >= limit {
                        break;
                    }
                }
            }
            if out.len() >= limit {
                break;
            }
        }
        Ok(json!({
            "conn": entry.name,
            "events": out,
            "nextSeq": cursor,
            "firstSeq": first_seq,
        }))
    }

    fn request(
        &self,
        params: Value,
        capture: &CaptureState,
        diagdb: &DiagDbState,
    ) -> Result<Value, String> {
        let p: UdsParams = parse(params)?;
        let payload = read_request(&p)?;
        let entry = self.entry(&conn_name(p.conn.clone())?)?;
        let functional = match p.addressing.as_deref() {
            None | Some("physical") => false,
            Some("functional") => true,
            Some(other) => {
                return Err(format!(
                    "addressing must be physical or functional, not {other:?}"
                ))
            }
        };
        let target = resolve_target(&entry.conn.spec.config, p.target.as_ref())?;
        let (p2_ms, p2_star_ms, from_db) =
            database_timings(&entry.conn.spec.config, target, functional, &p, diagdb);
        let submit = UdsSubmit {
            payload,
            target,
            functional,
            p2_ms,
            p2_star_ms,
            give_up_ms: p.give_up_ms,
        };
        let id = next_request_id();
        entry.conn.exec(move |t, now| t.submit(id, submit, now))??;
        let wait = if p.wait.unwrap_or(true) {
            p.wait_ms.unwrap_or(MAX_WAIT_MS).min(MAX_WAIT_MS)
        } else {
            0
        };
        let rec = entry
            .conn
            .wait_request(id, Duration::from_millis(wait))
            .ok_or("request vanished")?;
        let mut v = entry.record_settled(&rec, capture);
        if from_db {
            v["timingSource"] = json!("database");
        }
        Ok(v)
    }

    fn result(&self, params: Value, capture: &CaptureState) -> Result<Value, String> {
        let p: ResultParams = parse(params)?;
        let entry = self
            .entries()
            .into_iter()
            .find(|e| e.conn.has_request(p.id))
            .ok_or_else(|| {
                format!(
                    "no request {} (ids are kept for the last 2000 ended requests)",
                    p.id
                )
            })?;
        let wait = p.wait_ms.unwrap_or(0).min(MAX_RESULT_WAIT_MS);
        let rec = entry
            .conn
            .wait_request(p.id, Duration::from_millis(wait))
            .ok_or("request vanished")?;
        Ok(entry.record_settled(&rec, capture))
    }

    fn cancel(&self, params: Value, capture: &CaptureState) -> Result<Value, String> {
        let p: CancelParams = parse(params)?;
        let entry = self
            .entries()
            .into_iter()
            .find(|e| e.conn.has_request(p.id))
            .ok_or_else(|| format!("no request {}", p.id))?;
        let id = p.id;
        entry.conn.exec(move |t, now| t.cancel(id, now))??;
        let rec = entry
            .conn
            .wait_request(id, Duration::from_millis(100))
            .ok_or("request vanished")?;
        Ok(entry.record(&rec, capture))
    }
}

impl DoipState {
    /// DG-020, DG-021: returns after the loop applied it.
    fn tester_present(&self, params: Value, capture: &CaptureState) -> Result<Value, String> {
        let p: TesterPresentParams = parse(params)?;
        let entry = self.entry(&conn_name(p.conn)?)?;
        let functional = match p.addressing.as_deref() {
            None | Some("functional") => true,
            Some("physical") => false,
            Some(other) => {
                return Err(format!(
                    "invalid params: addressing must be functional or physical, not {other:?}"
                ))
            }
        };
        let spec = TesterPresentSpec {
            enabled: p.enabled,
            period_ms: p.period_ms.unwrap_or(2000),
            functional,
            target: resolve_target(&entry.conn.spec.config, p.target.as_ref())?,
            suppress_response: p.suppress_response.unwrap_or(true),
        };
        entry
            .conn
            .exec(move |t, now| t.set_tester_present(spec, now))??;
        let status = entry.status(capture);
        Ok(json!({ "conn": entry.name, "testerPresent": status["testerPresent"] }))
    }

    /// DG-022.
    fn silent(&self, params: Value, capture: &CaptureState) -> Result<Value, String> {
        let p: SilentParams = parse(params)?;
        let entry = self.entry(&conn_name(p.conn)?)?;
        let silent = p.silent;
        entry.conn.exec(move |t, now| t.set_silent(silent, now))?;
        Ok(entry.status(capture))
    }

    /// DG-030.
    fn recovery_arm(&self, params: Value, capture: &CaptureState) -> Result<Value, String> {
        let p: RecoveryArmParams = parse(params)?;
        let entry = self.entry(&conn_name(p.conn)?)?;
        let target = resolve_target(&entry.conn.spec.config, p.target.as_ref())?;
        let probe = p
            .probe
            .as_deref()
            .map(|h| codec::parse_hex(h).map_err(|e| format!("invalid params: probe: {e}")))
            .transpose()?;
        let target = entry
            .conn
            .exec(move |t, now| t.recovery_arm(target, probe, now))??;
        let status = entry.status(capture);
        Ok(json!({ "conn": entry.name, "target": target, "recovering": status["recovering"] }))
    }
}

fn discover(params: Value) -> Result<Value, String> {
    let p: DiscoverParams = parse(params)?;
    let target = match p.address.as_deref() {
        None | Some("") => SocketAddr::from(([255, 255, 255, 255], 13_400)),
        Some(a) => parse_entity(&json!(a))?,
    };
    let local = p
        .local_ip
        .as_deref()
        .map(|s| {
            s.parse::<IpAddr>()
                .map_err(|_| format!("localIp {s:?} is not an IP address"))
        })
        .transpose()?;
    let timeout = Duration::from_millis(p.timeout_ms.unwrap_or(2000).clamp(50, 10_000));
    let found = radeau_doip::discover::discover(target, local, timeout)
        .map_err(|e| format!("discovery failed: {e}"))?;
    Ok(json!({ "target": target.to_string(), "announcements": found }))
}

/// Every DoIP / UDS automation method (SRS_diagnostics §11).
pub fn is_doip_method(method: &str) -> bool {
    method.starts_with("doip_") || method.starts_with("uds_")
}

pub fn dispatch(
    method: &str,
    params: Value,
    state: &DoipState,
    settings: &SettingsState,
    capture: &CaptureState,
    diagdb: &DiagDbState,
) -> Option<Result<Value, String>> {
    Some(match method {
        "doip_discover" => discover(params),
        "doip_connect" => state.connect(params, settings, capture),
        "doip_disconnect" => state.disconnect(params, capture),
        "doip_status" => state.status(params, settings, capture),
        "doip_events" => state.events(params, capture),
        "uds_request" => state.request(params, capture, diagdb),
        "uds_result" => state.result(params, capture),
        "uds_cancel" => state.cancel(params, capture),
        "doip_tester_present" => state.tester_present(params, capture),
        "doip_silent" => state.silent(params, capture),
        "doip_recovery_arm" => state.recovery_arm(params, capture),
        _ => return None,
    })
}

/// DG-007: diagnostics can reset or flash a vehicle, so a client on a
/// non-loopback automation bind is refused unless the operator allowed it.
pub fn remote_allowed(client_loopback: bool, settings: &SettingsState) -> bool {
    client_loopback || settings.get().doip.allow_remote_clients
}

// ------------------------------------------------------------------ UI

/// The UI's door to the same methods (Protocols › DoIP).
pub async fn doip_call(
    app: crate::host::Engine,
    method: String,
    params: Option<Value>,
) -> Result<Value, String> {
    crate::host::spawn_blocking(move || {
        if method == "doip_trace_history" {
            return crate::doip_console::trace_history(&app, params.unwrap_or(Value::Null));
        }
        let state = app.state::<DoipState>();
        let settings = app.state::<SettingsState>();
        let capture = app.state::<CaptureState>();
        let diagdb = app.state::<DiagDbState>();
        dispatch(
            &method,
            params.unwrap_or(Value::Null),
            &state,
            &settings,
            &capture,
            &diagdb,
        )
        .unwrap_or_else(|| Err(format!("unknown DoIP method {method:?}")))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Settings › Automation › "Allow diagnostics from remote clients" (DG-007).
/// Only the UI can change it: no automation method does.
pub fn doip_set_allow_remote(
    settings: crate::host::State<'_, SettingsState>,
    allow: bool,
) -> Result<bool, String> {
    settings.update(|s| s.doip.allow_remote_clients = allow)?;
    Ok(allow)
}

// ------------------------------------------------------------------ clock

/// What the capture session tells us about time (§9).
struct CaptureClock {
    /// Session epoch when the capture stamps from this machine's clock.
    host_axis_epoch: Option<u64>,
    reason: Option<&'static str>,
    matches: HashMap<u64, WireMatch>,
}

impl CaptureClock {
    fn stamp(&self, t: &Value, seq: Option<u64>, obj: &mut Map<String, Value>) {
        let epoch = t.get("epochNs").and_then(Value::as_u64).unwrap_or(0);
        obj.insert("epochNs".into(), json!(epoch));
        let t_ns = self.host_axis_epoch.and_then(|e| epoch.checked_sub(e));
        obj.insert("tNs".into(), json!(t_ns));
        if let Some(m) = seq.and_then(|s| self.matches.get(&s)) {
            obj.insert("frameIdx".into(), json!(m.frame_idx));
            obj.insert("wireTNs".into(), json!(m.t_ns));
            obj.insert("wireEpochNs".into(), json!(m.epoch_ns));
        }
    }

    /// Replaces every `t: {monoNs, epochNs}` with capture-axis fields.
    fn annotate(&self, v: &mut Value) {
        match v {
            Value::Object(obj) => {
                if let Some(t) = obj.remove("t") {
                    if t.get("epochNs").is_some() {
                        let seq = obj.get("seq").and_then(Value::as_u64);
                        self.stamp(&t, seq, obj);
                    } else {
                        obj.insert("t".into(), t);
                    }
                }
                for (key, child) in obj.iter_mut() {
                    if matches!(key.as_str(), "since" | "queuedAt" | "doneAt" | "armedAt") {
                        if child.get("epochNs").is_some() {
                            let t = child.clone();
                            let mut m = Map::new();
                            self.stamp(&t, None, &mut m);
                            *child = Value::Object(m);
                        }
                        continue;
                    }
                    self.annotate(child);
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|i| self.annotate(i)),
            _ => {}
        }
    }

    fn event(&self, ev: &Event) -> Value {
        let mut v = serde_json::to_value(ev).unwrap_or(Value::Null);
        self.annotate(&mut v);
        v
    }
}

impl Entry {
    fn clock(&self, capture: &CaptureState) -> CaptureClock {
        let source = capture
            .is_running()
            .then(|| capture.current_source())
            .flatten();
        let live = matches!(source, Some(crate::channel::SourceSpec::Live { .. }));
        let epoch = capture
            .with_frame_ring(|r| (r.axis_zero_ns, r.generation()))
            .ok();
        let (host_axis_epoch, reason) = match (source.as_ref(), epoch) {
            (None, _) => (None, Some("no capture session")),
            (Some(_), _) if !live => (
                None,
                Some("the capture source does not stamp from this machine's clock (remote, virtual, simulator or replay)"),
            ),
            (Some(_), Some((Some(e), _))) => (Some(e), None),
            _ => (None, Some("no frame captured yet")),
        };
        let matches = self.match_wire(capture);
        CaptureClock {
            host_axis_epoch,
            reason,
            matches,
        }
    }

    fn status(&self, capture: &CaptureState) -> Value {
        let clock = self.clock(capture);
        let snap = self.conn.snapshot();
        let mut v = json!({
            "conn": self.name,
            "config": self.stored,
        });
        if let Some(snap) = snap {
            if let (Value::Object(dst), Ok(Value::Object(src))) =
                (&mut v, serde_json::to_value(&snap))
            {
                dst.extend(src);
            }
        }
        // DG-036: host stamps vs wire stamps of the matched messages.
        let offsets: Vec<f64> = self
            .conn
            .with_events(|events| {
                events
                    .iter()
                    .filter_map(|e| {
                        clock
                            .matches
                            .get(&e.seq)
                            .map(|m| (e.t.epoch_ns as f64 - m.epoch_ns as f64) / 1e6)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let offset = if offsets.is_empty() {
            Value::Null
        } else {
            let n = offsets.len() as f64;
            json!({
                "n": offsets.len(),
                "meanMs": offsets.iter().sum::<f64>() / n,
                "minMs": offsets.iter().copied().fold(f64::INFINITY, f64::min),
                "maxMs": offsets.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            })
        };
        v["captureClock"] = json!({
            "hostStampsOnCaptureAxis": clock.host_axis_epoch.is_some(),
            "reason": clock.reason,
            "matchedFrames": clock.matches.len(),
            "hostMinusWire": offset,
        });
        clock.annotate(&mut v);
        v
    }

    /// Like `record`, but when a local live capture runs and the request has
    /// ended, waits up to 100 ms for the last frames to come through the
    /// capture so the answer can be timed from the wire (DG-034).
    fn record_settled(&self, rec: &radeau_doip::RequestRecord, capture: &CaptureState) -> Value {
        let mut v = self.record(rec, capture);
        for _ in 0..10 {
            // Not seen at all (another interface): no point waiting.
            let unseen = v["request"].get("frameIdx").is_none();
            if rec.state != "done" || v.get("tNsNote").is_some() || unseen || all_matched(&v) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            v = self.record(rec, capture);
        }
        v
    }

    fn record(&self, rec: &radeau_doip::RequestRecord, capture: &CaptureState) -> Value {
        let clock = self.clock(capture);
        let mut v = serde_json::to_value(rec).unwrap_or(Value::Null);
        v["conn"] = json!(self.name);
        clock.annotate(&mut v);
        // Latency from wire stamps when both ends were captured (DG-034).
        let req_wire = v["request"]["wireEpochNs"].as_u64();
        let resp_wire = v["responses"]
            .as_array()
            .and_then(|r| r.last())
            .and_then(|r| r["wireEpochNs"].as_u64());
        if let (Some(a), Some(b)) = (req_wire, resp_wire) {
            v["hostLatencyMs"] = v["latencyMs"].clone();
            v["latencyMs"] = json!(b.saturating_sub(a) as f64 / 1e6);
            v["latencySource"] = json!("wire");
        }
        if let (Some(a), Some(b)) = (req_wire, v["ack"]["wireEpochNs"].as_u64()) {
            v["ack"]["latencyMs"] = json!(b.saturating_sub(a) as f64 / 1e6);
        }
        if clock.host_axis_epoch.is_none() {
            v["tNsNote"] = json!(clock.reason);
        }
        v
    }

    fn match_wire(&self, capture: &CaptureState) -> HashMap<u64, WireMatch> {
        let Ok(mut wire) = self.wire.lock() else {
            return HashMap::new();
        };
        let entity = self.conn.spec.entity;
        let _ = capture.with_frame_ring(|ring| wire.scan(ring, entity));
        if wire.hits.is_empty() {
            return wire.by_seq.clone();
        }
        let _ = self.conn.with_events(|events| wire.match_events(events));
        wire.by_seq.clone()
    }
}

fn all_matched(v: &Value) -> bool {
    let has = |x: &Value| x.get("frameIdx").is_some();
    has(&v["request"])
        && (v["ack"].is_null() || has(&v["ack"]))
        && v["responses"].as_array().is_none_or(|r| r.iter().all(has))
        && v["pending"].as_array().is_none_or(|r| r.iter().all(has))
}

// ------------------------------------------------------------------ wire

#[derive(Debug, Clone, Copy)]
struct WireMatch {
    frame_idx: u64,
    t_ns: u64,
    epoch_ns: u64,
}

struct WireHit {
    frame_idx: u64,
    t_ns: u64,
    epoch_ns: u64,
    /// From the tester towards the entity.
    tx: bool,
    payload: Vec<u8>,
}

#[derive(Default)]
struct WireIndex {
    generation: Option<u64>,
    after: Option<u64>,
    hits: VecDeque<WireHit>,
    by_seq: HashMap<u64, WireMatch>,
    used: HashSet<(u64, usize)>,
}

/// (source, destination, TCP payload) of an Ethernet/IP/TCP frame.
fn tcp_of(wire: &[u8]) -> Option<(SocketAddr, SocketAddr, &[u8])> {
    let eth = radeau_proto::ethernet::EthernetFrame::parse(wire).ok()?;
    let ip = eth.payload;
    let (src, dst, l4) = match eth.ethertype {
        radeau_proto::ethernet::ETHERTYPE_IPV4 => {
            let ihl = usize::from(ip.first()? & 0x0F) * 4;
            if ip.get(9) != Some(&6) || ihl < 20 {
                return None;
            }
            let total = usize::from(u16::from_be_bytes([*ip.get(2)?, *ip.get(3)?]));
            let src = IpAddr::from(<[u8; 4]>::try_from(ip.get(12..16)?).ok()?);
            let dst = IpAddr::from(<[u8; 4]>::try_from(ip.get(16..20)?).ok()?);
            (src, dst, ip.get(ihl..total.min(ip.len()))?)
        }
        radeau_proto::ethernet::ETHERTYPE_IPV6 => {
            if ip.get(6) != Some(&6) {
                return None;
            }
            let src = IpAddr::from(<[u8; 16]>::try_from(ip.get(8..24)?).ok()?);
            let dst = IpAddr::from(<[u8; 16]>::try_from(ip.get(24..40)?).ok()?);
            (src, dst, ip.get(40..)?)
        }
        _ => return None,
    };
    let tcp = radeau_proto::tcp::TcpSegment::parse(l4).ok()?;
    Some((
        SocketAddr::new(src, tcp.src_port),
        SocketAddr::new(dst, tcp.dst_port),
        tcp.payload,
    ))
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

impl WireIndex {
    fn scan(&mut self, ring: &crate::dissect::FrameRing, entity: SocketAddr) {
        let generation = ring.generation();
        if self.generation != Some(generation) {
            self.generation = Some(generation);
            self.after = None;
            self.hits.clear();
            self.by_seq.clear();
            self.used.clear();
        }
        let Some(epoch) = ring.axis_zero_ns else {
            return;
        };
        let mut found = Vec::new();
        let last = ring.visit_after(self.after, usize::MAX, |f| {
            if !f.frame.bus.is_ethernet() {
                return; // CN-001
            }
            let Some((src, dst, payload)) = tcp_of(&f.wire) else {
                return;
            };
            let tx = dst == entity;
            if !tx && src != entity {
                return;
            }
            if payload.is_empty() {
                return;
            }
            let t_ns = (f.t_s * 1e9).round() as u64;
            found.push(WireHit {
                frame_idx: f.idx,
                t_ns,
                epoch_ns: epoch + t_ns,
                tx,
                payload: payload[..payload.len().min(WIRE_PAYLOAD_CAP)].to_vec(),
            });
        });
        if last.is_some() {
            self.after = last;
        }
        self.hits.extend(found);
        while self.hits.len() > WIRE_HITS_CAP {
            self.hits.pop_front();
        }
    }

    fn match_events(&mut self, events: &VecDeque<Event>) {
        for ev in events {
            if ev.raw_prefix.is_empty() || self.by_seq.contains_key(&ev.seq) {
                continue;
            }
            let tx = ev.dir == Some("tx");
            let needle = &ev.raw_prefix[..ev.raw_prefix.len().min(NEEDLE)];
            let mut best: Option<(u64, usize, WireMatch)> = None;
            for hit in &self.hits {
                if hit.tx != tx || hit.epoch_ns.abs_diff(ev.t.epoch_ns) > MATCH_WINDOW_NS {
                    continue;
                }
                // The message may share a segment with others, or start a
                // segment that the rest of it follows.
                let pos = find(&hit.payload, needle).or_else(|| {
                    (8..needle.len())
                        .rev()
                        .find(|k| hit.payload.ends_with(&needle[..*k]))
                        .map(|k| hit.payload.len() - k)
                });
                let Some(pos) = pos else {
                    continue;
                };
                if self.used.contains(&(hit.frame_idx, pos)) {
                    continue;
                }
                let gap = hit.epoch_ns.abs_diff(ev.t.epoch_ns);
                if best.is_none_or(|(g, _, _)| gap < g) {
                    best = Some((
                        gap,
                        pos,
                        WireMatch {
                            frame_idx: hit.frame_idx,
                            t_ns: hit.t_ns,
                            epoch_ns: hit.epoch_ns,
                        },
                    ));
                }
            }
            if let Some((_, pos, m)) = best {
                self.used.insert((m.frame_idx, pos));
                self.by_seq.insert(ev.seq, m);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // DG-048
    fn dg_048_database_timings_sit_between_target_config_and_defaults() {
        let db = DiagDbState::default();
        db.import_blocking(crate::diagdb::ImportParams {
            path: format!(
                "{}/../../fixtures/odx/synthetic-bcm.pdx",
                env!("CARGO_MANIFEST_DIR")
            ),
        })
        .unwrap();
        let from_db = db.timings_for_address(0x1A01).unwrap();
        let cfg: TesterConfig = serde_json::from_value(json!({
            "targets": [
                { "address": "0x1A01" },
                { "address": "0x1A02", "p2Ms": 30 }
            ]
        }))
        .unwrap();
        let params = |v: Value| -> UdsParams { serde_json::from_value(v).unwrap() };
        let none = params(json!({ "hex": "22F190" }));
        // The first target has no own P2: the database supplies it.
        let (p2, _, used) = database_timings(&cfg, None, false, &none, &db);
        assert!(used);
        assert_eq!(p2, from_db.p2_ms.map(|x| x.round() as u64));
        // The request's own value wins.
        let own = params(json!({ "hex": "22F190", "p2Ms": 7, "p2StarMs": 900 }));
        assert_eq!(
            database_timings(&cfg, Some(0x1A01), false, &own, &db),
            (Some(7), Some(900), false)
        );
        // The connection's per-target value wins over the database: P2 is
        // left to the tester (which applies 30).
        let (p2, _, _) = database_timings(&cfg, Some(0x1A02), false, &none, &db);
        assert_eq!(p2, None);
        // No database: nothing changes.
        let empty = DiagDbState::default();
        assert_eq!(
            database_timings(&cfg, None, false, &none, &empty),
            (None, None, false)
        );
    }

    #[test]
    // DG-008
    fn dg_008_connect_params_resolve_and_store() {
        let (name, spec, stored) = resolve_connect(
            json!({
                "conn": "gw",
                "entity": "192.168.0.10",
                "testerAddress": "0x0E81",
                "targets": [{"name": "BCM", "address": "0x1001"}],
            }),
            None,
        )
        .unwrap();
        assert_eq!(name, "gw");
        assert_eq!(spec.entity, "192.168.0.10:13400".parse().unwrap());
        assert_eq!(spec.config.tester_address, 0x0E81);
        assert_eq!(stored["entity"], "192.168.0.10:13400");
        // Only `conn`: the stored config comes back.
        let (_, spec2, _) = resolve_connect(json!({ "conn": "gw" }), Some(&stored)).unwrap();
        assert_eq!(spec2.config, spec.config);
        assert_eq!(spec2.entity, spec.entity);
        assert!(resolve_connect(json!({ "conn": "x" }), None)
            .unwrap_err()
            .contains("no saved config"));
        assert!(resolve_connect(
            json!({ "entity": "1.2.3.4", "targets": [{"address": 1}], "tester": 1 }),
            None
        )
        .unwrap_err()
        .contains("unknown field"));
        let (_, s, _) = resolve_connect(
            json!({ "entity": {"ip": "::1", "port": 13401}, "targets": [{"address": 1}] }),
            None,
        )
        .unwrap();
        assert_eq!(s.entity, "[::1]:13401".parse().unwrap());
    }

    #[test]
    // DG-007
    fn dg_007_remote_clients_need_the_setting() {
        let settings = SettingsState::default();
        assert!(remote_allowed(true, &settings));
        assert!(!remote_allowed(false, &settings));
        settings
            .update(|s| s.doip.allow_remote_clients = true)
            .unwrap();
        assert!(remote_allowed(false, &settings));
        assert!(is_doip_method("uds_request"));
        assert!(is_doip_method("doip_status"));
        assert!(!is_doip_method("trace_query"));
    }

    #[test]
    fn hex_file_text_and_bin() {
        let dir = std::env::temp_dir().join(format!("radeau-doip-hexfile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let text = dir.join("cert.hex");
        std::fs::write(&text, "29 01 00\n0A 0B").unwrap();
        let bin = dir.join("cert.bin");
        std::fs::write(&bin, [0x29, 0x01, 0xFF]).unwrap();
        let p = |path: &std::path::Path| UdsParams {
            conn: None,
            hex: None,
            hex_file: Some(path.display().to_string()),
            target: None,
            addressing: None,
            p2_ms: None,
            p2_star_ms: None,
            give_up_ms: None,
            wait: None,
            wait_ms: None,
        };
        assert_eq!(
            read_request(&p(&text)).unwrap(),
            vec![0x29, 0x01, 0x00, 0x0A, 0x0B]
        );
        assert_eq!(read_request(&p(&bin)).unwrap(), vec![0x29, 0x01, 0xFF]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    // DG-035
    fn dg_035_host_stamps_only_on_a_local_axis() {
        let clock = CaptureClock {
            host_axis_epoch: Some(1_000),
            reason: None,
            matches: HashMap::from([(
                7,
                WireMatch {
                    frame_idx: 42,
                    t_ns: 500,
                    epoch_ns: 1_500,
                },
            )]),
        };
        let mut v = json!({ "request": { "t": { "monoNs": 9, "epochNs": 1_600 }, "seq": 7 } });
        clock.annotate(&mut v);
        assert_eq!(v["request"]["tNs"], 600);
        assert_eq!(v["request"]["frameIdx"], 42);
        assert_eq!(v["request"]["wireTNs"], 500);
        assert!(v["request"].get("t").is_none());
        let remote = CaptureClock {
            host_axis_epoch: None,
            reason: Some("remote"),
            matches: HashMap::new(),
        };
        let mut v = json!({ "t": { "monoNs": 9, "epochNs": 1_600 } });
        remote.annotate(&mut v);
        assert_eq!(v["tNs"], Value::Null);
        assert_eq!(v["epochNs"], 1_600);
    }

    #[test]
    // DG-034
    fn dg_034_wire_matching_finds_coalesced_and_split_messages() {
        let entity: SocketAddr = "10.0.0.2:13400".parse().unwrap();
        let mut idx = WireIndex::default();
        let ack = codec::message(2, 0x8002, &[0x10, 0x01, 0x0E, 0x80, 0x00]);
        let resp = codec::diagnostic(2, 0x1001, 0x0E80, &[0x62, 0xF1, 0x90, 1, 2, 3]);
        let mut both = ack.clone();
        both.extend_from_slice(&resp);
        idx.hits.push_back(WireHit {
            frame_idx: 10,
            t_ns: 100,
            epoch_ns: 2_000_000_100,
            tx: false,
            payload: both,
        });
        let ev = |seq: u64, raw: &[u8], ms: u64| Event {
            seq,
            t: radeau_doip::Stamp {
                mono_ns: 0,
                epoch_ns: 2_000_000_000 + ms * 1_000_000,
            },
            kind: "rx",
            dir: Some("rx"),
            payload_type: None,
            name: None,
            len: None,
            hex: None,
            request_id: None,
            detail: Value::Null,
            raw_prefix: raw.to_vec(),
        };
        let events: VecDeque<Event> = vec![ev(1, &ack, 0), ev(2, &resp, 0)].into();
        idx.match_events(&events);
        assert_eq!(idx.by_seq[&1].frame_idx, 10);
        assert_eq!(idx.by_seq[&2].frame_idx, 10);
        let _ = entity;
    }
}
