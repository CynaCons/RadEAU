//! Settings that stick between starts (VU-031) and saved rest-bus presets
//! (RB-024, RB-025).
//!
//! One JSON file, `settings.json`, in the app config directory holds what the
//! core restores at start: the capture source (owned by the WebView, stored
//! opaquely), the rest-bus target of the last start, the last loaded rest-bus
//! config, the last imported network description and the last imported
//! diagnostic database (ODX-D / DEXT). A rest-bus config that
//! has no file of its own (built from the catalog, sent inline) is kept as a
//! snapshot next to it, `restbus-last.json`, refreshed after each edit.
//! Presets are plain rest-bus config files in `restbus-presets/`.
//!
//! VU-038..041: the same file holds every other user setting. `ui` is the
//! WebView's section (panel and column widths, renderer, frame-rate limit,
//! view choices), stored opaquely like the capture source; `plot` is the
//! Signals view's plotted signals, restored after the network description.
//! `autosave` (default on) governs every write: off, changes are kept in
//! memory only and the file stays as it was last saved while on.
use crate::restbus::{RestbusState, RestbusTarget};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const SETTINGS_FILE: &str = "settings.json";
const SNAPSHOT_FILE: &str = "restbus-last.json";
const PRESETS_DIR: &str = "restbus-presets";
const MAX_PRESET_NAME: usize = 64;

/// How the last rest-bus config is brought back at start.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum LastKind {
    /// Reload the file it came from (a preset or a config the user opened).
    Path,
    /// The built-in example.
    Example,
    /// The snapshot in `restbus-last.json` (catalog-built or inline configs).
    Snapshot,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LastRestbus {
    pub kind: LastKind,
    /// The source label shown on the Rest-bus page; the file for `Path`.
    pub source: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RestbusSettings {
    /// Target of the last start.
    pub target: Option<RestbusTarget>,
    pub last: Option<LastRestbus>,
}

/// CP-033: where recordings go and when they rotate, chosen in
/// Settings › Recording, so a restart does not send them back to the default.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RecordingSettings {
    pub dir: Option<String>,
    pub rotate_mib: Option<u32>,
}

/// CN-025: one imported DBC file and the channels it applies to.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CanDatabaseFile {
    pub path: String,
    pub channels: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// VU-038: the app-bar autosave toggle. Off: nothing is written.
    pub autosave: bool,
    /// The capture source fields as the WebView sent them (sessionStore).
    pub capture: Option<serde_json::Value>,
    pub restbus: RestbusSettings,
    /// Last network description imported from a file.
    pub catalog_path: Option<String>,
    /// SP-038: the other files imported together with `catalog_path`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub catalog_more: Vec<String>,
    /// VU-037: last diagnostic database (ODX-D / DEXT) imported from a file.
    pub diag_db_path: Option<String>,
    /// CN-025: the DBC files imported, with their channel choice.
    pub can_databases: Vec<CanDatabaseFile>,
    pub recording: RecordingSettings,
    /// DG-007, DG-008: DoIP tester connections and the remote-client gate.
    pub doip: DoipSettings,
    /// SC-001: the SOME/IP-SD client's local address and subscriptions.
    pub sd_client: crate::sd_client::SdClientConfig,
    /// SC-013, SC-014: the default subscription set and "start with session".
    pub sd_client_options: crate::sd_client::SdClientOptions,
    /// VU-040: the Signals view's plotted signals, panes, colours and
    /// visibility, as the view last reported them.
    pub plot: Option<crate::plot::PlotLayout>,
    /// VU-039: the WebView's settings, key -> value, owned by the WebView
    /// (src/runtime/uiSettings.ts lists every key).
    pub ui: std::collections::BTreeMap<String, serde_json::Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            autosave: true,
            capture: None,
            restbus: RestbusSettings::default(),
            catalog_path: None,
            catalog_more: Vec::new(),
            diag_db_path: None,
            can_databases: Vec::new(),
            recording: RecordingSettings::default(),
            doip: DoipSettings::default(),
            sd_client: crate::sd_client::SdClientConfig::default(),
            sd_client_options: crate::sd_client::SdClientOptions::default(),
            plot: None,
            ui: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct DoipSettings {
    /// DG-008: each named connection's config as `doip_connect` resolved it;
    /// restored at start, never auto-connected.
    pub connections: std::collections::BTreeMap<String, serde_json::Value>,
    /// DG-007: Settings › Automation › "Allow diagnostics from remote clients".
    pub allow_remote_clients: bool,
}

/// What `settings_get` returns: the stored settings plus what failed to come
/// back at this start, so the UI can say so instead of looking empty.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    #[serde(flatten)]
    pub settings: Settings,
    pub dir: Option<String>,
    pub restore_notes: Vec<String>,
    /// VU-041: when `settings.json` was last written (ms since the epoch);
    /// null before the first save.
    pub saved_at_ms: Option<u64>,
}

#[derive(Default)]
pub struct SettingsState {
    dir: Mutex<Option<PathBuf>>,
    data: Mutex<Settings>,
    notes: Mutex<Vec<String>>,
    write_turn: Mutex<()>,
}

fn s_log(level: crate::log::Level, message: &str, data: serde_json::Value) {
    #[cfg(not(test))]
    crate::log::log(level, "settings", message, data);
    #[cfg(test)]
    let _ = (level, message, data);
}

/// Write via a temporary file and rename, so a crash never leaves half a file.
pub(crate) fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

