//! The desktop app's Tauri commands: thin wrappers that hand the engine's
//! state to the engine functions of the same name (HL-001). Parameter names
//! and result types are the engine's, so the WebView's invoke calls are
//! unchanged.

use radeau_engine::Engine;

#[tauri::command]
pub fn capture_start(
    engine: tauri::State<'_, Engine>,
    source: radeau_engine::capture::SourceSpec,
) -> Result<(), String> {
    // DM-006: the demo's Simulator link works again after a restart.
    if let radeau_engine::capture::SourceSpec::Sim { addr } = &source {
        if crate::demo::ensure_for_sim_link(addr) {
            // CN-041: its CAN buses need the demo's databases, which are not
            // remembered. Without them the capture still runs, CAN unnamed.
            let _ = engine
                .state::<radeau_engine::catalog::CatalogState>()
                .use_demo_databases(engine.inner());
        }
    }
    radeau_engine::capture::capture_start(engine.state(), engine.inner().clone(), source)
}

#[tauri::command]
pub fn capture_stop(engine: tauri::State<'_, Engine>) -> Result<(), String> {
    radeau_engine::capture::capture_stop(engine.state(), engine.inner().clone())
}

/// AU-003: the run state the WebView asks for when it loads.
#[tauri::command]
pub fn capture_status(
    engine: tauri::State<'_, Engine>,
) -> radeau_engine::capture::CaptureStatusDto {
    radeau_engine::capture::capture_status(engine.state())
}

#[tauri::command]
pub fn capture_list_interfaces() -> Result<Vec<radeau_engine::capture::InterfaceInfo>, String> {
    radeau_engine::capture::capture_list_interfaces()
}

/// CN-043: the CAN interfaces of this machine (none outside Linux).
#[tauri::command]
pub async fn capture_list_can_interfaces() -> radeau_engine::can_source::CanInterfacesDto {
    radeau_engine::can_source::interfaces()
}

#[tauri::command]
pub fn ack_frames(engine: tauri::State<'_, Engine>, n: u32) -> Result<(), String> {
    radeau_engine::capture::ack_frames(engine.state(), n)
}

#[tauri::command]
pub fn export_ring(
    engine: tauri::State<'_, Engine>,
    path: String,
) -> Result<radeau_engine::capture::ExportSummary, String> {
    radeau_engine::capture::export_ring(engine.state(), engine.inner().clone(), path)
}

#[tauri::command]
pub fn catalog_model(engine: tauri::State<'_, Engine>) -> radeau_engine::catalog::CatalogModel {
    radeau_engine::catalog::catalog_model(engine.state())
}

#[tauri::command]
pub fn catalog_load(engine: tauri::State<'_, Engine>) {
    radeau_engine::catalog::catalog_load(engine.state(), engine.inner().clone())
}

#[tauri::command]
pub fn catalog_unload(engine: tauri::State<'_, Engine>) {
    radeau_engine::catalog::catalog_unload(engine.state(), engine.inner().clone())
}

#[tauri::command]
pub async fn catalog_import(
    engine: tauri::State<'_, Engine>,
    path: String,
    more: Option<Vec<String>>,
) -> Result<radeau_engine::catalog::CatalogImport, String> {
    let app = engine.inner().clone();
    match more {
        Some(more) if !more.is_empty() => {
            let paths = [vec![path], more].concat();
            radeau_engine::catalog::catalog_import_files(paths, engine.state(), app).await
        }
        _ => radeau_engine::catalog::catalog_import(path, engine.state(), app).await,
    }
}

#[tauri::command]
pub async fn catalog_reload(
    engine: tauri::State<'_, Engine>,
) -> Result<radeau_engine::catalog::CatalogImport, String> {
    radeau_engine::catalog::catalog_reload(engine.state(), engine.inner().clone()).await
}

#[tauri::command]
pub fn catalog_database_remove(engine: tauri::State<'_, Engine>, id: u16) -> Result<(), String> {
    radeau_engine::catalog::catalog_database_change(
        id,
        radeau_engine::catalog::DatabaseChange::Remove,
        engine.state(),
        engine.inner().clone(),
    )
}

#[tauri::command]
pub fn catalog_database_channels(
    engine: tauri::State<'_, Engine>,
    id: u16,
    channels: Option<Vec<u8>>,
) -> Result<(), String> {
    radeau_engine::catalog::catalog_database_change(
        id,
        radeau_engine::catalog::DatabaseChange::Channels(channels),
        engine.state(),
        engine.inner().clone(),
    )
}

