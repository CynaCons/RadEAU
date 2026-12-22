//! DM-001..DM-005: the one-click demo and files dropped on the window.
//!
//! The demo runs the companion simulator inside this process (no terminal,
//! no second binary, so it works from the AppImage alone) and makes the
//! embedded sensor-fusion catalog active. The WebView then starts a
//! "Simulator link" capture on the returned address and plots signals.

use radeau_engine::{catalog::CatalogState, Engine};
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

/// The simulator's usual ports; a taken port falls back to a free one.
const MONITOR_PORT: u16 = 5560;
const CONTROL_PORT: u16 = 5561;

/// Started once, on the first demo; it lives until the app exits.
static SIM: Mutex<Option<ecu_netsim::Embedded>> = Mutex::new(None);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DemoInfo {
    /// The address for the "Simulator link" capture source.
    pub sim_addr: String,
    /// The simulator's control channel (stop_offer, clock_step, ...), if bound.
    pub control_addr: Option<String>,
    /// True when this call started the simulator (false: already running).
    pub started: bool,
}

/// Starts the in-process simulator unless it already runs; true when this
/// call started it.
fn start_sim_once(monitor_port: u16) -> Result<(bool, DemoInfo), String> {
    let mut sim = SIM.lock().map_err(|_| "demo simulator state poisoned")?;
    let started = sim.is_none();
    if started {
        let embedded = ecu_netsim::spawn_embedded(monitor_port, CONTROL_PORT)
            .map_err(|e| format!("could not start the demo simulator: {e}"))?;
        radeau_engine::log::log(
            radeau_engine::log::Level::Info,
            "demo",
            "demo simulator started",
            serde_json::json!({
                "monitor": embedded.monitor.to_string(),
                "control": embedded.control.map(|a| a.to_string()),
            }),
        );
        *sim = Some(embedded);
    }
    let running = sim.as_ref().expect("set above");
    Ok((
        started,
        DemoInfo {
            sim_addr: running.monitor.to_string(),
            control_addr: running.control.map(|a| a.to_string()),
            started,
        },
    ))
}

/// DM-001: starts the in-process simulator (once) and loads its catalog.
#[tauri::command]
pub fn demo_start(engine: tauri::State<'_, Engine>) -> Result<DemoInfo, String> {
    engine
        .state::<CatalogState>()
        .use_embedded(engine.inner())?;
    engine
        .state::<CatalogState>()
        .use_demo_databases(engine.inner())?;
    start_sim_once(MONITOR_PORT).map(|(_, info)| info)
}

/// DM-006: a Simulator link capture on a loopback address where nothing
/// listens starts the in-process simulator there first, so the source the
/// demo left in the settings still works after a restart. True when the
/// simulator was started by this call.
pub fn ensure_for_sim_link(addr: &str) -> bool {
    let Ok(addr) = addr.parse::<std::net::SocketAddr>() else {
        return false;
    };
    if !addr.ip().is_loopback() || SIM.lock().map(|s| s.is_some()).unwrap_or(true) {
        return false;
    }
    if std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(300)).is_ok() {
        return false; // a standalone simulator (or something else) answers there
    }
    matches!(start_sim_once(addr.port()), Ok((true, _)))
}

/// DM-004: the largest file the window accepts by drop (it is read into
/// memory once); bigger files go through Recorder › Replay › Browse.
pub const DROP_MAX_BYTES: usize = 512 * 1024 * 1024;

/// DM-004: keeps a file dropped on the window under `<app data>/dropped/` and
/// returns its path, so the existing path-based import and replay open it.
/// The body is the raw file; header `x-file-name` its name.
#[tauri::command]
pub fn dropped_file_save(
    engine: tauri::State<'_, Engine>,
    request: tauri::ipc::Request<'_>,
) -> Result<String, String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("expected the file's bytes".into());
    };
    let name = request
        .headers()
        .get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let dir = engine
        .paths()
        .app_data_dir
        .clone()
        .ok_or("no app data folder to keep the dropped file in")?
        .join("dropped");
    save_dropped(&dir, name, bytes).map(|p| p.to_string_lossy().into_owned())
}

/// The file name kept: letters, digits, `.`, `-`, `_` (others become `_`),
/// at most 120 characters, never empty or a dot name.
fn safe_name(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned: String = cleaned
        .chars()
        .rev()
        .take(120)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    (!cleaned.trim_matches('.').is_empty()).then_some(cleaned)
}

fn save_dropped(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let name = safe_name(name).ok_or("the dropped file has no usable name")?;
    if bytes.len() > DROP_MAX_BYTES {
        return Err(format!(
            "{name} is larger than {} MiB: open it from Recorder › Replay instead",
            DROP_MAX_BYTES / (1024 * 1024)
        ));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(name);
    std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// DM-004: names are kept inside the folder and readable.
    #[test]
    fn dm_004_safe_names() {
        assert_eq!(safe_name("trace.pcapng").as_deref(), Some("trace.pcapng"));
        assert_eq!(safe_name("../../etc/passwd").as_deref(), Some("passwd"));
        assert_eq!(
            safe_name("C:\\x\\my trace (1).pcap").as_deref(),
            Some("my_trace__1_.pcap")
        );
        assert_eq!(safe_name(".."), None);
        assert_eq!(safe_name(""), None);
        assert!(safe_name(&format!("{}.arxml", "a".repeat(300)))
            .unwrap()
            .ends_with(".arxml"));
    }

    /// DM-004: the file is written under the folder and can be read back.
    #[test]
    fn dm_004_saves_under_dropped_folder() {
        let dir = std::env::temp_dir().join(format!("radeau-drop-{}", std::process::id()));
        let path = save_dropped(&dir, "a/b/demo.arxml", b"<AUTOSAR/>").unwrap();
        assert_eq!(path, dir.join("demo.arxml"));
        assert_eq!(std::fs::read(&path).unwrap(), b"<AUTOSAR/>");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// DM-006: a Simulator link on a silent loopback port starts the
    /// in-process simulator there once; a second call starts nothing.
    #[test]
    fn dm_006_sim_link_on_a_silent_loopback_port_starts_the_simulator() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let addr = format!("127.0.0.1:{port}");
        assert!(!ensure_for_sim_link("192.0.2.1:5560"), "not loopback");
        assert!(!ensure_for_sim_link("not an address"));
        assert!(ensure_for_sim_link(&addr), "started on the silent port");
        std::net::TcpStream::connect(&addr).expect("the simulator listens there");
        assert!(!ensure_for_sim_link(&addr), "already running");
    }

    /// DM-001: the embedded simulator answers on its monitor link.
    #[test]
    fn dm_001_embedded_simulator_listens() {
        let sim = ecu_netsim::spawn_embedded(0, 0).expect("simulator starts");
        assert!(sim.monitor.ip().is_loopback());
        let stream = std::net::TcpStream::connect(sim.monitor).expect("monitor link accepts");
        drop(stream);
        sim.stop();
    }
}