impl SettingsState {
    /// VU-031: reads `settings.json` from `dir`. A missing file is a first
    /// start; an unreadable one is logged and replaced on the next save.
    pub fn init(&self, dir: PathBuf) {
        let path = dir.join(SETTINGS_FILE);
        let loaded = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Settings>(&text) {
                Ok(s) => s,
                Err(e) => {
                    s_log(
                        crate::log::Level::Warn,
                        "settings file unreadable, starting from defaults",
                        serde_json::json!({ "path": path.display().to_string(), "error": e.to_string() }),
                    );
                    Settings::default()
                }
            },
            Err(_) => Settings::default(),
        };
        if let Ok(mut d) = self.data.lock() {
            *d = loaded;
        }
        if let Ok(mut d) = self.dir.lock() {
            *d = Some(dir);
        }
    }

    pub fn dir(&self) -> Option<PathBuf> {
        self.dir.lock().ok().and_then(|d| d.clone())
    }

    pub fn get(&self) -> Settings {
        self.data.lock().map(|d| d.clone()).unwrap_or_default()
    }

    pub fn view(&self) -> SettingsView {
        SettingsView {
            settings: self.get(),
            dir: self.dir().map(|d| d.display().to_string()),
            restore_notes: self.notes.lock().map(|n| n.clone()).unwrap_or_default(),
            saved_at_ms: self.saved_at_ms(),
        }
    }

    /// VU-041: the file's modification time.
    pub fn saved_at_ms(&self) -> Option<u64> {
        let path = self.dir()?.join(SETTINGS_FILE);
        let modified = std::fs::metadata(path).ok()?.modified().ok()?;
        modified
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_millis() as u64)
    }

    pub fn autosave(&self) -> bool {
        self.data.lock().map(|d| d.autosave).unwrap_or(true)
    }

    /// Writes the current state. Writers take turns and each serialises the
    /// state when its turn comes, so the file always ends with the latest.
    fn write_now(&self) -> Result<(), String> {
        let _turn = self.write_turn.lock().map_err(|_| "settings poisoned")?;
        let text = {
            let d = self.data.lock().map_err(|_| "settings poisoned")?;
            serde_json::to_string_pretty(&*d).map_err(|e| e.to_string())?
        };
        let Some(dir) = self.dir() else {
            return Ok(());
        };
        write_atomic(&dir.join(SETTINGS_FILE), &text)
    }

    /// VU-038: the app-bar toggle. Off writes once (the toggle's own state,
    /// over what was saved while on); on writes the current state at once,
    /// with the rest-bus snapshot when the config comes back from one.
    pub fn set_autosave(&self, on: bool, restbus: Option<&RestbusState>) -> Result<(), String> {
        {
            let mut d = self.data.lock().map_err(|_| "settings poisoned")?;
            d.autosave = on;
        }
        if on {
            let snapshot = matches!(
                self.get().restbus.last,
                Some(LastRestbus {
                    kind: LastKind::Snapshot,
                    ..
                })
            );
            if let (true, Some(restbus)) = (snapshot, restbus) {
                self.write_snapshot(restbus);
            }
        }
        s_log(
            crate::log::Level::Info,
            "autosave",
            serde_json::json!({ "on": on }),
        );
        self.write_now()
    }

    /// VU-039: merges the WebView's changed keys into `ui`; a null value
    /// removes the key (back to its default).
    pub fn set_ui(
        &self,
        patch: std::collections::BTreeMap<String, serde_json::Value>,
    ) -> Result<(), String> {
        self.update(|s| {
            for (k, v) in patch {
                if v.is_null() {
                    s.ui.remove(&k);
                } else {
                    s.ui.insert(k, v);
                }
            }
        })
    }

    /// VU-040: the plotted signals as the view reported them.
    pub fn remember_plot(&self, layout: crate::plot::PlotLayout) {
        self.save_or_log(|s| s.plot = Some(layout));
    }

    /// VU-041: Settings › Saved settings › Reset to defaults. Every saved
    /// setting is forgotten (autosave back on) and the file rewritten; the
    /// rest-bus snapshot goes too. Presets are files of their own and stay.
    /// What is loaded now stays loaded until the app closes.
    pub fn reset(&self) -> Result<(), String> {
        {
            let mut d = self.data.lock().map_err(|_| "settings poisoned")?;
            *d = Settings::default();
        }
        if let Some(dir) = self.dir() {
            let _ = std::fs::remove_file(dir.join(SNAPSHOT_FILE));
        }
        s_log(
            crate::log::Level::Info,
            "settings reset",
            serde_json::json!({}),
        );
        self.write_now()
    }

    fn note(&self, text: String) {
        s_log(
            crate::log::Level::Warn,
            "not restored",
            serde_json::json!({ "note": text }),
        );
        if let Ok(mut n) = self.notes.lock() {
            n.push(text);
        }
    }

    /// Applies `f` and writes the file when anything changed.
    pub fn update(&self, f: impl FnOnce(&mut Settings)) -> Result<(), String> {
        let changed = {
            let mut d = self.data.lock().map_err(|_| "settings poisoned")?;
            let before = d.clone();
            f(&mut d);
            *d != before
        };
        // VU-038: autosave off keeps the change for this run only.
        if !changed || !self.autosave() {
            return Ok(());
        }
        self.write_now()
    }

    fn save_or_log(&self, f: impl FnOnce(&mut Settings)) {
        if let Err(e) = self.update(f) {
            s_log(
                crate::log::Level::Warn,
                "settings not saved",
                serde_json::json!({ "error": e }),
            );
        }
    }

    // ------------------------------------------------------------ remember

    pub fn remember_capture(&self, capture: serde_json::Value) -> Result<(), String> {
        self.update(|s| s.capture = Some(capture))
    }

    pub fn remember_target(&self, target: &RestbusTarget) {
        self.save_or_log(|s| s.restbus.target = Some(target.clone()));
    }

    pub fn remember_recording_dir(&self, dir: &str) {
        self.save_or_log(|s| s.recording.dir = Some(dir.to_string()));
    }

    pub fn remember_rotate_mib(&self, mib: u32) {
        self.save_or_log(|s| s.recording.rotate_mib = Some(mib));
    }

    /// CP-033: the recordings directory and rotation size come back as they
    /// were set; a directory that cannot be created any more is reported
    /// and the default stays.
    pub fn restore_recording(&self, recording: &crate::recording::RecordingState) {
        let stored = self.get().recording;
        if let Some(mib) = stored.rotate_mib.filter(|mib| *mib > 0) {
            recording.set_rotate_mib(mib);
        }
        if let Some(dir) = stored.dir {
            if let Err(e) = recording.set_dir(dir.clone()) {
                self.note(format!(
                    "The recordings folder {dir} is not usable ({e}); recordings go to {} instead",
                    recording.dir_path().display()
                ));
            }
        }
    }

    pub fn remember_catalog(&self, path: &str) {
        self.remember_catalogs(&[path.to_string()]);
    }

    /// SP-038: the files of one description, restored together.
    pub fn remember_catalogs(&self, paths: &[String]) {
        self.save_or_log(|s| {
            s.catalog_path = paths.first().cloned();
            s.catalog_more = paths.iter().skip(1).cloned().collect();
        });
    }

    /// What `catalog_import` over the automation port remembers: a DBC file
    /// joins the CAN databases (CN-025) and leaves the remembered network
    /// description alone; anything else is the network description (VU-031).
    pub fn remember_import(
        &self,
        catalog: &crate::catalog::CatalogState,
        path: &str,
        imported: &crate::catalog::CatalogImport,
    ) {
        if imported.database_id().is_some() {
            self.remember_databases(catalog.database_files());
        } else {
            self.remember_catalog(path);
        }
    }

    /// CN-025: the CAN databases imported again at the next start.
    pub fn remember_databases(&self, files: Vec<(String, Option<Vec<u8>>)>) {
        let files: Vec<CanDatabaseFile> = files
            .into_iter()
            .map(|(path, channels)| CanDatabaseFile { path, channels })
            .collect();
        self.save_or_log(|s| s.can_databases = files.clone());
    }

    /// VU-037: the diagnostic database file imported again at the next start.
    pub fn remember_diag_db(&self, path: &str) {
        self.save_or_log(|s| s.diag_db_path = Some(path.to_string()));
    }

    /// VU-031: records how the rest-bus config now loaded comes back at the
    /// next start: an unedited file is reloaded from its file, the example
    /// is the example, anything else (catalog-built, inline, edited) is
    /// snapshotted as it is now.
    pub fn remember_restbus(&self, restbus: &RestbusState) {
        self.remember_restbus_as(restbus, false);
    }

    fn remember_restbus_as(&self, restbus: &RestbusState, edited: bool) {
        let status = restbus.status();
        let Some(source) = status.source.filter(|_| status.loaded) else {
            self.save_or_log(|s| s.restbus.last = None);
            return;
        };
        let kind = if edited {
            LastKind::Snapshot
        } else if source == "example" {
            LastKind::Example
        } else if Path::new(&source).is_absolute() && Path::new(&source).is_file() {
            LastKind::Path
        } else {
            LastKind::Snapshot
        };
        if kind == LastKind::Snapshot {
            self.write_snapshot(restbus);
        }
        self.save_or_log(|s| s.restbus.last = Some(LastRestbus { kind, source }));
    }

    /// After a live edit or an added message: the config no longer matches
    /// its file or the example, so it comes back from a snapshot.
    pub fn restbus_edited(&self, restbus: &RestbusState) {
        self.remember_restbus_as(restbus, true);
    }

    fn write_snapshot(&self, restbus: &RestbusState) {
        if !self.autosave() {
            return;
        }
        let (Some(dir), Ok(text)) = (self.dir(), restbus.export()) else {
            return;
        };
        if let Err(e) = write_atomic(&dir.join(SNAPSHOT_FILE), &text) {
            s_log(
                crate::log::Level::Warn,
                "rest-bus snapshot not saved",
                serde_json::json!({ "error": e }),
            );
        }
    }

    // ------------------------------------------------------------ restore

    /// VU-031: brings the last rest-bus config back. Failures become notes.
    pub fn restore_restbus(&self, restbus: &RestbusState) {
        let Some(last) = self.get().restbus.last else {
            return;
        };
        let result = match last.kind {
            LastKind::Example => restbus
                .load(radeau_restbus::EXAMPLE_CONFIG, "example".into())
                .map_err(|p| problems_text(&p)),
            LastKind::Path => std::fs::read_to_string(&last.source)
                .map_err(|e| format!("{}: {e}", last.source))
                .and_then(|text| {
                    restbus
                        .load(&text, last.source.clone())
                        .map_err(|p| problems_text(&p))
                }),
            LastKind::Snapshot => self
                .dir()
                .ok_or_else(|| "no settings directory".to_string())
                .and_then(|d| {
                    let p = d.join(SNAPSHOT_FILE);
                    std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))
                })
                .and_then(|text| {
                    restbus
                        .load(&text, last.source.clone())
                        .map_err(|p| problems_text(&p))
                }),
        };
        match result {
            Ok(_) => s_log(
                crate::log::Level::Info,
                "rest-bus config restored",
                serde_json::json!({ "source": last.source }),
            ),
            Err(e) => self.note(format!(
                "The last rest-bus config ({}) could not be loaded: {e}",
                last.source
            )),
        }
    }

    /// VU-031: re-imports the last network description file.
    pub fn restore_catalog(&self, catalog: &crate::catalog::CatalogState) -> bool {
        let stored = self.get();
        let Some(path) = stored.catalog_path else {
            return false;
        };
        let more = stored.catalog_more;
        match catalog.import_blocking(crate::catalog::ImportParams {
            path: more.is_empty().then(|| path.clone()),
            text: None,
            paths: (!more.is_empty()).then(|| [vec![path.clone()], more].concat()),
        }) {
            Ok(_) => {
                s_log(
                    crate::log::Level::Info,
                    "network description restored",
                    serde_json::json!({ "path": path }),
                );
                true
            }
            Err(e) => {
                let e = e.strip_prefix(&format!("{path}: ")).unwrap_or(&e);
                self.note(format!(
                    "The last network description ({path}) could not be imported: {e}"
                ));
                true
            }
        }
    }

    /// CN-025: re-imports the DBC files. One that is gone becomes a restore
    /// note and the others load.
    pub fn restore_databases(&self, catalog: &crate::catalog::CatalogState) -> bool {
        let files = self.get().can_databases;
        for file in &files {
            let added = std::fs::read(&file.path)
                .map_err(|e| e.to_string())
                .and_then(|bytes| catalog.add_database(&file.path, &bytes));
            match added {
                Ok(out) => {
                    if let (Some(db), Some(channels)) = (out.database_id(), &file.channels) {
                        let _ = catalog.change_database(
                            db,
                            crate::catalog::DatabaseChange::Channels(Some(channels.clone())),
                        );
                    }
                }
                Err(e) => self.note(format!(
                    "The CAN database ({}) could not be imported: {e}",
                    file.path
                )),
            }
        }
        !files.is_empty()
    }

    /// VU-037: re-imports the last diagnostic database file. A file that is
    /// gone or no longer imports becomes a restore note; the path is kept so
    /// that a file put back (a remounted share) comes back at the next start.
    pub fn restore_diag_db(&self, diagdb: &crate::diagdb::DiagDbState) -> bool {
        let Some(path) = self.get().diag_db_path else {
            return false;
        };
        match diagdb.import_blocking(crate::diagdb::ImportParams { path: path.clone() }) {
            Ok(_) => s_log(
                crate::log::Level::Info,
                "diagnostic database restored",
                serde_json::json!({ "path": path }),
            ),
            Err(e) => {
                let e = e.strip_prefix(&format!("{path}: ")).unwrap_or(&e);
                self.note(format!(
                    "The last diagnostic database ({path}) could not be imported: {e}"
                ))
            }
        }
        true
    }

    // ------------------------------------------------------------ presets

    fn presets_dir(&self) -> Result<PathBuf, String> {
        self.dir()
            .map(|d| d.join(PRESETS_DIR))
            .ok_or_else(|| "settings directory unavailable".into())
    }

    /// RB-024: the saved presets, by name.
    pub fn presets(&self) -> Result<Vec<PresetInfo>, String> {
        let dir = self.presets_dir()?;
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Ok(Vec::new());
        };
        let mut out: Vec<PresetInfo> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .filter_map(|p| preset_info(&p))
            .collect();
        out.sort_by_key(|p| p.name.to_lowercase());
        Ok(out)
    }

    pub fn preset_path(&self, name: &str) -> Result<PathBuf, String> {
        let name = preset_name(name)?;
        Ok(self.presets_dir()?.join(format!("{name}.json")))
    }

    /// RB-024: saves the rest-bus as edited (live edits and added messages).
    pub fn save_preset(
        &self,
        restbus: &RestbusState,
        name: &str,
        overwrite: bool,
    ) -> Result<PresetInfo, String> {
        let path = self.preset_path(name)?;
        if path.exists() && !overwrite {
            return Err(format!("a preset named '{}' exists", name.trim()));
        }
        let text = restbus.export()?;
        write_atomic(&path, &text)?;
        preset_info(&path).ok_or_else(|| "preset written but unreadable".into())
    }

    /// RB-024: loads a preset; it then is the last config (by its file).
    pub fn load_preset(
        &self,
        restbus: &RestbusState,
        name: &str,
    ) -> Result<crate::restbus::RestbusStatus, String> {
        let path = self.preset_path(name)?;
        if !path.is_file() {
            return Err(format!("no preset named '{}'", name.trim()));
        }
        let status = crate::restbus::load_from(
            restbus,
            crate::restbus::RestbusLoadParams {
                path: Some(path.display().to_string()),
                text: None,
                example: false,
            },
        )?;
        self.remember_restbus(restbus);
        Ok(status)
    }

    /// RB-027: adds a rest-bus config file from anywhere on disk to the
    /// presets. The file is checked like a load; a bad one adds nothing. The
    /// name defaults to the file's name without `.json`. The text is copied
    /// as it is, so the preset is the file the user picked.
    pub fn import_preset(
        &self,
        path: &str,
        name: Option<&str>,
        overwrite: bool,
    ) -> Result<PresetInfo, String> {
        let src = Path::new(path);
        let text = std::fs::read_to_string(src).map_err(|e| format!("{path}: {e}"))?;
        radeau_restbus::parse(&text).map_err(|p| problems_text(&p))?;
        let stem = src
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = name.map_or(stem.as_str(), str::trim);
        let dest = self.preset_path(name).map_err(|e| {
            if name.is_empty() {
                e
            } else {
                format!("'{name}' cannot be a preset name: {e}; give one")
            }
        })?;
        if dest.exists() && !overwrite {
            return Err(format!("a preset named '{name}' exists"));
        }
        write_atomic(&dest, &text)?;
        preset_info(&dest).ok_or_else(|| "preset written but unreadable".into())
    }

    pub fn delete_preset(&self, name: &str) -> Result<(), String> {
        let path = self.preset_path(name)?;
        std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))
    }
}

