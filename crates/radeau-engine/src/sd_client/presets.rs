//! SC-011..SC-014: named subscription sets ("presets") and the client's
//! options (default set, start with session).
//!
//! A set is a JSON file in `<config dir>/sd-subscription-presets/`, the
//! same text as `sd_client_set`'s `config` without `localIp`: the local
//! address belongs to this PC, so a set moves between PCs and loading one
//! keeps the address typed here. Loading copies the set into the working
//! list (`settings.json` › `sdClient`), which stays the list Start uses.
//! The set marked default is loaded into the working list at each start.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{parse_config, SdClientConfig, SdClientState};
use crate::settings::{preset_name, write_atomic, SettingsState};

const DIR: &str = "sd-subscription-presets";

/// `settings.json` › `sdClientOptions` (SC-013, SC-014, VU-039).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SdClientOptions {
    /// SC-014: start the client with each live capture session, stop it
    /// when that session ends.
    pub start_with_session: bool,
    /// SC-013: the set loaded into the working list at each start.
    pub default_preset: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SdPresetInfo {
    pub name: String,
    pub path: String,
    pub subscriptions: usize,
    pub modified_ms: Option<u64>,
    /// Why the file does not load, when it does not.
    pub error: Option<String>,
}

fn dir(settings: &SettingsState) -> Result<PathBuf, String> {
    settings
        .dir()
        .map(|d| d.join(DIR))
        .ok_or_else(|| "settings directory unavailable".into())
}

fn path_of(settings: &SettingsState, name: &str) -> Result<PathBuf, String> {
    let name = preset_name(name)?;
    Ok(dir(settings)?.join(format!("{name}.json")))
}

/// A set's text: the config without the local address, ids in hex.
fn set_text(config: &SdClientConfig) -> Result<String, String> {
    let mut v = serde_json::to_value(config).map_err(|e| e.to_string())?;
    if let Some(o) = v.as_object_mut() {
        o.remove("localIp");
    }
    serde_json::to_string_pretty(&v).map_err(|e| e.to_string())
}

fn read_set(path: &Path) -> Result<SdClientConfig, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("not JSON: {e}"))?;
    parse_config(&v).map_err(|p| p.join("; "))
}

fn info(path: &Path) -> Option<SdPresetInfo> {
    let name = path.file_stem()?.to_string_lossy().into_owned();
    let modified_ms = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|d| u64::try_from(d.as_millis()).ok());
    let (subscriptions, error) = match read_set(path) {
        Ok(c) => (c.subscriptions.len(), None),
        Err(e) => (0, Some(e)),
    };
    Some(SdPresetInfo {
        name,
        path: path.display().to_string(),
        subscriptions,
        modified_ms,
        error,
    })
}

/// SC-011: the saved sets, by name (case-insensitive).
pub fn list(settings: &SettingsState) -> Result<Vec<SdPresetInfo>, String> {
    let Ok(entries) = std::fs::read_dir(dir(settings)?) else {
        return Ok(Vec::new());
    };
    let mut out: Vec<SdPresetInfo> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| info(&p))
        .collect();
    out.sort_by_key(|p| p.name.to_lowercase());
    Ok(out)
}

fn exists_err(name: &str) -> String {
    format!("a subscription set named '{}' exists", name.trim())
}

/// SC-011: saves the working list as a set.
pub fn save(settings: &SettingsState, name: &str, overwrite: bool) -> Result<SdPresetInfo, String> {
    let path = path_of(settings, name)?;
    if path.exists() && !overwrite {
        return Err(exists_err(name));
    }
    write_atomic(&path, &set_text(&settings.get().sd_client)?)?;
    info(&path).ok_or_else(|| "set written but unreadable".into())
}

/// SC-011: copies a set into the working list; the local address stays.
pub fn load(settings: &SettingsState, name: &str) -> Result<(), String> {
    let path = path_of(settings, name)?;
    if !path.is_file() {
        return Err(format!("no subscription set named '{}'", name.trim()));
    }
    let set = read_set(&path)?;
    settings.update(|s| {
        s.sd_client = SdClientConfig {
            local_ip: s.sd_client.local_ip.clone(),
            ..set
        };
    })
}

