//! The loaded diagnostic database (SRS_diagnostics §10, DG-046..048): ODX-D
//! or AUTOSAR DEXT, imported off the UI thread, listed and searched by agents
//! and the UI through the same functions.
use crate::host::State;
use radeau_diagdb::{
    query::{EcuSummary, ServiceDetail},
    DiagDb, Diagnostic, ServiceQuery, ServicesResult, Severity, Timings,
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, RwLock};

const MAX_STATUS_DIAGNOSTICS: usize = 200;

#[derive(Default)]
struct Inner {
    db: Option<Arc<DiagDb>>,
    source: Option<String>,
    diagnostics: Vec<Diagnostic>,
    last_error: Option<String>,
}

#[derive(Default)]
pub struct DiagDbState {
    inner: RwLock<Inner>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportParams {
    pub path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServiceParams {
    #[serde(default)]
    pub ecu: Option<String>,
    pub name: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    source: String,
    kind: radeau_diagdb::DbKind,
    version: Option<String>,
    ecus: Vec<String>,
    services: usize,
    errors: usize,
    warnings: usize,
    diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagDbStatus {
    loaded: bool,
    source: Option<String>,
    kind: Option<radeau_diagdb::DbKind>,
    version: Option<String>,
    ecu_count: usize,
    service_count: usize,
    errors: usize,
    warnings: usize,
    last_error: Option<String>,
    diagnostics: Vec<Diagnostic>,
    ecus: Vec<EcuSummary>,
}

fn count(ds: &[Diagnostic], s: Severity) -> usize {
    ds.iter().filter(|d| d.severity == s).count()
}

impl DiagDbState {
    /// DG-046: imports `path`; a failed import keeps the previous database
    /// and records the error in `lastError`.
    pub fn import_blocking(&self, params: ImportParams) -> Result<ImportResult, String> {
        let result = radeau_diagdb::import_path(std::path::Path::new(&params.path));
        self.install(params.path, result)
    }

    fn install(
        &self,
        path: String,
        result: Result<(DiagDb, Vec<Diagnostic>), radeau_diagdb::ImportError>,
    ) -> Result<ImportResult, String> {
        let mut i = self.inner.write().map_err(|e| e.to_string())?;
        match result {
            Ok((db, diagnostics)) => {
                let out = ImportResult {
                    source: path.clone(),
                    kind: db.kind,
                    version: db.version.clone(),
                    ecus: db.ecus.iter().map(|e| e.id().to_string()).collect(),
                    services: db.service_count(),
                    errors: count(&diagnostics, Severity::Error),
                    warnings: count(&diagnostics, Severity::Warn),
                    diagnostics: diagnostics
                        .iter()
                        .take(MAX_STATUS_DIAGNOSTICS)
                        .cloned()
                        .collect(),
                };
                let db = Arc::new(db);
                // DG-055: the Trace detail decodes DIDs and RIDs with it.
                crate::uds_decode::set_active_db(Some(Arc::clone(&db)));
                i.db = Some(db);
                i.source = Some(path);
                i.diagnostics = diagnostics;
                i.last_error = None;
                Ok(out)
            }
            Err(e) => {
                let firsts: Vec<String> = e
                    .diagnostics
                    .iter()
                    .filter(|d| d.severity == Severity::Error)
                    .take(3)
                    .map(|d| format!("{}: {}", d.path, d.message))
                    .collect();
                let message = if firsts.is_empty() {
                    // A read error already names the file.
                    let m = e
                        .message
                        .strip_prefix(&format!("{path}: "))
                        .unwrap_or(&e.message);
                    format!("{path}: {m}")
                } else {
                    format!("{path}: {} ({})", e.message, firsts.join("; "))
                };
                i.last_error = Some(message.clone());
                Err(message)
            }
        }
    }

    pub fn status(&self) -> DiagDbStatus {
        let i = self.inner.read().expect("diagdb state poisoned");
        DiagDbStatus {
            loaded: i.db.is_some(),
            source: i.source.clone(),
            kind: i.db.as_ref().map(|d| d.kind),
            version: i.db.as_ref().and_then(|d| d.version.clone()),
            ecu_count: i.db.as_ref().map_or(0, |d| d.ecus.len()),
            service_count: i.db.as_ref().map_or(0, |d| d.service_count()),
            errors: count(&i.diagnostics, Severity::Error),
            warnings: count(&i.diagnostics, Severity::Warn),
            last_error: i.last_error.clone(),
            diagnostics: i
                .diagnostics
                .iter()
                .take(MAX_STATUS_DIAGNOSTICS)
                .cloned()
                .collect(),
            ecus: i
                .db
                .as_ref()
                .map(|d| d.ecus.iter().map(|e| e.summary()).collect())
                .unwrap_or_default(),
        }
    }

    fn db(&self) -> Result<Arc<DiagDb>, String> {
        self.inner
            .read()
            .map_err(|e| e.to_string())?
            .db
            .clone()
            .ok_or_else(|| "no diagnostic database loaded: call diag_db_import first".to_string())
    }

    /// DG-047: `diag_services`.
    pub fn services(&self, q: &ServiceQuery) -> Result<ServicesResult, String> {
        self.db()?.services(q)
    }

    /// DG-047: `diag_service`.
    pub fn service(&self, p: &ServiceParams) -> Result<ServiceDetail, String> {
        self.db()?.service(p.ecu.as_deref(), &p.name)
    }

    /// DG-050: the loaded database, for the DoIP console (service names,
    /// P2* by target) without holding the lock while it runs.
    pub fn snapshot(&self) -> Option<Arc<DiagDb>> {
        self.inner.read().ok()?.db.clone()
    }

    /// DG-048: P2 / P2* defaults for a DoIP target, for the tester to apply
    /// when the request or connection does not set its own.
    pub fn timings_for_address(&self, address: u16) -> Option<Timings> {
        self.db().ok()?.timings_for_address(address)
    }
}

/// VU-037: tells the DoIP page that the database changed (restored at start,
/// imported by an agent), so it shows what is loaded without a page switch.
pub fn emit_state(state: &DiagDbState, app: &crate::host::Engine) {
    let _ = app.emit("diagdb:state", state.status());
}

/// VU-037: a database that imported is imported again at the next start.
pub fn remember(app: &crate::host::Engine, path: &str) {
    app.state::<crate::settings::SettingsState>()
        .remember_diag_db(path);
}

pub async fn diag_db_import(
    path: String,
    state: State<'_, DiagDbState>,
    app: crate::host::Engine,
) -> Result<ImportResult, String> {
    // A 50 MB PDX takes a second or two: parse off the async workers.
    let p = path.clone();
    let result =
        crate::host::spawn_blocking(move || radeau_diagdb::import_path(std::path::Path::new(&p)))
            .await
            .map_err(|e| format!("diagnostic database import worker failed: {e}"))?;
    let out = state.install(path.clone(), result);
    if out.is_ok() {
        remember(&app, &path);
    }
    emit_state(state.inner(), &app);
    out
}

pub fn diag_db_status(state: State<DiagDbState>) -> DiagDbStatus {
    state.status()
}

pub fn diag_services(
    query: ServiceQuery,
    state: State<DiagDbState>,
) -> Result<ServicesResult, String> {
    state.services(&query)
}

pub fn diag_service(
    params: ServiceParams,
    state: State<DiagDbState>,
) -> Result<ServiceDetail, String> {
    state.service(&params)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(rel: &str) -> String {
        format!("{}/../../fixtures/{rel}", env!("CARGO_MANIFEST_DIR"))
    }

    // DG-046, DG-047, DG-048 through the app state.
    // DG-046, DG-047, DG-048 through the app state.
    #[test]
    fn failed_import_keeps_the_previous_database() {
        let s = DiagDbState::default();
        assert!(!s.status().loaded);
        assert!(s
            .services(&ServiceQuery::default())
            .unwrap_err()
            .contains("diag_db_import"));
        let ok = s
            .import_blocking(ImportParams {
                path: fixture("odx/synthetic-bcm.pdx"),
            })
            .unwrap();
        assert_eq!(ok.ecus, ["BCM", "BCM_HW2_SW5"]);
        assert_eq!(ok.services, 47);
        let err = s
            .import_blocking(ImportParams {
                path: fixture("arxml/adaptive-r19.arxml"),
            })
            .unwrap_err();
        assert!(err.contains("DIAGNOSTIC-SERVICE-TABLE"), "{err}");
        let err2 = s
            .import_blocking(ImportParams {
                path: fixture("odx/does-not-exist.pdx"),
            })
            .unwrap_err();
        let st = s.status();
        assert!(st.loaded);
        assert_eq!(st.kind, Some(radeau_diagdb::DbKind::Odx));
        assert_eq!(st.service_count, 47);
        assert_eq!(st.last_error.as_deref(), Some(err2.as_str()));
        assert_eq!(st.ecus[1].timings.p2_ms, Some(80.0));
        let r = s
            .services(&ServiceQuery {
                query: Some("read VIN".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r.total, 2);
        assert_eq!(s.timings_for_address(0x1A01).unwrap().p2_ms, Some(80.0));
        // A good import clears the error and replaces the database.
        s.import_blocking(ImportParams {
            path: fixture("dext/synthetic-dext.arxml"),
        })
        .unwrap();
        let st = s.status();
        assert_eq!(
            (st.kind, st.last_error),
            (Some(radeau_diagdb::DbKind::Dext), None)
        );
        assert_eq!(s.timings_for_address(0x1A01).unwrap().p2_ms, Some(50.0));
    }
}