fn problems_text(problems: &[radeau_restbus::Problem]) -> String {
    problems
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Preset names become file names: letters, digits, space, `-`, `_`, `.`;
/// no leading dot; at most 64 characters.
pub(crate) fn preset_name(name: &str) -> Result<&str, String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("give the preset a name".into());
    }
    if n.chars().count() > MAX_PRESET_NAME {
        return Err(format!(
            "a preset name has at most {MAX_PRESET_NAME} characters"
        ));
    }
    if n.starts_with('.')
        || !n
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
    {
        return Err("a preset name uses letters, digits, spaces, '-', '_' and '.'".into());
    }
    Ok(n)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetInfo {
    pub name: String,
    pub path: String,
    /// The config's own `name`.
    pub title: Option<String>,
    pub messages: usize,
    pub nodes: usize,
    /// Milliseconds since the Unix epoch.
    pub modified_ms: Option<u64>,
    /// Why the file does not load, when it does not.
    pub error: Option<String>,
}

fn preset_info(path: &Path) -> Option<PresetInfo> {
    let name = path.file_stem()?.to_string_lossy().into_owned();
    let modified_ms = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|d| u64::try_from(d.as_millis()).ok());
    let parsed = std::fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|t| radeau_restbus::parse(&t).map_err(|p| problems_text(&p)));
    let (title, messages, nodes, error) = match parsed {
        Ok(c) => (c.name, c.messages.len(), c.nodes.len(), None),
        Err(e) => (None, 0, 0, Some(e)),
    };
    Some(PresetInfo {
        name,
        path: path.display().to_string(),
        title,
        messages,
        nodes,
        modified_ms,
        error,
    })
}