/// SC-011: deletes a set; a deleted default is no longer the default.
pub fn delete(settings: &SettingsState, name: &str) -> Result<(), String> {
    let path = path_of(settings, name)?;
    std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let name = name.trim().to_string();
    settings.update(|s| {
        if s.sd_client_options.default_preset.as_deref() == Some(name.as_str()) {
            s.sd_client_options.default_preset = None;
        }
    })
}

/// SC-012: adds a set file from anywhere on disk (checked like a set; a bad
/// one adds nothing). The name defaults to the file's name.
pub fn import(
    settings: &SettingsState,
    path: &str,
    name: Option<&str>,
    overwrite: bool,
) -> Result<SdPresetInfo, String> {
    let src = Path::new(path);
    let set = read_set(src).map_err(|e| format!("{path}: {e}"))?;
    let stem = src
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = name.map_or(stem.as_str(), str::trim);
    let dest = path_of(settings, name).map_err(|e| {
        if name.is_empty() {
            e
        } else {
            format!("'{name}' cannot be a set name: {e}; give one")
        }
    })?;
    if dest.exists() && !overwrite {
        return Err(exists_err(name));
    }
    write_atomic(&dest, &set_text(&set)?)?;
    info(&dest).ok_or_else(|| "set written but unreadable".into())
}

/// SC-012: writes a set (or, without a name, the working list) to `path`.
pub fn export(settings: &SettingsState, name: Option<&str>, path: &str) -> Result<Value, String> {
    let config = match name {
        Some(n) => {
            let p = path_of(settings, n)?;
            if !p.is_file() {
                return Err(format!("no subscription set named '{}'", n.trim()));
            }
            read_set(&p)?
        }
        None => settings.get().sd_client,
    };
    let text = set_text(&config)?;
    std::fs::write(path, &text).map_err(|e| format!("{path}: {e}"))?;
    Ok(json!({ "path": path, "subscriptions": config.subscriptions.len(), "bytes": text.len() }))
}

/// SC-013, SC-014: sets the options given; a default must be a saved set.
pub fn set_options(
    settings: &SettingsState,
    start_with_session: Option<bool>,
    default_preset: Option<Option<String>>,
) -> Result<SdClientOptions, String> {
    let default_preset = match default_preset {
        Some(Some(n)) => {
            let name = preset_name(&n)?.to_string();
            if !path_of(settings, &name)?.is_file() {
                return Err(format!("no subscription set named '{name}'"));
            }
            Some(Some(name))
        }
        other => other,
    };
    settings.update(|s| {
        if let Some(on) = start_with_session {
            s.sd_client_options.start_with_session = on;
        }
        if let Some(d) = default_preset {
            s.sd_client_options.default_preset = d;
        }
    })?;
    Ok(settings.get().sd_client_options)
}

/// SC-013: at start, the default set replaces the working list. A set that
/// is gone or does not read leaves the list as saved and says why.
pub fn restore_default(settings: &SettingsState) -> Option<String> {
    let name = settings.get().sd_client_options.default_preset?;
    match load(settings, &name) {
        Ok(()) => {
            crate::log::log(
                crate::log::Level::Info,
                "sd_client",
                "default subscription set loaded",
                json!({ "name": name }),
            );
            None
        }
        Err(e) => Some(format!(
            "The default subscription set '{name}' could not be loaded: {e}. The last list is shown."
        )),
    }
}

/// SC-014: a live capture session started (`Some`) or ended (`None`).
/// Starts the client when the option is on and it is not running; stops
/// it at the session's end only when the session started it.
pub fn on_capture_state(
    state: &SdClientState,
    settings: &SettingsState,
    live_session: Option<bool>,
) {
    use std::sync::atomic::Ordering;
    match live_session {
        Some(true) => {
            if !settings.get().sd_client_options.start_with_session || state.is_running() {
                return;
            }
            let result = state.start(&settings.get().sd_client);
            let note = match &result {
                Ok(_) => None,
                Err(e) => Some(format!("Not started with the capture: {e}")),
            };
            state.by_session.store(result.is_ok(), Ordering::Release);
            if let Some(n) = &note {
                crate::log::log(
                    crate::log::Level::Warn,
                    "sd_client",
                    "not started with the capture",
                    json!({ "error": n }),
                );
            }
            if let Ok(mut s) = state.session_note.lock() {
                *s = note;
            }
        }
        // A file, simulator or stub session: nothing to subscribe on.
        Some(false) => {}
        None => {
            if state.by_session.swap(false, Ordering::AcqRel) {
                state.stop();
            }
        }
    }
}