#[tauri::command]
pub fn catalog_diagnostics(engine: tauri::State<'_, Engine>) -> Vec<radeau_catalog::Diagnostic> {
    radeau_engine::catalog::catalog_diagnostics(engine.state())
}

#[tauri::command]
pub async fn diag_db_import(
    engine: tauri::State<'_, Engine>,
    path: String,
) -> Result<radeau_engine::diagdb::ImportResult, String> {
    radeau_engine::diagdb::diag_db_import(path, engine.state(), engine.inner().clone()).await
}

#[tauri::command]
pub fn diag_db_status(engine: tauri::State<'_, Engine>) -> radeau_engine::diagdb::DiagDbStatus {
    radeau_engine::diagdb::diag_db_status(engine.state())
}

#[tauri::command]
pub fn diag_services(
    engine: tauri::State<'_, Engine>,
    query: radeau_diagdb::ServiceQuery,
) -> Result<radeau_diagdb::ServicesResult, String> {
    radeau_engine::diagdb::diag_services(query, engine.state())
}

#[tauri::command]
pub fn diag_service(
    engine: tauri::State<'_, Engine>,
    params: radeau_engine::diagdb::ServiceParams,
) -> Result<radeau_diagdb::query::ServiceDetail, String> {
    radeau_engine::diagdb::diag_service(params, engine.state())
}

#[tauri::command]
pub async fn frame_detail(
    engine: tauri::State<'_, Engine>,
    idx: u64,
) -> Result<radeau_engine::dissect::FrameDetail, String> {
    radeau_engine::dissect::frame_detail(engine.state(), engine.state(), idx).await
}

/// TR-025: a page of rows of an opened capture file.
#[tauri::command]
pub async fn trace_file_page(
    engine: tauri::State<'_, Engine>,
    query: radeau_engine::tracefile::FilePageQuery,
) -> Result<radeau_engine::tracefile::FilePage, String> {
    radeau_engine::tracefile::trace_file_page_cmd(engine.inner().clone(), query).await
}

/// TR-025: the filter popover's options over a whole file.
#[tauri::command]
pub async fn trace_file_distinct(
    engine: tauri::State<'_, Engine>,
    query: radeau_engine::tracefile::FileDistinctQuery,
) -> Result<radeau_engine::tracefile::FileDistinct, String> {
    radeau_engine::tracefile::trace_file_distinct_cmd(engine.inner().clone(), query).await
}

/// TR-025: the detail of frame `frame` (from 1) of a file.
#[tauri::command]
pub async fn trace_file_frame(
    engine: tauri::State<'_, Engine>,
    path: String,
    frame: u64,
) -> Result<radeau_engine::dissect::FrameDetail, String> {
    radeau_engine::tracefile::trace_file_frame_cmd(engine.inner().clone(), path, frame).await
}

#[tauri::command]
pub async fn signal_samples(
    engine: tauri::State<'_, Engine>,
    query: radeau_engine::signals::SignalQuery,
) -> Result<radeau_engine::signals::SignalBatch, String> {
    radeau_engine::signals::signal_samples(engine.state(), engine.state(), engine.state(), query)
        .await
}

#[tauri::command]
pub fn dependency_probe() -> Vec<radeau_engine::deps::DependencyRow> {
    radeau_engine::diag::dependency_probe()
}

#[tauri::command]
pub fn diagnostics_report(engine: tauri::State<'_, Engine>) -> String {
    radeau_engine::diag::diagnostics_report(engine.state())
}

#[tauri::command]
pub fn app_info() -> radeau_engine::diag::AppInfo {
    radeau_engine::diag::app_info()
}

#[tauri::command]
pub fn log_path() -> Option<String> {
    radeau_engine::diag::log_path()
}

#[tauri::command]
pub fn open_url(url: String) -> Result<(), String> {
    radeau_engine::diag::open_url(url)
}

#[tauri::command]
pub async fn trace_analyze(
    engine: tauri::State<'_, Engine>,
    from: radeau_engine::analysis::AnalysisFrom,
    sections: Option<radeau_engine::analysis::Sections>,
) -> Result<radeau_engine::analysis::AnalysisReport, String> {
    radeau_engine::analysis::trace_analyze(from, sections, engine.state(), engine.inner().clone())
        .await
}

#[tauri::command]
pub fn recording_state(
    engine: tauri::State<'_, Engine>,
) -> radeau_engine::recording::RecordingStateDto {
    radeau_engine::recording::recording_state(engine.state())
}

