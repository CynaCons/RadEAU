//! Automation JSON-RPC server (AU-001..004, AU-009).

mod methods;
mod server;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::host::Engine;
use serde::Serialize;

const EVENT_AUTOMATION_CLIENTS: &str = "automation:clients";
const EVENT_CAPTURE_STATE: &str = "capture:state";
const EVENT_REPLAY_OPENED: &str = "replay:opened";
const EVENT_REPLAY_CLOSED: &str = "replay:closed";

#[derive(Debug, Clone)]
pub struct AutomationConfig {
    pub bind: IpAddr,
    pub port: u16,
    pub token: Option<String>,
    pub allowlist: Vec<IpAddr>,
}

impl Default for AutomationConfig {
    fn default() -> Self {
        let port = std::env::var("RADEAU_AUTOMATION_PORT")
            .ok()
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or(5555);
        let token = std::env::var("RADEAU_AUTOMATION_TOKEN")
            .ok()
            .filter(|value| !value.is_empty());
        Self {
            bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port,
            token,
            allowlist: Vec::new(),
        }
    }
}

#[derive(Default)]
pub struct AutomationState {
    clients: AtomicUsize,
    /// The bound port, 0 until it is open (AU-032 hands it to scripts).
    port: AtomicU16,
    last_method: Mutex<Option<String>>,
    last_emit: Mutex<Option<Instant>>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AutomationClientsEvent {
    count: usize,
    last_method: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CaptureStateEvent {
    running: bool,
    source: Option<crate::capture::SourceSpec>,
}

pub fn start(app: Engine) {
    let config = AutomationConfig::default();
    let effective = match validate_bind(&config) {
        Ok(()) => config,
        Err(error) => {
            crate::log::log(
                crate::log::Level::Error,
                "automation",
                "automation bind refused",
                serde_json::json!({ "error": error, "requestedBind": config.bind.to_string() }),
            );
            AutomationConfig {
                bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
                ..config
            }
        }
    };
    let _ = server::start(app, effective);
}

/// Why the automation port did not open (HL-003 exit codes 2 and 4).
#[derive(Debug)]
pub enum StartError {
    /// The bind settings are refused (non-loopback without token/allowlist).
    Config(String),
    /// Another process holds the port.
    InUse(String),
    Io(String),
}

/// HL-003: opens the port with exactly `config` (no fallback to loopback)
/// and reports the bound address, for hosts that must fail loudly.
pub fn start_with(app: Engine, config: AutomationConfig) -> Result<SocketAddr, StartError> {
    validate_bind(&config).map_err(StartError::Config)?;
    server::start(app, config).map_err(|error| {
        let text = error.to_string();
        if error.kind() == std::io::ErrorKind::AddrInUse {
            StartError::InUse(text)
        } else {
            StartError::Io(text)
        }
    })
}

/// Runs one automation method in-process, as a loopback client would
/// (radeau-headless uses it for its start-up options).
pub fn call(
    app: &Engine,
    method: &str,
    params: Option<serde_json::Value>,
) -> Result<serde_json::Value, (i64, String)> {
    methods::dispatch(app, method, params, true)
}

pub(crate) fn validate_bind(config: &AutomationConfig) -> Result<(), String> {
    if config.bind.is_loopback() {
        return Ok(());
    }
    if config.token.as_ref().is_none_or(|token| token.len() < 32) {
        return Err(
            "non-loopback automation bind requires a token of at least 32 characters".into(),
        );
    }
    if config.allowlist.is_empty() {
        return Err("non-loopback automation bind requires a non-empty client allowlist".into());
    }
    Ok(())
}

impl AutomationState {
    /// The automation port, 0 while it is not open.
    pub fn port(&self) -> u16 {
        self.port.load(Ordering::Acquire)
    }

    pub(crate) fn set_port(&self, port: u16) {
        self.port.store(port, Ordering::Release);
    }
}

pub(crate) fn client_connected(app: &Engine) {
    let state = app.state::<AutomationState>();
    state.clients.fetch_add(1, Ordering::AcqRel);
    emit_clients(app, None, true);
}

pub(crate) fn client_disconnected(app: &Engine) {
    let state = app.state::<AutomationState>();
    state.clients.fetch_sub(1, Ordering::AcqRel);
    emit_clients(app, None, true);
}

pub(crate) fn record_call(
    app: &Engine,
    method: &str,
    client: SocketAddr,
    ok: bool,
    elapsed: Duration,
) {
    crate::log::log(
        if ok {
            crate::log::Level::Info
        } else {
            crate::log::Level::Error
        },
        "automation",
        "rpc call",
        serde_json::json!({
            "method": method,
            "client": client.to_string(),
            "ok": ok,
            "ms": elapsed.as_millis(),
        }),
    );
    emit_clients(app, Some(method), false);
}

pub(crate) fn emit_capture_state(
    app: &Engine,
    running: bool,
    source: Option<crate::capture::SourceSpec>,
) {
    // SC-014: a live session may start the SD client; its end stops it.
    if let (Some(sd), Some(settings)) = (
        app.try_state::<crate::sd_client::SdClientState>(),
        app.try_state::<crate::settings::SettingsState>(),
    ) {
        let live = match (running, &source) {
            (false, _) => None,
            (
                true,
                Some(
                    crate::capture::SourceSpec::Live { .. }
                    | crate::capture::SourceSpec::Remote { .. },
                ),
            ) => Some(true),
            (true, _) => Some(false),
        };
        crate::sd_client::presets::on_capture_state(sd.inner(), settings.inner(), live);
    }
    let _ = app.emit(EVENT_CAPTURE_STATE, CaptureStateEvent { running, source });
}

pub(crate) fn emit_replay_opened(app: &Engine, info: &crate::replay::ReplayInfo) {
    let _ = app.emit(EVENT_REPLAY_OPENED, info);
}

pub(crate) fn emit_replay_closed(app: &Engine, closed: &crate::replay::ReplayClosed) {
    let _ = app.emit(EVENT_REPLAY_CLOSED, closed);
}

fn emit_clients(app: &Engine, method: Option<&str>, force: bool) {
    let state = app.state::<AutomationState>();
    if let Some(method) = method {
        if let Ok(mut last) = state.last_method.lock() {
            *last = Some(method.to_string());
        }
    }
    if !force {
        let due = state
            .last_emit
            .lock()
            .map(|last| last.is_none_or(|instant| instant.elapsed() >= Duration::from_millis(250)))
            .unwrap_or(true);
        if !due {
            return;
        }
    }
    let count = state.clients.load(Ordering::Acquire);
    let last_method = state.last_method.lock().ok().and_then(|last| last.clone());
    let _ = app.emit(
        EVENT_AUTOMATION_CLIENTS,
        AutomationClientsEvent { count, last_method },
    );
    if let Ok(mut last_emit) = state.last_emit.lock() {
        *last_emit = Some(Instant::now());
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn au_002_non_loopback_bind_requires_token_and_allowlist() {
        let mut config = AutomationConfig {
            bind: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port: 5555,
            token: None,
            allowlist: Vec::new(),
        };
        assert!(validate_bind(&config).unwrap_err().contains("token"));
        config.token = Some("x".repeat(32));
        assert!(validate_bind(&config).unwrap_err().contains("allowlist"));
        config.allowlist.push(IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert!(validate_bind(&config).is_ok());
    }
}