/// VU-031: restore at start. The rest-bus config comes back at once; the
/// network description is parsed off the startup path and announced with
/// `catalog:state` when done.
pub fn restore_at_start(app: &crate::host::Engine) {
    let settings = app.state::<SettingsState>();
    settings.restore_restbus(app.state::<RestbusState>().inner());
    settings.restore_recording(app.state::<crate::recording::RecordingState>().inner());
    // SC-013: the default subscription set becomes the working list.
    if let Some(note) = crate::sd_client::presets::restore_default(&settings) {
        settings.note(note);
    }
    // VU-040 order: network description, diagnostic database, then the
    // plotted signals resolved against the restored catalog.
    let app = app.clone();
    std::thread::spawn(move || {
        let settings = app.state::<SettingsState>();
        let catalog = app.state::<crate::catalog::CatalogState>();
        let network = settings.restore_catalog(catalog.inner());
        if settings.restore_databases(catalog.inner()) || network {
            crate::catalog::emit_state(catalog.inner(), &app);
        }
        // VU-037: the diagnostic database, after the network description.
        let diagdb = app.state::<crate::diagdb::DiagDbState>();
        if settings.restore_diag_db(diagdb.inner()) {
            crate::diagdb::emit_state(diagdb.inner(), &app);
        }
        // DM-007: a saved plot of the demo's CAN signals needs its databases,
        // which are not remembered; they load at Start, too late for this.
        if demo_plot_to_restore(&settings.get()) && catalog.load_demo_databases().is_ok() {
            crate::catalog::emit_state(catalog.inner(), &app);
        }
        let missing = crate::plot::restore_at_start(&app);
        if !missing.is_empty() {
            settings.note(format!(
                "Plotted signals not in the network description any more: {}",
                missing.join(", ")
            ));
        }
    });
}

/// The remembered source is a simulator on this machine (the Try demo one)
/// and the saved plot holds a CAN signal of the demo's databases.
fn demo_plot_to_restore(settings: &Settings) -> bool {
    let capture = settings.capture.as_ref();
    let text = |key: &str| capture.and_then(|c| c.get(key)).and_then(|v| v.as_str());
    let loopback = text("simAddr")
        .and_then(|a| a.parse::<std::net::SocketAddr>().ok())
        .is_some_and(|a| a.ip().is_loopback());
    text("sourceKind") == Some("sim")
        && loopback
        && settings.plot.as_ref().is_some_and(|plot| {
            plot.panes.iter().flat_map(|p| &p.signals).any(|s| {
                s.service >= radeau_catalog::CAN_SOURCE_BASE
                    && crate::catalog::is_demo_database(&s.service_name)
            })
        })
}