#[tauri::command]
pub fn recording_arm(
    engine: tauri::State<'_, Engine>,
    armed: bool,
) -> Result<radeau_engine::recording::RecordingStateDto, String> {
    radeau_engine::recording::recording_arm(
        engine.state(),
        engine.state(),
        engine.inner().clone(),
        armed,
    )
}

#[tauri::command]
pub fn recording_dir_get(engine: tauri::State<'_, Engine>) -> String {
    radeau_engine::recording::recording_dir_get(engine.state())
}

#[tauri::command]
pub fn recording_dir_set(engine: tauri::State<'_, Engine>, path: String) -> Result<String, String> {
    radeau_engine::recording::recording_dir_set(engine.state(), engine.inner().clone(), path)
}

#[tauri::command]
pub fn recording_rotate_set(
    engine: tauri::State<'_, Engine>,
    mib: u32,
) -> Result<radeau_engine::recording::RecordingStateDto, String> {
    radeau_engine::recording::recording_rotate_set(engine.state(), engine.inner().clone(), mib)
}

#[tauri::command]
pub fn recording_list(
    engine: tauri::State<'_, Engine>,
) -> Vec<radeau_engine::recording::RecordingInfo> {
    radeau_engine::recording::recording_list(engine.state())
}

#[tauri::command]
pub async fn replay_open(
    engine: tauri::State<'_, Engine>,
    path: String,
    set: Option<bool>,
) -> Result<radeau_engine::replay::ReplayInfo, String> {
    radeau_engine::replay::replay_open(engine.state(), engine.inner().clone(), path, set).await
}

#[tauri::command]
pub fn replay_close(
    engine: tauri::State<'_, Engine>,
) -> Result<radeau_engine::replay::ReplayClosed, String> {
    radeau_engine::replay::replay_close(
        engine.state::<radeau_engine::replay::ReplayState>().inner(),
        engine
            .state::<radeau_engine::capture::CaptureState>()
            .inner(),
        engine.inner(),
    )
}

#[tauri::command]
pub fn replay_play(
    engine: tauri::State<'_, Engine>,
) -> Result<radeau_engine::replay::ReplayPosition, String> {
    radeau_engine::replay::replay_play(engine.state(), engine.state(), engine.inner().clone())
}

#[tauri::command]
pub fn replay_status(engine: tauri::State<'_, Engine>) -> radeau_engine::replay::ReplayStatus {
    radeau_engine::replay::replay_status(engine.state())
}

#[tauri::command]
pub fn replay_pause(
    engine: tauri::State<'_, Engine>,
) -> Result<radeau_engine::replay::ReplayPosition, String> {
    radeau_engine::replay::replay_pause(engine.state(), engine.inner().clone())
}

#[tauri::command]
pub fn replay_step(
    engine: tauri::State<'_, Engine>,
) -> Result<radeau_engine::replay::ReplayPosition, String> {
    radeau_engine::replay::replay_step(engine.state(), engine.inner().clone())
}

#[tauri::command]
pub fn replay_seek(
    engine: tauri::State<'_, Engine>,
    t_ns: u64,
) -> Result<radeau_engine::replay::ReplayPosition, String> {
    radeau_engine::replay::replay_seek(engine.state(), engine.inner().clone(), t_ns)
}

#[tauri::command]
pub fn replay_set_speed(
    engine: tauri::State<'_, Engine>,
    speed: Option<f64>,
) -> Result<radeau_engine::replay::ReplayPosition, String> {
    radeau_engine::replay::replay_set_speed(engine.state(), engine.inner().clone(), speed)
}

#[tauri::command]
pub async fn export_jsonl(
    engine: tauri::State<'_, Engine>,
    path: String,
    from: radeau_engine::export::ExportFrom,
) -> Result<radeau_engine::export::ExportJsonlResult, String> {
    radeau_engine::export::export_jsonl(path, from, engine.state(), engine.inner().clone()).await
}

#[tauri::command]
pub fn restbus_load(
    engine: tauri::State<'_, Engine>,
    path: Option<String>,
    text: Option<String>,
    example: Option<bool>,
) -> Result<radeau_engine::restbus::RestbusStatus, String> {
    radeau_engine::restbus::restbus_load(engine.state(), engine.state(), path, text, example)
}

#[tauri::command]
pub fn restbus_unload(engine: tauri::State<'_, Engine>) -> Result<(), String> {
    radeau_engine::restbus::restbus_unload(engine.state(), engine.state())
}

#[tauri::command]
pub fn restbus_start(
    engine: tauri::State<'_, Engine>,
    target: radeau_engine::restbus::RestbusTarget,
) -> Result<radeau_engine::restbus::RestbusStatus, String> {
    radeau_engine::restbus::restbus_start(engine.inner().clone(), target)
}

