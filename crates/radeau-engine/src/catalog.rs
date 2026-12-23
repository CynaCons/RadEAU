//! Runtime catalog state and off-thread ARXML import.
use crate::host::{Engine, State};
use radeau_catalog::{Catalog, Diagnostic, Severity};
use serde::Serialize;
use std::sync::RwLock;

const SOURCE: &str = "embedded:catalog/sensor-fusion.arxml";
const EMBEDDED: &[u8] = include_bytes!("../../../catalog/sensor-fusion.arxml");
struct Inner {
    catalog: Catalog,
    loaded: bool,
    source: String,
    kind: String,
    diagnostics: Vec<Diagnostic>,
    /// CN-022: each CAN database's import diagnostics, by its id.
    database_diagnostics: std::collections::BTreeMap<u16, Vec<Diagnostic>>,
    last_error: Option<String>,
    /// SP-038: the ARXML files when several were imported together.
    files: Vec<String>,
}
impl Inner {
    fn all_diagnostics(&self) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics
            .iter()
            .chain(self.database_diagnostics.values().flatten())
    }
}
pub struct CatalogState {
    inner: RwLock<Inner>,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogModel {
    loaded: bool,
    source: String,
    services: Vec<radeau_catalog::Service>,
    /// CN-020: the CAN databases, with their messages and signals.
    databases: Vec<radeau_catalog::FrameDb>,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogImport {
    source: String,
    services: usize,
    signals: usize,
    diagnostics: Vec<Diagnostic>,
    /// CN-020: set when a DBC file was imported.
    #[serde(skip_serializing_if = "Option::is_none")]
    database: Option<DatabaseSummary>,
}
impl CatalogImport {
    pub fn database_id(&self) -> Option<u16> {
        self.database.as_ref().map(|d| d.id)
    }
}
/// One loaded CAN database, for `catalog_status`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseSummary {
    pub id: u16,
    pub name: String,
    pub source: String,
    pub channels: Option<Vec<u8>>,
    pub messages: usize,
    pub signals: usize,
}
fn summary(db: &radeau_catalog::FrameDb) -> DatabaseSummary {
    DatabaseSummary {
        id: db.id,
        name: db.name.clone(),
        source: db.source.clone(),
        channels: db.channels.clone(),
        messages: db.messages.len(),
        signals: db.messages.iter().map(|m| m.signals.len()).sum(),
    }
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CatalogEvent {
    loaded: bool,
    service_count: usize,
    signal_count: usize,
    source: String,
    source_kind: String,
    errors: usize,
    warnings: usize,
    last_error: Option<String>,
}

const MAX_STATUS_DIAGNOSTICS: usize = 200;
const DEFAULT_SIGNAL_LIMIT: usize = 500;
const MAX_SIGNAL_LIMIT: usize = 20_000;

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportParams {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    /// SP-038: several ARXML files imported as one description.
    #[serde(default)]
    pub paths: Option<Vec<String>>,
}
#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignalQuery {
    #[serde(default)]
    pub service_id: Option<u32>,
    #[serde(default)]
    pub event_id: Option<u32>,
    /// Case-insensitive substring of `Service.Event.Signal`.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSummary {
    event_id: u16,
    name: String,
    kind: radeau_catalog::EventKind,
    byte_order: radeau_catalog::ByteOrder,
    payload_length: usize,
    layout_complete: bool,
    signal_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    e2e: Option<radeau_catalog::E2eProtection>,
    /// SP-036/SP-037: the I-signal I-PDU the payload is laid out from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pdu: Option<String>,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceSummary {
    service_id: u16,
    name: String,
    instance_id: u16,
    major_version: u8,
    minor_version: u32,
    events: Vec<EventSummary>,
    methods: Vec<radeau_catalog::Method>,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogStatus {
    loaded: bool,
    source: String,
    source_kind: String,
    service_count: usize,
    signal_count: usize,
    errors: usize,
    warnings: usize,
    last_error: Option<String>,
    /// The first 200 import diagnostics.
    diagnostics: Vec<Diagnostic>,
    services: Vec<ServiceSummary>,
    databases: Vec<DatabaseSummary>,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSignals {
    service_id: u32,
    service: String,
    event_id: u32,
    event: String,
    byte_order: radeau_catalog::ByteOrder,
    payload_length: usize,
    layout_complete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    e2e: Option<radeau_catalog::E2eProtection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pdu: Option<String>,
    signals: Vec<radeau_catalog::Signal>,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalsResult {
    loaded: bool,
    source: String,
    signal_count: usize,
    truncated: bool,
    events: Vec<EventSignals>,
}

pub enum DatabaseChange {
    Remove,
    Channels(Option<Vec<u8>>),
}
/// CN-024: the identifiers of database `at` that an earlier one decodes on a
/// channel both apply to.
fn shadowed(databases: &[radeau_catalog::FrameDb], at: usize) -> Vec<Diagnostic> {
    let db = &databases[at];
    let overlaps = |other: &radeau_catalog::FrameDb| match (&db.channels, &other.channels) {
        (Some(a), Some(b)) => a.iter().any(|c| b.contains(c)),
        _ => true,
    };
    db.messages
        .iter()
        .filter_map(|m| {
            let (first, theirs) = databases[..at]
                .iter()
                .filter(|other| overlaps(other))
                .find_map(|other| {
                    let found = other.messages.iter().find(|o| o.frame == m.frame)?;
                    Some((other, found))
                })?;
            Some(Diagnostic {
                severity: Severity::Warn,
                path: format!("{}.{}", db.name, m.name),
                message: format!(
                    "identifier 0x{:X} is already {}.{}, which is first in the list and decodes it",
                    m.frame & 0x1fff_ffff,
                    first.name,
                    theirs.name
                ),
            })
        })
        .collect()
}
fn is_dbc(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("dbc"))
}
fn counts(c: &Catalog) -> (usize, usize) {
    (
        c.services.len(),
        c.services
            .iter()
            .flat_map(|s| &s.events)
            .map(|e| e.signals.len())
            .sum(),
    )
}
/// Parses ARXML bytes; an error names the first few error diagnostics so an
/// agent sees why an import failed, not only that it did.
pub fn parse_bytes(bytes: &[u8]) -> Result<(Catalog, Vec<Diagnostic>), String> {
    radeau_catalog::from_arxml_bytes(bytes).map_err(explain)
}
fn explain(e: radeau_catalog::ImportError) -> String {
    let errors: Vec<String> = e
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .take(5)
        .map(|d| format!("{}: {}", d.path, d.message))
        .collect();
    // SP-039: a CAN description needs no schema paths, only the next step.
    if errors.is_empty() || e.message.contains("CAN network") {
        e.message
    } else {
        format!("{} ({})", e.message, errors.join("; "))
    }
}
/// Reads one ARXML, or several as one description (SP-038).
fn read_files(paths: &[String]) -> Result<(Catalog, Vec<Diagnostic>), String> {
    let mut read = Vec::new();
    for path in paths {
        if is_dbc(path) {
            return Err(format!("{path}: import a DBC file on its own"));
        }
        // Refused before it is read, so a huge file costs no memory.
        let size = std::fs::metadata(path)
            .map_err(|e| format!("{path}: {e}"))?
            .len();
        if size > radeau_catalog::MAX_ARXML_BYTES as u64 {
            return Err(format!(
                "{path} is {} MiB; the limit is {} MiB",
                size >> 20,
                radeau_catalog::MAX_ARXML_BYTES >> 20
            ));
        }
        let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        read.push((path.as_str(), bytes));
    }
    let parsed = match read.as_slice() {
        [(_, bytes)] => parse_bytes(bytes),
        many => {
            let files: Vec<(&str, &[u8])> = many.iter().map(|(p, b)| (*p, b.as_slice())).collect();
            radeau_catalog::from_arxml_files(&files).map_err(explain)
        }
    };
    drop(read);
    release_freed_memory();
    parsed
}
/// Reading a large ARXML takes many times its size; glibc keeps what was freed
/// unless asked to give it back.
fn release_freed_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim takes no pointers and may be called from any thread.
    unsafe {
        libc::malloc_trim(0);
    }
}
const DEMO_DATABASES: [(&str, &[u8]); 2] = [
    (
        "vehicle-chassis",
        include_bytes!("../../../fixtures/can/vehicle-chassis.dbc"),
    ),
    (
        "vehicle-powertrain-fd",
        include_bytes!("../../../fixtures/can/vehicle-powertrain-fd.dbc"),
    ),
];
pub(crate) fn is_demo_database(name: &str) -> bool {
    DEMO_DATABASES.iter().any(|(demo, _)| *demo == name)
}
fn embedded() -> Inner {
    match radeau_catalog::from_arxml_bytes(EMBEDDED) {
        Ok((catalog, diagnostics)) => Inner {
            catalog,
            loaded: true,
            source: SOURCE.into(),
            kind: "embedded".into(),
            diagnostics,
            database_diagnostics: Default::default(),
            last_error: None,
            files: Vec::new(),
        },
        Err(e) => Inner {
            catalog: Catalog::default(),
            loaded: false,
            source: SOURCE.into(),
            kind: "embedded".into(),
            diagnostics: vec![],
            database_diagnostics: Default::default(),
            last_error: Some(e.to_string()),
            files: Vec::new(),
        },
    }
}
impl Default for CatalogState {
    fn default() -> Self {
        let mut i = embedded();
        if let Ok(path) = std::env::var("RADEAU_CATALOG") {
            match std::fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|b| parse_bytes(&b))
            {
                Ok((c, d)) => {
                    i.catalog = c;
                    i.source = path;
                    i.kind = "env".into();
                    i.diagnostics = d;
                    i.last_error = None
                }
                Err(e) => i.last_error = Some(format!("RADEAU_CATALOG import failed: {e}")),
            }
        }
        Self {
            inner: RwLock::new(i),
        }
    }
}
impl CatalogState {
    /// Runs `f` with the active catalog borrowed under the read lock — no
    /// clone per call on the dissection path.
    pub fn with_active<R>(&self, f: impl FnOnce(Option<&Catalog>) -> R) -> R {
        match self.inner.read() {
            Ok(i) => f(i.loaded.then_some(&i.catalog)),
            Err(_) => f(None),
        }
    }
    fn model(&self) -> CatalogModel {
        let i = self.inner.read().expect("catalog state poisoned");
        CatalogModel {
            loaded: i.loaded,
            source: i.source.clone(),
            services: i.catalog.services.clone(),
            databases: i.catalog.databases.clone(),
        }
    }
    fn event(&self) -> CatalogEvent {
        let i = self.inner.read().expect("catalog state poisoned");
        let (service_count, signal_count) = counts(&i.catalog);
        CatalogEvent {
            loaded: i.loaded,
            service_count,
            signal_count,
            source: i.source.clone(),
            source_kind: i.kind.clone(),
            errors: i
                .all_diagnostics()
                .filter(|d| d.severity == Severity::Error)
                .count()
                + usize::from(i.last_error.is_some()),
            warnings: i
                .all_diagnostics()
                .filter(|d| d.severity == Severity::Warn)
                .count(),
            last_error: i.last_error.clone(),
        }
    }
    /// Makes a parsed catalog active. A failed import (AU-013) records the
    /// error and keeps the active catalog untouched.
    pub fn install(
        &self,
        source: String,
        kind: &str,
        result: Result<(Catalog, Vec<Diagnostic>), String>,
    ) -> Result<CatalogImport, String> {
        match result {
            Ok((catalog, diagnostics)) => {
                let (services, signals) = counts(&catalog);
                let out = CatalogImport {
                    source: source.clone(),
                    services,
                    signals,
                    diagnostics: diagnostics.clone(),
                    database: None,
                };
                if let Ok(mut i) = self.inner.write() {
                    // CN-020: CAN databases stay beside a new ARXML.
                    let databases = std::mem::take(&mut i.catalog.databases);
                    i.catalog = catalog;
                    i.catalog.databases = databases;
                    i.loaded = true;
                    i.source = source;
                    i.kind = kind.into();
                    i.diagnostics = diagnostics;
                    i.files = Vec::new();
                    i.last_error = None
                }
                Ok(out)
            }
            Err(e) => {
                if let Ok(mut i) = self.inner.write() {
                    i.last_error = Some(e.clone())
                }
                Err(e)
            }
        }
    }
    /// SP-038: installs what [`read_files`] gave for `paths`.
    fn install_files(
        &self,
        paths: &[String],
        result: Result<(Catalog, Vec<Diagnostic>), String>,
    ) -> Result<CatalogImport, String> {
        let label = match paths {
            [first, rest @ ..] if !rest.is_empty() => format!("{first} (+{} more)", rest.len()),
            _ => paths.first().cloned().unwrap_or_default(),
        };
        let out = self.install(label, "file", result)?;
        if let Ok(mut i) = self.inner.write() {
            i.files = paths.to_vec();
        }
        Ok(out)
    }
    /// The ARXML files of the active description when it came from several.
    pub fn arxml_files(&self) -> Vec<String> {
        self.inner
            .read()
            .map(|i| i.files.clone())
            .unwrap_or_default()
    }
    /// CN-020: adds a DBC file beside the ARXML, or replaces the database
    /// read from the same source. A refused file changes nothing (CN-022).
    pub fn add_database(&self, source: &str, bytes: &[u8]) -> Result<CatalogImport, String> {
        // A signal path is `Database.Message.Signal`: no dots in the name.
        let name = std::path::Path::new(source).file_stem().map_or_else(
            || "database".into(),
            |s| s.to_string_lossy().replace('.', "_"),
        );
        let parsed = radeau_catalog::from_dbc_bytes(&name, bytes).map_err(|e| e.message);
        let mut i = self.inner.write().map_err(|e| e.to_string())?;
        let (mut db, diagnostics) = match parsed {
            Ok(ok) => ok,
            Err(e) => {
                i.last_error = Some(e.clone());
                return Err(e);
            }
        };
        db.source = source.to_string();
        let databases = &mut i.catalog.databases;
        let same = databases.iter().position(|d| d.source == source);
        match same {
            Some(at) => {
                db.id = databases[at].id;
                db.channels = databases[at].channels.clone();
                databases[at] = db;
            }
            None => {
                db.id = databases.iter().map(|d| d.id + 1).max().unwrap_or(1);
                databases.push(db);
            }
        }
        let at = same.unwrap_or(databases.len() - 1);
        let mut diagnostics = diagnostics;
        diagnostics.extend(shadowed(databases, at));
        let database = summary(&databases[at]);
        i.database_diagnostics
            .insert(database.id, diagnostics.clone());
        let (services, signals) = counts(&i.catalog);
        i.loaded = true;
        i.last_error = None;
        Ok(CatalogImport {
            source: source.to_string(),
            services,
            signals,
            diagnostics,
            database: Some(database),
        })
    }
    /// Removes a CAN database, or sets the channels it applies to.
    pub fn change_database(&self, id: u16, change: DatabaseChange) -> Result<(), String> {
        let mut i = self.inner.write().map_err(|e| e.to_string())?;
        let databases = &mut i.catalog.databases;
        let at = databases
            .iter()
            .position(|d| d.id == id)
            .ok_or_else(|| format!("no CAN database {id}"))?;
        match change {
            DatabaseChange::Remove => {
                databases.remove(at);
                i.database_diagnostics.remove(&id);
            }
            DatabaseChange::Channels(channels) => databases[at].channels = channels,
        }
        Ok(())
    }
    /// The file and channels of each database read from a file (CN-025).
    pub fn database_files(&self) -> Vec<(String, Option<Vec<u8>>)> {
        self.inner
            .read()
            .map(|i| {
                i.catalog
                    .databases
                    .iter()
                    .filter(|d| !d.source.is_empty())
                    .map(|d| (d.source.clone(), d.channels.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }
    /// DM-001: makes the embedded sensor-fusion catalog active again (the
    /// demo's simulator follows it). Not remembered for the next start.
    pub fn use_embedded(&self, app: &Engine) -> Result<CatalogImport, String> {
        let result = parse_bytes(EMBEDDED);
        let out = self.install(SOURCE.into(), "embedded", result);
        self.emit(app);
        out
    }
    /// CN-041: the demo's two CAN databases, the classical bus's on channel 0
    /// and the FD bus's on channel 1. They have no file, so they are not
    /// remembered; a database of the same name that came from a file stays.
    pub fn use_demo_databases(&self, app: &Engine) -> Result<(), String> {
        self.load_demo_databases()?;
        self.emit(app);
        Ok(())
    }
    pub(crate) fn load_demo_databases(&self) -> Result<(), String> {
        let mut i = self.inner.write().map_err(|e| e.to_string())?;
        for (channel, (name, bytes)) in DEMO_DATABASES.iter().enumerate() {
            let databases = &mut i.catalog.databases;
            if databases.iter().any(|d| d.name == *name) {
                continue;
            }
            let (mut db, _) = radeau_catalog::from_dbc_bytes(name, bytes).map_err(|e| e.message)?;
            db.id = databases.iter().map(|d| d.id + 1).max().unwrap_or(1);
            db.channels = Some(vec![channel as u8]);
            databases.push(db);
        }
        Ok(())
    }
    /// AU-012: the automation `catalog_import`, from a file or inline text.
    pub fn import_blocking(&self, params: ImportParams) -> Result<CatalogImport, String> {
        if let Some(paths) = params.paths {
            if params.path.is_some() || params.text.is_some() || paths.is_empty() {
                return Err("give exactly one of `path`, `paths` or `text`".into());
            }
            let result = read_files(&paths);
            return self.install_files(&paths, result);
        }
        let (source, kind, result) = match (params.path, params.text) {
            (Some(path), None) if is_dbc(&path) => {
                let bytes = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
                return self.add_database(&path, &bytes);
            }
            (None, Some(text)) if text.trim_start().starts_with("VERSION") => {
                return self.add_database("inline.dbc", text.as_bytes());
            }
            (Some(path), None) => {
                let result = read_files(std::slice::from_ref(&path));
                (path, "file", result)
            }
            (None, Some(text)) => ("inline".to_string(), "inline", parse_bytes(text.as_bytes())),
            _ => return Err("give exactly one of `path`, `paths` or `text`".into()),
        };
        self.install(source, kind, result)
    }
    /// AU-012: `catalog_status`.
    pub fn status(&self) -> CatalogStatus {
        let event = self.event();
        let i = self.inner.read().expect("catalog state poisoned");
        CatalogStatus {
            loaded: event.loaded,
            source: event.source,
            source_kind: event.source_kind,
            service_count: event.service_count,
            signal_count: event.signal_count,
            errors: event.errors,
            warnings: event.warnings,
            last_error: event.last_error,
            databases: i.catalog.databases.iter().map(summary).collect(),
            diagnostics: i
                .all_diagnostics()
                .take(MAX_STATUS_DIAGNOSTICS)
                .cloned()
                .collect(),
            services: i
                .catalog
                .services
                .iter()
                .map(|s| ServiceSummary {
                    service_id: s.service_id,
                    name: s.name.clone(),
                    instance_id: s.instance_id,
                    major_version: s.major_version,
                    minor_version: s.minor_version,
                    methods: s.methods.clone(),
                    events: s
                        .events
                        .iter()
                        .map(|e| EventSummary {
                            event_id: e.event_id,
                            name: e.name.clone(),
                            kind: e.kind,
                            byte_order: e.byte_order,
                            payload_length: e.payload_length,
                            layout_complete: e.layout_complete,
                            signal_count: e.signals.len(),
                            e2e: e.e2e.clone(),
                            pdu: e.pdu.clone(),
                        })
                        .collect(),
                })
                .collect(),
        }
    }
    /// AU-012: `catalog_signals`, the full layout of the matching events.
    pub fn signals(&self, q: &SignalQuery) -> Result<SignalsResult, String> {
        let limit = q.limit.unwrap_or(DEFAULT_SIGNAL_LIMIT);
        if limit == 0 || limit > MAX_SIGNAL_LIMIT {
            return Err(format!("limit must be 1..={MAX_SIGNAL_LIMIT}"));
        }
        let needle = q.name.as_deref().map(str::to_lowercase);
        let i = self.inner.read().map_err(|e| e.to_string())?;
        let mut events = Vec::new();
        let mut total = 0usize;
        let mut truncated = false;
        // CN-031: ARXML events, then the messages of the CAN databases.
        for group in i.catalog.signal_groups() {
            if q.service_id.is_some_and(|id| id != group.service)
                || q.event_id.is_some_and(|id| id != group.event)
            {
                continue;
            }
            let signals: Vec<radeau_catalog::Signal> = group
                .signals
                .iter()
                .filter(|sig| {
                    needle.as_ref().is_none_or(|n| {
                        format!("{}.{}.{}", group.service_name, group.event_name, sig.name)
                            .to_lowercase()
                            .contains(n.as_str())
                    })
                })
                .cloned()
                .collect();
            if signals.is_empty() && needle.is_some() {
                continue;
            }
            if total + signals.len() > limit {
                truncated = true;
                break;
            }
            total += signals.len();
            let event = u16::try_from(group.service)
                .ok()
                .zip(u16::try_from(group.event).ok())
                .and_then(|(s, e)| i.catalog.event(s, e));
            events.push(EventSignals {
                service_id: group.service,
                service: group.service_name.to_string(),
                event_id: group.event,
                event: group.event_name.to_string(),
                byte_order: event.map(|e| e.byte_order).unwrap_or_default(),
                payload_length: match event {
                    Some(e) => e.payload_length,
                    None => i
                        .catalog
                        .databases
                        .iter()
                        .find(|d| {
                            radeau_catalog::CAN_SOURCE_BASE + u32::from(d.id) == group.service
                        })
                        .and_then(|d| d.messages.iter().find(|m| m.frame == group.event))
                        .map_or(0, |m| usize::from(m.length)),
                },
                layout_complete: event.is_none_or(|e| e.layout_complete),
                e2e: event.and_then(|e| e.e2e.clone()),
                pdu: event.and_then(|e| e.pdu.clone()),
                signals,
            });
        }
        Ok(SignalsResult {
            loaded: i.loaded,
            source: i.source.clone(),
            signal_count: total,
            truncated,
            events,
        })
    }
    fn emit(&self, app: &Engine) {
        let _ = app.emit("catalog:state", self.event());
    }
}
/// Emits `catalog:state` so the UI follows an automation import.
pub fn emit_state(state: &CatalogState, app: &Engine) {
    state.emit(app)
}
pub fn emit_initial(state: &CatalogState, app: &Engine) {
    state.emit(app)
}
pub fn catalog_model(state: State<CatalogState>) -> CatalogModel {
    state.model()
}
/// CN-024: removes a CAN database or sets its channels, and remembers it.
pub fn catalog_database_change(
    id: u16,
    change: DatabaseChange,
    state: State<CatalogState>,
    app: Engine,
) -> Result<(), String> {
    state.change_database(id, change)?;
    app.state::<crate::settings::SettingsState>()
        .remember_databases(state.database_files());
    state.emit(&app);
    Ok(())
}
pub fn catalog_load(state: State<CatalogState>, app: Engine) {
    if let Ok(mut i) = state.inner.write() {
        i.loaded = true
    }
    state.emit(&app)
}
pub fn catalog_unload(state: State<CatalogState>, app: Engine) {
    if let Ok(mut i) = state.inner.write() {
        i.loaded = false
    }
    state.emit(&app)
}
async fn import_paths(paths: Vec<String>) -> Result<(Catalog, Vec<Diagnostic>), String> {
    crate::host::spawn_blocking(move || read_files(&paths))
        .await
        .map_err(|e| format!("catalog import worker failed: {e}"))?
}
/// SP-038: several ARXML files as one description.
pub async fn catalog_import_files(
    paths: Vec<String>,
    state: State<'_, CatalogState>,
    app: Engine,
) -> Result<CatalogImport, String> {
    let result = import_paths(paths.clone()).await;
    let out = state.install_files(&paths, result);
    state.emit(&app);
    if out.is_ok() {
        app.state::<crate::settings::SettingsState>()
            .remember_catalogs(&paths);
    }
    out
}
pub async fn catalog_import(
    path: String,
    state: State<'_, CatalogState>,
    app: Engine,
) -> Result<CatalogImport, String> {
    if is_dbc(&path) {
        let out = std::fs::read(&path)
            .map_err(|e| format!("{path}: {e}"))
            .and_then(|bytes| state.add_database(&path, &bytes));
        state.emit(&app);
        if out.is_ok() {
            app.state::<crate::settings::SettingsState>()
                .remember_databases(state.database_files());
        }
        return out;
    }
    let result = import_paths(vec![path.clone()]).await;
    let out = state.install(path.clone(), "file", result);
    state.emit(&app);
    if out.is_ok() {
        // VU-031: imported again at the next start.
        app.state::<crate::settings::SettingsState>()
            .remember_catalog(&path);
    }
    out
}
pub async fn catalog_reload(
    state: State<'_, CatalogState>,
    app: Engine,
) -> Result<CatalogImport, String> {
    let (source, kind, files) = {
        let i = state.inner.read().map_err(|e| e.to_string())?;
        (i.source.clone(), i.kind.clone(), i.files.clone())
    };
    if files.len() > 1 {
        return catalog_import_files(files, state, app).await;
    }
    if kind == "embedded" {
        match radeau_catalog::from_arxml_bytes(EMBEDDED) {
            Ok((catalog, diagnostics)) => {
                let (services, signals) = counts(&catalog);
                if let Ok(mut i) = state.inner.write() {
                    let databases = std::mem::take(&mut i.catalog.databases);
                    i.catalog = catalog;
                    i.catalog.databases = databases;
                    i.diagnostics = diagnostics.clone();
                    i.last_error = None
                }
                state.emit(&app);
                Ok(CatalogImport {
                    source,
                    services,
                    signals,
                    diagnostics,
                    database: None,
                })
            }
            Err(e) => {
                let e = e.to_string();
                if let Ok(mut i) = state.inner.write() {
                    i.last_error = Some(e.clone())
                }
                state.emit(&app);
                Err(e)
            }
        }
    } else {
        catalog_import(source, state, app).await
    }
}
pub fn catalog_diagnostics(state: State<CatalogState>) -> Vec<Diagnostic> {
    state
        .inner
        .read()
        .map(|i| i.all_diagnostics().cloned().collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADAPTIVE: &str = include_str!("../../../fixtures/arxml/adaptive-r19.arxml");

    fn state() -> CatalogState {
        CatalogState {
            inner: RwLock::new(embedded()),
        }
    }

    #[test]
    fn failed_import_keeps_the_active_catalog_au_012() {
        // AU-013
        let s = state();
        let before = s.status();
        let err = s
            .import_blocking(ImportParams {
                paths: None,
                path: None,
                text: Some("<AUTOSAR/>".into()),
            })
            .unwrap_err();
        assert!(err.contains("No SOME/IP services"), "{err}");
        let after = s.status();
        assert_eq!(after.source, before.source);
        assert_eq!(after.service_count, before.service_count);
        assert!(after.loaded);
        assert_eq!(after.last_error.as_deref(), Some(err.as_str()));
        let missing = s
            .import_blocking(ImportParams {
                paths: None,
                path: Some("/nonexistent/x.arxml".into()),
                text: None,
            })
            .unwrap_err();
        assert!(missing.starts_with("/nonexistent/x.arxml"), "{missing}");
        assert_eq!(s.status().service_count, before.service_count);
    }

    #[test]
    fn import_status_and_signals_over_automation_au_011() {
        // AU-012
        let s = state();
        assert!(s.import_blocking(ImportParams::default()).is_err());
        let r = s
            .import_blocking(ImportParams {
                paths: None,
                path: None,
                text: Some(ADAPTIVE.into()),
            })
            .unwrap();
        assert_eq!(
            (r.source.as_str(), r.services, r.signals),
            // SP-035: the trailing `Log` vector adds its length field and
            // 64 elements.
            ("inline", 1, 19 + 1 + 64)
        );
        let status = serde_json::to_value(s.status()).unwrap();
        assert_eq!(status["sourceKind"], "inline");
        assert_eq!(status["lastError"], serde_json::Value::Null);
        let ev = &status["services"][0]["events"][0];
        assert_eq!(ev["payloadLength"], 286);
        assert_eq!(ev["e2e"]["profile"], "P04");
        assert_eq!(status["services"][0]["majorVersion"], 3);

        let all = s.signals(&SignalQuery::default()).unwrap();
        assert_eq!(
            (all.signal_count, all.truncated, all.events.len()),
            (19 + 1 + 64, false, 3)
        );
        let pos = s
            .signals(&SignalQuery {
                name: Some("objects[1]".into()),
                ..Default::default()
            })
            .unwrap();
        let names: Vec<_> = pos.events[0]
            .signals
            .iter()
            .map(|x| x.name.as_str())
            .collect();
        assert_eq!(names, ["Objects[1].PosX", "Objects[1].Class"]);
        let one = s
            .signals(&SignalQuery {
                service_id: Some(0x1234),
                event_id: Some(0x8002),
                ..Default::default()
            })
            .unwrap();
        let json = serde_json::to_value(&one).unwrap();
        assert_eq!(json["events"][0]["byteOrder"], "little");
        assert_eq!(json["events"][0]["layoutComplete"], true);
        // SP-035: elements are placed per message; the walk is in the JSON.
        let log1 = &json["events"][0]["signals"][5];
        assert_eq!(log1["name"], "Log[1]");
        assert_eq!(log1["steps"][1]["op"], "element");
        assert_eq!(log1["steps"][1]["index"], 1);
        let capped = s
            .signals(&SignalQuery {
                limit: Some(5),
                ..Default::default()
            })
            .unwrap();
        assert!(capped.truncated && capped.signal_count <= 5);
        assert!(s
            .signals(&SignalQuery {
                limit: Some(0),
                ..Default::default()
            })
            .is_err());
    }
}