// ---------------------------------------------------------------- commands

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PresetParams {
    pub name: String,
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PresetImportParams {
    /// The rest-bus config file to add.
    pub path: String,
    /// Preset name; default: the file name without `.json`.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportParams {
    /// Write the config here instead of returning its text (RB-028).
    #[serde(default)]
    pub path: Option<String>,
}

/// RB-025, RB-028: writes the rest-bus as edited to `path` and says how many
/// bytes went out.
pub fn export_to(restbus: &RestbusState, path: &str) -> Result<serde_json::Value, String> {
    if path.trim().is_empty() {
        return Err("give the file to write".into());
    }
    let text = restbus.export()?;
    write_atomic(Path::new(path), &text)?;
    Ok(serde_json::json!({ "path": path, "bytes": text.len() }))
}

pub fn settings_get(state: crate::host::State<'_, SettingsState>) -> SettingsView {
    state.view()
}

/// VU-039: the WebView's changed `ui` keys.
pub fn settings_set_ui(
    state: crate::host::State<'_, SettingsState>,
    patch: std::collections::BTreeMap<String, serde_json::Value>,
) -> Result<(), String> {
    state.set_ui(patch)
}

/// VU-038: the app-bar autosave toggle.
pub fn settings_set_autosave(
    state: crate::host::State<'_, SettingsState>,
    restbus: crate::host::State<'_, RestbusState>,
    on: bool,
) -> Result<SettingsView, String> {
    state.set_autosave(on, Some(&restbus))?;
    Ok(state.view())
}

/// VU-041: Settings › Saved settings › Reset to defaults.
pub fn settings_reset(
    state: crate::host::State<'_, SettingsState>,
) -> Result<SettingsView, String> {
    state.reset()?;
    Ok(state.view())
}

pub fn settings_set_capture(
    state: crate::host::State<'_, SettingsState>,
    capture: serde_json::Value,
) -> Result<(), String> {
    state.remember_capture(capture)
}

pub fn restbus_presets(
    state: crate::host::State<'_, SettingsState>,
) -> Result<Vec<PresetInfo>, String> {
    state.presets()
}

pub fn restbus_preset_save(
    state: crate::host::State<'_, SettingsState>,
    restbus: crate::host::State<'_, RestbusState>,
    params: PresetParams,
) -> Result<PresetInfo, String> {
    state.save_preset(&restbus, &params.name, params.overwrite)
}

pub fn restbus_preset_load(
    state: crate::host::State<'_, SettingsState>,
    restbus: crate::host::State<'_, RestbusState>,
    params: PresetParams,
) -> Result<crate::restbus::RestbusStatus, String> {
    state.load_preset(&restbus, &params.name)
}

pub fn restbus_preset_import(
    state: crate::host::State<'_, SettingsState>,
    params: PresetImportParams,
) -> Result<PresetInfo, String> {
    state.import_preset(&params.path, params.name.as_deref(), params.overwrite)
}

pub fn restbus_preset_delete(
    state: crate::host::State<'_, SettingsState>,
    params: PresetParams,
) -> Result<(), String> {
    state.delete_preset(&params.name)
}

/// RB-025: writes the rest-bus as edited to a file the user picked.
pub fn restbus_export_file(
    restbus: crate::host::State<'_, RestbusState>,
    path: String,
) -> Result<String, String> {
    export_to(&restbus, &path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::restbus::{CatalogAddParams, SenderParams, SetSignalParams};
    use radeau_restbus::SignalInput;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("radeau-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn catalog() -> radeau_catalog::Catalog {
        radeau_catalog::from_arxml_bytes(include_bytes!("../../../catalog/sensor-fusion.arxml"))
            .unwrap()
            .0
    }

    /// A working rest-bus as a user builds it: a catalog event with its own
    /// sender and destination, one signal edited and one cycle changed.
    fn built(state: &RestbusState, catalog: &radeau_catalog::Catalog) -> String {
        let service = &catalog.services[0];
        let event = service
            .events
            .iter()
            .find(|e| !e.signals.is_empty())
            .unwrap();
        let added = state
            .catalog_add(
                Some(catalog),
                &CatalogAddParams {
                    service: serde_json::json!(service.service_id),
                    event: serde_json::json!(event.event_id),
                    name: None,
                    node: None,
                    cycle_ms: Some(10.0),
                    dst: Some(radeau_restbus::config::Destination {
                        mac: Some("02:00:00:00:00:42".into()),
                        ip: Some("10.0.0.42".into()),
                        port: Some(30777),
                    }),
                    src_port: Some(30555),
                    enabled: None,
                    sender: Some(SenderParams {
                        mac: "02:00:00:00:00:07".into(),
                        ip: "10.0.0.7".into(),
                        name: Some("Radar".into()),
                    }),
                },
            )
            .unwrap();
        let signals = state.signals(Some(&added.message)).unwrap();
        let sig = signals[0]
            .signals
            .iter()
            .find(|s| s.source == "signal")
            .unwrap();
        state
            .set_signal(&SetSignalParams {
                name: added.message.clone(),
                signal: sig.name.clone(),
                value: SignalInput::Number(sig.max),
                pdu: None,
            })
            .unwrap();
        state
            .update(&crate::restbus::RestbusUpdate {
                name: added.message.clone(),
                enabled: None,
                cycle_ms: Some(20.0),
                payload: None,
                pdu: None,
            })
            .unwrap();
        added.message
    }

    #[test]
    fn cp_033_recordings_folder_and_rotation_survive_a_restart() {
        // CP-033: Settings › Recording survives a restart.
        let dir = tmp("recording");
        let chosen = dir.join("bench recordings");
        let settings = SettingsState::default();
        settings.init(dir.clone());
        settings.remember_recording_dir(chosen.to_str().unwrap());
        settings.remember_rotate_mib(64);

        let again = SettingsState::default();
        again.init(dir.clone());
        let recording = crate::recording::RecordingState::default();
        again.restore_recording(&recording);
        assert_eq!(recording.dir_path(), chosen);
        assert_eq!(recording.snapshot().rotate_mib, 64);
        assert!(again.view().restore_notes.is_empty());

        // A folder that cannot be created is reported; the default stays.
        let blocker = dir.join("a-file");
        std::fs::write(&blocker, b"x").unwrap();
        again.remember_recording_dir(blocker.join("sub").to_str().unwrap());
        let third = SettingsState::default();
        third.init(dir.clone());
        let recording = crate::recording::RecordingState::default();
        third.restore_recording(&recording);
        assert_ne!(recording.dir_path(), blocker.join("sub"));
        assert!(third.view().restore_notes[0].contains("not usable"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn restart_restores_target_and_catalog_built_config_vu_031() {
        // VU-031, RB-026: everything comes back after a restart; same frames.
        // Loads set the process-wide decode hints: one test at a time.
        let _bus = crate::restbus::test_bus_lock();
        let dir = tmp("restart");
        let cat = catalog();
        // First run.
        let settings = SettingsState::default();
        settings.init(dir.clone());
        let restbus = RestbusState::default();
        built(&restbus, &cat);
        settings.restbus_edited(&restbus);
        let target = RestbusTarget::Remote {
            address: "127.0.0.1:47801".into(),
        };
        settings.remember_target(&target);
        settings
            .remember_capture(
                serde_json::json!({ "sourceKind": "live", "liveInterfaceId": "eth1" }),
            )
            .unwrap();
        settings.remember_catalog("/data/net.arxml");
        let before = restbus.simulate(500_000_000);
        // Restart: new state from the same folder.
        let settings2 = SettingsState::default();
        settings2.init(dir.clone());
        let s = settings2.get();
        assert_eq!(s.restbus.target, Some(target));
        assert_eq!(s.capture.unwrap()["liveInterfaceId"], "eth1");
        assert_eq!(s.catalog_path.as_deref(), Some("/data/net.arxml"));
        assert_eq!(s.restbus.last.as_ref().unwrap().kind, LastKind::Snapshot);
        let restbus2 = RestbusState::default();
        settings2.restore_restbus(&restbus2);
        assert!(settings2.view().restore_notes.is_empty());
        let status = restbus2.status();
        assert!(status.loaded);
        assert_eq!(status.source.as_deref(), Some("catalog"));
        assert_eq!(status.messages[0].cycle_ms, 20.0);
        let after = restbus2.simulate(500_000_000);
        assert_eq!(before.len(), 26, "20 ms cycle over 500 ms");
        assert_eq!(before, after, "the same frames, byte for byte");
        // The sender and destination reach the wire.
        let f = &after[0];
        assert_eq!(&f[0..6], &[2, 0, 0, 0, 0, 0x42]);
        assert_eq!(&f[6..12], &[2, 0, 0, 0, 0, 7]);
        assert_eq!(&f[26..30], &[10, 0, 0, 7]);
        assert_eq!(&f[30..34], &[10, 0, 0, 42]);
        assert_eq!(u16::from_be_bytes([f[34], f[35]]), 30555);
        assert_eq!(u16::from_be_bytes([f[36], f[37]]), 30777);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn imported_arxml_and_diagnostic_database_come_back_vu_037() {
        // VU-031, VU-037: the network description and the diagnostic
        // database imported in one run are imported again at the next start;
        // a file that is gone becomes a note and the path is kept.
        let dir = tmp("imports");
        let root = format!("{}/../..", env!("CARGO_MANIFEST_DIR"));
        let arxml = dir.join("net.arxml");
        let pdx = dir.join("bcm.pdx");
        std::fs::copy(format!("{root}/catalog/sensor-fusion.arxml"), &arxml).unwrap();
        std::fs::copy(format!("{root}/fixtures/odx/synthetic-bcm.pdx"), &pdx).unwrap();
        let (arxml, pdx) = (arxml.display().to_string(), pdx.display().to_string());
        // First run: import both, as the app's import commands do.
        let settings = SettingsState::default();
        settings.init(dir.clone());
        let diagdb = crate::diagdb::DiagDbState::default();
        diagdb
            .import_blocking(crate::diagdb::ImportParams { path: pdx.clone() })
            .unwrap();
        settings.remember_catalog(&arxml);
        settings.remember_diag_db(&pdx);
        // Restart: fresh states from the same folder.
        let settings2 = SettingsState::default();
        settings2.init(dir.clone());
        assert_eq!(settings2.get().diag_db_path.as_deref(), Some(pdx.as_str()));
        let catalog2 = crate::catalog::CatalogState::default();
        let diagdb2 = crate::diagdb::DiagDbState::default();
        assert!(settings2.restore_catalog(&catalog2));
        assert!(settings2.restore_diag_db(&diagdb2));
        assert!(settings2.view().restore_notes.is_empty());
        let cat = serde_json::to_value(catalog2.status()).unwrap();
        assert_eq!(cat["source"], arxml.as_str());
        assert_eq!(cat["sourceKind"], "file");
        let db = serde_json::to_value(diagdb2.status()).unwrap();
        assert_eq!(db["loaded"], true);
        assert_eq!(db["source"], pdx.as_str());
        assert_eq!(db, serde_json::to_value(diagdb.status()).unwrap());
        // Both files gone: the app starts, says what did not come back,
        // and keeps the paths for when the files are back.
        std::fs::remove_file(&arxml).unwrap();
        std::fs::remove_file(&pdx).unwrap();
        let settings3 = SettingsState::default();
        settings3.init(dir.clone());
        let catalog3 = crate::catalog::CatalogState::default();
        let diagdb3 = crate::diagdb::DiagDbState::default();
        settings3.restore_catalog(&catalog3);
        settings3.restore_diag_db(&diagdb3);
        let notes = settings3.view().restore_notes;
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[0].contains("network description") && notes[0].contains(&arxml));
        assert!(notes[1].contains("diagnostic database") && notes[1].contains(&pdx));
        let db = serde_json::to_value(diagdb3.status()).unwrap();
        assert_eq!(db["loaded"], false);
        let last = db["lastError"].as_str().unwrap();
        assert_eq!(last.matches(pdx.as_str()).count(), 1, "{last}");
        assert_eq!(notes[1].matches(pdx.as_str()).count(), 1, "{}", notes[1]);
        assert_eq!(notes[0].matches(arxml.as_str()).count(), 1, "{}", notes[0]);
        assert_eq!(settings3.get().diag_db_path.as_deref(), Some(pdx.as_str()));
        assert_eq!(
            settings3.get().catalog_path.as_deref(),
            Some(arxml.as_str())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_and_example_configs_come_back_and_failures_are_noted_vu_031() {
        // VU-031: file, example, edited and failed restores.
        // Loads set the process-wide decode hints: one test at a time.
        let _bus = crate::restbus::test_bus_lock();
        let dir = tmp("file");
        let settings = SettingsState::default();
        settings.init(dir.clone());
        let file = dir.join("bench.json");
        std::fs::write(&file, radeau_restbus::EXAMPLE_CONFIG).unwrap();
        let restbus = RestbusState::default();
        crate::restbus::load_from(
            &restbus,
            crate::restbus::RestbusLoadParams {
                path: Some(file.display().to_string()),
                text: None,
                example: false,
            },
        )
        .unwrap();
        settings.remember_restbus(&restbus);
        let last = settings.get().restbus.last.unwrap();
        assert_eq!(last.kind, LastKind::Path);
        // Restored from its file.
        let again = RestbusState::default();
        settings.restore_restbus(&again);
        assert_eq!(again.status().source, Some(file.display().to_string()));
        // An edit makes it a snapshot (the file no longer matches).
        settings.restbus_edited(&restbus);
        assert_eq!(
            settings.get().restbus.last.unwrap().kind,
            LastKind::Snapshot
        );
        // Example.
        crate::restbus::load_from(
            &restbus,
            crate::restbus::RestbusLoadParams {
                path: None,
                text: None,
                example: true,
            },
        )
        .unwrap();
        settings.remember_restbus(&restbus);
        assert_eq!(settings.get().restbus.last.unwrap().kind, LastKind::Example);
        // A file that went away is a note, not a crash.
        settings
            .update(|s| {
                s.restbus.last = Some(LastRestbus {
                    kind: LastKind::Path,
                    source: dir.join("gone.json").display().to_string(),
                })
            })
            .unwrap();
        let empty = RestbusState::default();
        settings.restore_restbus(&empty);
        assert!(!empty.status().loaded);
        assert!(settings.view().restore_notes[0].contains("gone.json"));
        // Unload forgets it.
        restbus.unload().unwrap();
        settings.remember_restbus(&restbus);
        assert!(settings.get().restbus.last.is_none());
        // A corrupt settings file starts from defaults.
        std::fs::write(dir.join(SETTINGS_FILE), "{ not json").unwrap();
        let fresh = SettingsState::default();
        fresh.init(dir.clone());
        assert_eq!(fresh.get(), Settings::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn presets_save_list_reload_and_send_the_same_frames_rb_024() {
        // RB-024, RB-025, AU-014: the preset round trip the UI and automation share.
        // Loads set the process-wide decode hints: one test at a time.
        let _bus = crate::restbus::test_bus_lock();
        let dir = tmp("presets");
        let cat = catalog();
        let settings = SettingsState::default();
        settings.init(dir.clone());
        assert!(settings.presets().unwrap().is_empty());
        let restbus = RestbusState::default();
        assert!(
            settings.save_preset(&restbus, "Empty", false).is_err(),
            "nothing loaded"
        );
        let message = built(&restbus, &cat);
        let before = restbus.simulate(300_000_000);
        let info = settings
            .save_preset(&restbus, "Radar bench", false)
            .unwrap();
        assert_eq!((info.messages, info.nodes), (1, 2));
        assert!(info.error.is_none());
        assert!(
            settings
                .save_preset(&restbus, "Radar bench", false)
                .is_err(),
            "exists"
        );
        settings.save_preset(&restbus, "Radar bench", true).unwrap();
        for bad in ["", "  ", "../up", ".hidden", "a/b", &"x".repeat(65)] {
            assert!(
                settings.save_preset(&restbus, bad, false).is_err(),
                "{bad:?}"
            );
        }
        std::fs::write(settings.preset_path("broken").unwrap(), "{").unwrap();
        let list = settings.presets().unwrap();
        let names: Vec<_> = list.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["broken", "Radar bench"]);
        assert!(list[0].error.is_some());
        // Restart, then load the preset.
        let settings2 = SettingsState::default();
        settings2.init(dir.clone());
        let restbus2 = RestbusState::default();
        let status = settings2.load_preset(&restbus2, "Radar bench").unwrap();
        assert_eq!(status.messages[0].name, message);
        assert_eq!(settings2.get().restbus.last.unwrap().kind, LastKind::Path);
        assert_eq!(restbus2.simulate(300_000_000), before, "byte for byte");
        assert!(settings2.load_preset(&restbus2, "nope").is_err());
        settings2.delete_preset("broken").unwrap();
        assert_eq!(settings2.presets().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn load_example(state: &RestbusState) {
        crate::restbus::load_from(
            state,
            crate::restbus::RestbusLoadParams {
                path: None,
                text: None,
                example: true,
            },
        )
        .unwrap();
    }

    fn set_enabled(state: &RestbusState, name: &str, enabled: bool) {
        state
            .update(&crate::restbus::RestbusUpdate {
                name: name.into(),
                enabled: Some(enabled),
                cycle_ms: None,
                payload: None,
                pdu: None,
            })
            .unwrap();
    }

    #[test]
    fn a_preset_holds_everything_the_rest_bus_sends_rb_029() {
        // RB-029: edits before and after a catalog add, enabled flags, cycles,
        // live signal values and senders all survive save, restart and load;
        // the target is not part of the preset.
        let _bus = crate::restbus::test_bus_lock();
        let dir = tmp("complete");
        let cat = catalog();
        let settings = SettingsState::default();
        settings.init(dir.clone());
        let restbus = RestbusState::default();
        load_example(&restbus);
        // An edit made before the catalog add must not be lost by it.
        set_enabled(&restbus, "ZoneFL_DoorStatus", false);
        let added = built(&restbus, &cat);
        set_enabled(&restbus, "Adas_Heartbeat", false);
        let before_status = restbus.status();
        let before = restbus.simulate(1_000_000_000);
        assert!(!before.is_empty());
        settings.save_preset(&restbus, "Everything", false).unwrap();
        let text = std::fs::read_to_string(settings.preset_path("Everything").unwrap()).unwrap();
        assert!(!text.contains("\"target\""), "the target is a setting");
        // Restart, load the preset.
        let settings2 = SettingsState::default();
        settings2.init(dir.clone());
        let restbus2 = RestbusState::default();
        let status = settings2.load_preset(&restbus2, "Everything").unwrap();
        let flags = |s: &crate::restbus::RestbusStatus| {
            s.messages
                .iter()
                .map(|m| (m.name.clone(), m.enabled, m.cycle_ms))
                .collect::<Vec<_>>()
        };
        assert_eq!(flags(&status), flags(&before_status));
        let by = |n: &str| {
            status
                .messages
                .iter()
                .find(|m| m.name == n)
                .unwrap()
                .enabled
        };
        assert!(!by("ZoneFL_DoorStatus"));
        assert!(!by("Adas_Heartbeat"));
        assert!(by(&added));
        assert_eq!(restbus2.simulate(1_000_000_000), before, "byte for byte");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_a_file_as_a_preset_and_export_to_a_path_rb_027_rb_028() {
        // RB-027: a file anywhere on disk joins the presets, checked like a
        // load. RB-028: export to a path, load it back, same frames.
        let _bus = crate::restbus::test_bus_lock();
        let dir = tmp("import");
        let elsewhere = tmp("import-elsewhere");
        let cat = catalog();
        let settings = SettingsState::default();
        settings.init(dir.clone());
        let restbus = RestbusState::default();
        built(&restbus, &cat);
        let before = restbus.simulate(300_000_000);
        // RB-028: export to a path.
        let file = elsewhere.join("Bench radar.json");
        let out = export_to(&restbus, &file.display().to_string()).unwrap();
        assert_eq!(
            out["bytes"].as_u64().unwrap() as usize,
            std::fs::metadata(&file).unwrap().len() as usize
        );
        assert!(export_to(&restbus, " ").is_err());
        let reloaded = RestbusState::default();
        crate::restbus::load_from(
            &reloaded,
            crate::restbus::RestbusLoadParams {
                path: Some(file.display().to_string()),
                text: None,
                example: false,
            },
        )
        .unwrap();
        assert_eq!(reloaded.simulate(300_000_000), before, "export → load");
        // RB-027: import under the file's own name, then under another.
        let info = settings
            .import_preset(&file.display().to_string(), None, false)
            .unwrap();
        assert_eq!(info.name, "Bench radar");
        assert_eq!(
            std::fs::read_to_string(&info.path).unwrap(),
            std::fs::read_to_string(&file).unwrap(),
            "copied as is"
        );
        assert!(settings
            .import_preset(&file.display().to_string(), None, false)
            .unwrap_err()
            .contains("exists"));
        settings
            .import_preset(&file.display().to_string(), None, true)
            .unwrap();
        settings
            .import_preset(&file.display().to_string(), Some(" Copy "), false)
            .unwrap();
        // A bad file, a missing file and a bad name add nothing.
        let bad = elsewhere.join("bad.json");
        std::fs::write(
            &bad,
            r#"{"version":1,"nodes":[],"messages":[{"name":"x"}]}"#,
        )
        .unwrap();
        assert!(settings
            .import_preset(&bad.display().to_string(), None, false)
            .is_err());
        assert!(settings
            .import_preset(
                &elsewhere.join("none.json").display().to_string(),
                None,
                false
            )
            .is_err());
        let odd = elsewhere.join("a$b.json");
        std::fs::copy(&file, &odd).unwrap();
        let err = settings
            .import_preset(&odd.display().to_string(), None, false)
            .unwrap_err();
        assert!(err.contains("give one"), "{err}");
        settings
            .import_preset(&odd.display().to_string(), Some("Odd"), false)
            .unwrap();
        let names: Vec<_> = settings
            .presets()
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, ["Bench radar", "Copy", "Odd"]);
        // The imported preset loads and sends the same frames.
        let again = RestbusState::default();
        settings.load_preset(&again, "Copy").unwrap();
        assert_eq!(again.simulate(300_000_000), before, "import → load");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&elsewhere);
    }

    #[test]
    fn sender_reuses_a_node_by_ip_and_refuses_a_mac_clash_rb_026() {
        // RB-026: sender station rules.
        // Loads set the process-wide decode hints: one test at a time.
        let _bus = crate::restbus::test_bus_lock();
        let cat = catalog();
        let restbus = RestbusState::default();
        built(&restbus, &cat);
        let service = &cat.services[0];
        let event = service
            .events
            .iter()
            .find(|e| !e.signals.is_empty())
            .unwrap();
        let mut p = CatalogAddParams {
            service: serde_json::json!(service.service_id),
            event: serde_json::json!(event.event_id),
            name: Some("Again".into()),
            node: None,
            cycle_ms: None,
            dst: None,
            src_port: None,
            enabled: None,
            sender: Some(SenderParams {
                mac: "02-00-00-00-00-07".into(),
                ip: "10.0.0.7".into(),
                name: None,
            }),
        };
        restbus.catalog_add(Some(&cat), &p).unwrap();
        assert_eq!(restbus.status().nodes.len(), 2, "Radar reused");
        p.name = Some("Clash".into());
        p.sender = Some(SenderParams {
            mac: "02:00:00:00:00:99".into(),
            ip: "10.0.0.7".into(),
            name: None,
        });
        let err = restbus.catalog_add(Some(&cat), &p).unwrap_err();
        assert!(err.contains("already has IP 10.0.0.7"), "{err}");
        p.sender = Some(SenderParams {
            mac: "02:00:00:00:00:99".into(),
            ip: "10.0.0.9".into(),
            name: None,
        });
        restbus.catalog_add(Some(&cat), &p).unwrap();
        let nodes = restbus.status().nodes;
        assert_eq!(nodes.last().unwrap().name, "Node_10_0_0_9");
    }

    fn file_text(dir: &Path) -> String {
        std::fs::read_to_string(dir.join(SETTINGS_FILE)).unwrap_or_default()
    }

    #[test]
    fn autosave_off_writes_nothing_and_the_next_start_restores_the_last_save_vu_038() {
        let dir = tmp("autosave");
        let settings = SettingsState::default();
        settings.init(dir.clone());
        assert!(settings.autosave(), "default on");
        // On: a change is written at once.
        settings.remember_catalog("/data/a.arxml");
        let mut ui = std::collections::BTreeMap::new();
        ui.insert("trace.mode".to_string(), serde_json::json!("sequential"));
        settings.set_ui(ui).unwrap();
        let saved_on = file_text(&dir);
        assert!(saved_on.contains("/data/a.arxml") && saved_on.contains("sequential"));
        // Off: one write (the toggle), then nothing for any change.
        settings.set_autosave(false, None).unwrap();
        let after_toggle = file_text(&dir);
        let mtime = std::fs::metadata(dir.join(SETTINGS_FILE))
            .unwrap()
            .modified()
            .unwrap();
        assert!(after_toggle.contains("\"autosave\": false"));
        std::thread::sleep(std::time::Duration::from_millis(20));
        for n in 0..20 {
            settings.remember_catalog(&format!("/data/{n}.arxml"));
            let mut ui = std::collections::BTreeMap::new();
            ui.insert("performance.maxFps".to_string(), serde_json::json!(n));
            settings.set_ui(ui).unwrap();
            settings.remember_recording_dir(&format!("/rec/{n}"));
        }
        assert_eq!(file_text(&dir), after_toggle, "nothing written while off");
        assert_eq!(
            std::fs::metadata(dir.join(SETTINGS_FILE))
                .unwrap()
                .modified()
                .unwrap(),
            mtime
        );
        // This run still sees its changes.
        assert_eq!(
            settings.get().catalog_path.as_deref(),
            Some("/data/19.arxml")
        );
        // Next start: the state saved while on, with the toggle off.
        let next = SettingsState::default();
        next.init(dir.clone());
        let s = next.get();
        assert!(!s.autosave);
        assert_eq!(s.catalog_path.as_deref(), Some("/data/a.arxml"));
        assert_eq!(s.ui["trace.mode"], "sequential");
        assert!(!s.ui.contains_key("performance.maxFps"));
        assert_eq!(s.recording.dir, None);
        // Turning it on writes the current state at once.
        settings.set_autosave(true, None).unwrap();
        let on_again = file_text(&dir);
        assert!(on_again.contains("/data/19.arxml") && on_again.contains("/rec/19"));
        assert!(on_again.contains("\"autosave\": true"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn autosave_off_keeps_the_rest_bus_snapshot_as_saved_vu_038() {
        let _bus = crate::restbus::test_bus_lock();
        let dir = tmp("autosave-snapshot");
        let cat = catalog();
        let settings = SettingsState::default();
        settings.init(dir.clone());
        let restbus = RestbusState::default();
        built(&restbus, &cat);
        settings.restbus_edited(&restbus);
        let snap = std::fs::read_to_string(dir.join(SNAPSHOT_FILE)).unwrap();
        settings.set_autosave(false, Some(&restbus)).unwrap();
        let name = restbus.status().messages[0].name.clone();
        restbus
            .update(&crate::restbus::RestbusUpdate {
                name,
                enabled: None,
                cycle_ms: Some(50.0),
                payload: None,
                pdu: None,
            })
            .unwrap();
        settings.restbus_edited(&restbus);
        assert_eq!(
            std::fs::read_to_string(dir.join(SNAPSHOT_FILE)).unwrap(),
            snap
        );
        settings.set_autosave(true, Some(&restbus)).unwrap();
        assert_ne!(
            std::fs::read_to_string(dir.join(SNAPSHOT_FILE)).unwrap(),
            snap
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ui_patch_merges_and_null_removes_vu_039() {
        let dir = tmp("ui-patch");
        let settings = SettingsState::default();
        settings.init(dir.clone());
        let patch = |pairs: &[(&str, serde_json::Value)]| {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        settings
            .set_ui(patch(&[
                ("trace.mode", serde_json::json!("sequential")),
                (
                    "signals.panelWidths",
                    serde_json::json!({ "explorer": 512, "legend": 400 }),
                ),
            ]))
            .unwrap();
        settings
            .set_ui(patch(&[
                ("trace.mode", serde_json::Value::Null),
                ("app.view", serde_json::json!("signals")),
            ]))
            .unwrap();
        let next = SettingsState::default();
        next.init(dir.clone());
        let ui = next.get().ui;
        assert!(!ui.contains_key("trace.mode"));
        assert_eq!(ui["app.view"], "signals");
        assert_eq!(ui["signals.panelWidths"]["explorer"], 512);
        assert!(next.view().saved_at_ms.is_some());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_from_before_v0_1_42_reads_with_autosave_on() {
        let dir = tmp("old-file");
        std::fs::write(
            dir.join(SETTINGS_FILE),
            r#"{"catalogPath":"/x.arxml","restbus":{}}"#,
        )
        .unwrap();
        let settings = SettingsState::default();
        settings.init(dir.clone());
        let s = settings.get();
        assert!(s.autosave);
        assert!(s.ui.is_empty() && s.plot.is_none());
        assert_eq!(s.catalog_path.as_deref(), Some("/x.arxml"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reset_forgets_everything_but_presets_vu_041() {
        // VU-041: Reset to defaults forgets every setting and keeps presets.
        let _bus = crate::restbus::test_bus_lock();
        let dir = tmp("reset");
        let settings = SettingsState::default();
        settings.init(dir.clone());
        let restbus = RestbusState::default();
        built(&restbus, &catalog());
        settings.restbus_edited(&restbus);
        settings.save_preset(&restbus, "keep me", false).unwrap();
        settings.remember_catalog("/data/a.arxml");
        settings.set_autosave(false, None).unwrap();
        settings.reset().unwrap();
        assert!(!dir.join(SNAPSHOT_FILE).exists());
        let next = SettingsState::default();
        next.init(dir.clone());
        assert_eq!(next.get(), Settings::default());
        assert_eq!(next.presets().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The §4.3a inventory table names every core key (VU-039).
    #[test]
    fn every_core_setting_has_an_inventory_row_vu_039() {
        let doc = include_str!("../../../docs/SRS_visual_ui.md");
        let start = doc.find("### 4.3a").unwrap();
        let end = start + doc[start..].find("### 4.4").unwrap();
        let documented: std::collections::BTreeSet<String> = doc[start..end]
            .lines()
            .filter_map(|l| {
                let cell = l.split('|').nth(2)?.trim();
                let key = cell.strip_prefix('`')?.strip_suffix('`')?;
                (!key.starts_with("ui.")).then(|| key.to_string())
            })
            .collect();
        // Every field, one level into the grouped ones.
        let value = serde_json::to_value(Settings::default()).unwrap();
        let mut keys = std::collections::BTreeSet::new();
        for (k, v) in value.as_object().unwrap() {
            match v {
                serde_json::Value::Object(o) if k != "ui" && !o.is_empty() => {
                    for child in o.keys() {
                        keys.insert(format!("{k}.{child}"));
                    }
                }
                _ if k == "ui" => {}
                _ => {
                    keys.insert(k.clone());
                }
            }
        }
        assert_eq!(keys, documented);
    }

    /// CN-025: DBC files imported over the automation port come back at the
    /// next start, all of them, and the remembered ARXML stays.
    #[test]
    fn cn_025_dbc_files_imported_by_an_agent_are_restored() {
        let dir = tmp("agent-dbc");
        let root = format!("{}/../..", env!("CARGO_MANIFEST_DIR"));
        let arxml = format!("{root}/catalog/sensor-fusion.arxml");
        let settings = SettingsState::default();
        settings.init(dir.clone());
        let catalog = crate::catalog::CatalogState::default();
        for path in [
            arxml.clone(),
            format!("{root}/fixtures/can/vehicle-chassis.dbc"),
            format!("{root}/fixtures/can/vehicle-powertrain-fd.dbc"),
        ] {
            let imported = catalog
                .import_blocking(crate::catalog::ImportParams {
                    paths: None,
                    path: Some(path.clone()),
                    text: None,
                })
                .unwrap();
            settings.remember_import(&catalog, &path, &imported);
        }
        let saved = settings.get();
        assert_eq!(saved.catalog_path.as_deref(), Some(arxml.as_str()));
        assert_eq!(saved.can_databases.len(), 2);
        // Restart.
        let settings2 = SettingsState::default();
        settings2.init(dir);
        let catalog2 = crate::catalog::CatalogState::default();
        assert!(settings2.restore_catalog(&catalog2));
        assert!(settings2.restore_databases(&catalog2));
        assert!(settings2.view().restore_notes.is_empty());
        let status = serde_json::to_value(catalog2.status()).unwrap();
        assert_eq!(status["source"], arxml.as_str());
        assert_eq!(catalog2.database_files().len(), 2);
    }

    #[test]
    fn dm_007_a_saved_demo_can_plot_asks_for_the_demo_databases() {
        let saved = |kind: &str, addr: &str, service: u32, name: &str| -> Settings {
            serde_json::from_value(serde_json::json!({
                "capture": {"sourceKind": kind, "simAddr": addr},
                "plot": {"panes": [{"id": "pane-1", "signals": [{
                    "id": "s", "service": service, "event": 256, "signal": "AccelX",
                    "name": "AccelX", "unit": "", "eventName": "VehicleMotion",
                    "serviceName": name, "color": null, "visible": true
                }]}]}
            }))
            .unwrap()
        };
        let can = radeau_catalog::CAN_SOURCE_BASE + 1;
        assert!(demo_plot_to_restore(&saved(
            "sim",
            "127.0.0.1:5560",
            can,
            "vehicle-chassis"
        )));
        for other in [
            saved("can", "127.0.0.1:5560", can, "vehicle-chassis"),
            saved("sim", "192.168.1.5:5560", can, "vehicle-chassis"),
            saved("sim", "127.0.0.1:5560", can, "my-bus"),
            saved("sim", "127.0.0.1:5560", 0x1101, "vehicle-chassis"),
        ] {
            assert!(!demo_plot_to_restore(&other));
        }
    }
}