#[tauri::command]
pub fn restbus_stop(
    engine: tauri::State<'_, Engine>,
) -> Result<radeau_engine::restbus::RestbusStatus, String> {
    radeau_engine::restbus::restbus_stop(engine.state())
}

#[tauri::command]
pub fn restbus_status(engine: tauri::State<'_, Engine>) -> radeau_engine::restbus::RestbusStatus {
    radeau_engine::restbus::restbus_status(engine.state())
}

#[tauri::command]
pub fn restbus_update(
    engine: tauri::State<'_, Engine>,
    update: radeau_engine::restbus::RestbusUpdate,
) -> Result<radeau_engine::restbus::RestbusStatus, String> {
    radeau_engine::restbus::restbus_update(engine.state(), engine.state(), update)
}

#[tauri::command]
pub fn restbus_send(
    engine: tauri::State<'_, Engine>,
    name: String,
) -> Result<radeau_engine::restbus::RestbusStatus, String> {
    radeau_engine::restbus::restbus_send(engine.state(), name)
}

#[tauri::command]
pub fn restbus_example() -> String {
    radeau_engine::restbus::restbus_example()
}

#[tauri::command]
pub fn restbus_signals(
    engine: tauri::State<'_, Engine>,
    name: Option<String>,
) -> Result<Vec<radeau_restbus::MessageSignals>, String> {
    radeau_engine::restbus::restbus_signals(engine.state(), name)
}

#[tauri::command]
pub fn restbus_set_signal(
    engine: tauri::State<'_, Engine>,
    params: radeau_engine::restbus::SetSignalParams,
) -> Result<Vec<radeau_restbus::MessageSignals>, String> {
    radeau_engine::restbus::restbus_set_signal(engine.state(), engine.state(), params)
}

#[tauri::command]
pub fn restbus_catalog_add(
    engine: tauri::State<'_, Engine>,
    params: radeau_engine::restbus::CatalogAddParams,
) -> Result<radeau_engine::restbus::CatalogAddResult, String> {
    radeau_engine::restbus::restbus_catalog_add(
        engine.state(),
        engine.state(),
        engine.state(),
        params,
    )
}

#[tauri::command]
pub fn restbus_export(engine: tauri::State<'_, Engine>) -> Result<String, String> {
    radeau_engine::restbus::restbus_export(engine.state())
}

#[tauri::command]
pub async fn doip_call(
    engine: tauri::State<'_, Engine>,
    method: String,
    params: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    radeau_engine::doip::doip_call(engine.inner().clone(), method, params).await
}

/// SC-008: Protocols › SOME/IP-SD › Subscriptions.
#[tauri::command]
pub async fn sd_client_call(
    engine: tauri::State<'_, Engine>,
    method: String,
    params: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    radeau_engine::sd_client::sd_client_call(engine.inner().clone(), method, params).await
}

/// AU-032: the Automation view's script runner.
#[tauri::command]
pub async fn script_call(
    engine: tauri::State<'_, Engine>,
    method: String,
    params: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    radeau_engine::scripts::script_call(engine.inner().clone(), method, params).await
}

#[tauri::command]
pub fn doip_set_allow_remote(
    engine: tauri::State<'_, Engine>,
    allow: bool,
) -> Result<bool, String> {
    radeau_engine::doip::doip_set_allow_remote(engine.state(), allow)
}

#[tauri::command]
pub fn settings_get(engine: tauri::State<'_, Engine>) -> radeau_engine::settings::SettingsView {
    radeau_engine::settings::settings_get(engine.state())
}

#[tauri::command]
pub fn settings_set_ui(
    engine: tauri::State<'_, Engine>,
    patch: std::collections::BTreeMap<String, serde_json::Value>,
) -> Result<(), String> {
    radeau_engine::settings::settings_set_ui(engine.state(), patch)
}

#[tauri::command]
pub fn settings_set_autosave(
    engine: tauri::State<'_, Engine>,
    on: bool,
) -> Result<radeau_engine::settings::SettingsView, String> {
    radeau_engine::settings::settings_set_autosave(engine.state(), engine.state(), on)
}

#[tauri::command]
pub fn settings_reset(
    engine: tauri::State<'_, Engine>,
) -> Result<radeau_engine::settings::SettingsView, String> {
    radeau_engine::settings::settings_reset(engine.state())
}

#[tauri::command]
pub fn settings_set_capture(
    engine: tauri::State<'_, Engine>,
    capture: serde_json::Value,
) -> Result<(), String> {
    radeau_engine::settings::settings_set_capture(engine.state(), capture)
}

#[tauri::command]
pub fn restbus_presets(
    engine: tauri::State<'_, Engine>,
) -> Result<Vec<radeau_engine::settings::PresetInfo>, String> {
    radeau_engine::settings::restbus_presets(engine.state())
}

#[tauri::command]
pub fn restbus_preset_save(
    engine: tauri::State<'_, Engine>,
    params: radeau_engine::settings::PresetParams,
) -> Result<radeau_engine::settings::PresetInfo, String> {
    radeau_engine::settings::restbus_preset_save(engine.state(), engine.state(), params)
}

#[tauri::command]
pub fn restbus_preset_load(
    engine: tauri::State<'_, Engine>,
    params: radeau_engine::settings::PresetParams,
) -> Result<radeau_engine::restbus::RestbusStatus, String> {
    radeau_engine::settings::restbus_preset_load(engine.state(), engine.state(), params)
}

#[tauri::command]
pub fn restbus_preset_import(
    engine: tauri::State<'_, Engine>,
    params: radeau_engine::settings::PresetImportParams,
) -> Result<radeau_engine::settings::PresetInfo, String> {
    radeau_engine::settings::restbus_preset_import(engine.state(), params)
}

#[tauri::command]
pub fn restbus_preset_delete(
    engine: tauri::State<'_, Engine>,
    params: radeau_engine::settings::PresetParams,
) -> Result<(), String> {
    radeau_engine::settings::restbus_preset_delete(engine.state(), params)
}

#[tauri::command]
pub fn restbus_export_file(
    engine: tauri::State<'_, Engine>,
    path: String,
) -> Result<String, String> {
    radeau_engine::settings::restbus_export_file(engine.state(), path)
}

/// AU-035: the node plane's nodes for the Network view.
#[tauri::command]
pub fn nodes_list(engine: tauri::State<'_, Engine>) -> radeau_engine::nodeplane::NodesList {
    radeau_engine::nodeplane::nodes_list(&engine)
}

#[tauri::command]
pub async fn topology_snapshot(
    engine: tauri::State<'_, Engine>,
    path: Option<String>,
) -> Result<radeau_engine::topology::TopologySnapshot, String> {
    radeau_engine::topology::topology_snapshot(engine.state(), engine.state(), path)
}

/// NV-002: the SOME/IP-SD page's state machine.
// The four model commands are async: with a path they read a whole file,
// which must not block the window (CP-048).
#[tauri::command]
pub async fn sd_state(
    engine: tauri::State<'_, Engine>,
    path: Option<String>,
) -> Result<radeau_engine::sd_state::SdSnapshot, String> {
    radeau_engine::sd_state::sd_state(
        engine.state(),
        engine.state(),
        radeau_engine::sd_state::SdStateParams { path },
    )
}

/// CN-032: the CAN page's channels and identifiers.
#[tauri::command]
pub async fn can_state(
    engine: tauri::State<'_, Engine>,
    path: Option<String>,
) -> Result<radeau_engine::can_state::CanSnapshot, String> {
    radeau_engine::can_state::can_state(
        engine.state(),
        engine.state(),
        radeau_engine::can_state::CanStateParams { path },
    )
}

/// NV-003: the PTP page's gPTP model.
#[tauri::command]
pub async fn ptp_state(
    engine: tauri::State<'_, Engine>,
    path: Option<String>,
) -> Result<radeau_engine::ptp_state::PtpSnapshot, String> {
    radeau_engine::ptp_state::ptp_state(
        engine.state(),
        radeau_engine::ptp_state::PtpStateParams { path },
    )
}

/// AU-027: the Signals view reports its plotted signals after every change.
#[tauri::command]
pub fn plot_report(engine: tauri::State<'_, Engine>, report: radeau_engine::plot::PlotReport) {
    radeau_engine::plot::plot_report(engine.state(), engine.state(), report)
}

/// MG-004: the Signals view hands over a pane's CSV to write (the Export
/// button, or the answer to an agent's `plot_export_csv`).
#[tauri::command]
pub fn plot_export_write(
    engine: tauri::State<'_, Engine>,
    csv: radeau_engine::plot::PlotCsv,
) -> Result<radeau_engine::plot::PlotExportDone, String> {
    radeau_engine::plot::plot_export_write(engine.state(), csv)
}

/// AU-027: the Signals view reads an agent's layout when it starts.
#[tauri::command]
pub fn plot_state(engine: tauri::State<'_, Engine>) -> radeau_engine::plot::PlotApply {
    radeau_engine::plot::plot_state(engine.state())
}
