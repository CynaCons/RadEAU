//! Automation method dispatch (AU-003/AU-004).

use crate::host::Engine;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::export::ExportFrom;

type RpcResult = Result<Value, (i64, String)>;

/// AU-032: refused for clients that are not on this machine.
pub(crate) const SCRIPTS_LOCAL_ONLY: &str =
    "running scripts is only allowed for clients on this machine";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CaptureStartParams {
    source: crate::capture::SourceSpec,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecordingStartParams {
    /// AU-024: write the recording to exactly this file.
    #[serde(default)]
    path: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExportJsonlParams {
    path: String,
    from: ExportFrom,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReplayOpenParams {
    path: String,
    /// CP-043: false opens one part of a rotated recording alone.
    #[serde(default)]
    set: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReplaySeekParams {
    t_ns: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReplaySetSpeedParams {
    speed: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TraceFrameParams {
    idx: u64,
    /// AU-029: `{kind:"file", path}` dissects frame `idx` (from 1) of a file.
    from: Option<crate::rows::TraceFrom>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TraceAnalyzeParams {
    #[serde(default)]
    from: Option<crate::analysis::AnalysisFrom>,
    #[serde(default)]
    sections: Option<crate::analysis::Sections>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RestbusStartParams {
    target: crate::restbus::RestbusTarget,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RestbusSendParams {
    name: String,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct TraceStatsResult {
    session: crate::capture::CaptureStatusDto,
    ring: crate::rows::RingStats,
}

pub fn dispatch(
    app: &Engine,
    method: &str,
    params: Option<Value>,
    client_loopback: bool,
) -> RpcResult {
    // DG-053: the console from the trace only reads the capture.
    if method == "doip_trace_history" {
        return crate::doip_console::trace_history(app, params.unwrap_or(Value::Null)).map_err(
            |e| {
                if e.starts_with("invalid params") {
                    (-32602, e)
                } else {
                    domain(e)
                }
            },
        );
    }
    // DG-007, SRS_diagnostics §11: the DoIP tester and raw UDS.
    if crate::doip::is_doip_method(method) {
        let settings = app.state::<crate::settings::SettingsState>();
        if !crate::doip::remote_allowed(client_loopback, &settings) {
            return Err((
                -32003,
                "diagnostics from remote automation clients are off (Settings > Automation > Allow diagnostics from remote clients)".into(),
            ));
        }
        return match crate::doip::dispatch(
            method,
            params.unwrap_or(Value::Null),
            app.state::<crate::doip::DoipState>().inner(),
            &settings,
            app.state::<crate::capture::CaptureState>().inner(),
            app.state::<crate::diagdb::DiagDbState>().inner(),
        ) {
            Some(Ok(v)) => Ok(v),
            Some(Err(e)) if e.starts_with("invalid params") => Err((-32602, e)),
            Some(Err(e)) => Err(domain(e)),
            None => Err((-32601, "unknown method".into())),
        };
    }
    // SC-008: the SOME/IP-SD client (SRS_sd_client.md).
    if crate::sd_client::is_sd_client_method(method) {
        return match crate::sd_client::dispatch(
            method,
            params.unwrap_or(Value::Null),
            app.state::<crate::sd_client::SdClientState>().inner(),
            app.state::<crate::settings::SettingsState>().inner(),
        ) {
            Some(Ok(v)) => Ok(v),
            Some(Err(e)) if e.starts_with("invalid params") => Err((-32602, e)),
            Some(Err(e)) => Err(domain(e)),
            None => Err((-32601, "unknown method".into())),
        };
    }
    match method {
        "capture_list_sources" => {
            let interfaces = crate::capture::list_interfaces().map_err(domain)?;
            let can = crate::can_source::interfaces();
            Ok(json!({
                "kinds": capture_kinds(),
                "interfaces": interfaces,
                "canInterfaces": can.interfaces,
                // CN-048: why a driver offers no channel.
                "canDriverNotes": can.notes,
            }))
        }
        "capture_start" => {
            let params: CaptureStartParams = parse(params)?;
            crate::capture::start_session(
                app.state::<crate::capture::CaptureState>().inner(),
                app.clone(),
                params.source,
            )
            .map_err(domain)?;
            Ok(json!({ "started": true }))
        }
        "capture_stop" => {
            crate::capture::stop_session(app.state::<crate::capture::CaptureState>().inner())
                .map_err(domain)?;
            Ok(json!({ "stopped": true }))
        }
        "capture_status" => serde_json::to_value(
            app.state::<crate::capture::CaptureState>()
                .automation_status(),
        )
        .map_err(encode),
        "recording_start" => {
            let params: RecordingStartParams = parse(params)?;
            let recording = app.state::<crate::recording::RecordingState>();
            if let Some(path) = params.path.as_deref() {
                recording.set_next_path(path).map_err(domain)?;
            }
            serde_json::to_value(
                crate::recording::set_recording_armed(
                    recording.inner(),
                    app.state::<crate::capture::CaptureState>().is_running(),
                    app,
                    true,
                )
                .map_err(domain)?,
            )
            .map_err(encode)
        }
        "recording_stop" => serde_json::to_value(
            crate::recording::set_recording_armed(
                app.state::<crate::recording::RecordingState>().inner(),
                app.state::<crate::capture::CaptureState>().is_running(),
                app,
                false,
            )
            .map_err(domain)?,
        )
        .map_err(encode),
        "recording_status" => {
            serde_json::to_value(app.state::<crate::recording::RecordingState>().snapshot())
                .map_err(encode)
        }
        "recording_list" => serde_json::to_value(crate::recording::list_recordings(
            app.state::<crate::recording::RecordingState>().inner(),
        ))
        .map_err(encode),
        "export_jsonl" => {
            let params: ExportJsonlParams = parse(params)?;
            let catalog = app.state::<crate::catalog::CatalogState>();
            let capture = app.state::<crate::capture::CaptureState>();
            serde_json::to_value(
                catalog
                    .with_active(|active| {
                        crate::export::export_jsonl_for_automation(
                            params.path,
                            params.from,
                            capture.inner(),
                            active,
                        )
                    })
                    .map_err(domain)?,
            )
            .map_err(encode)
        }
        "replay_open" => {
            let params: ReplayOpenParams = parse(params)?;
            serde_json::to_value(
                crate::replay::replay_open_blocking(
                    app.state::<crate::replay::ReplayState>().inner(),
                    app,
                    params.path,
                    params.set,
                )
                .map_err(domain)?,
            )
            .map_err(encode)
        }
        "replay_close" => serde_json::to_value(
            crate::replay::replay_close(
                app.state::<crate::replay::ReplayState>().inner(),
                app.state::<crate::capture::CaptureState>().inner(),
                app,
            )
            .map_err(domain)?,
        )
        .map_err(encode),
        "replay_play" => serde_json::to_value(
            crate::replay::replay_play_inner(
                app.state::<crate::replay::ReplayState>().inner(),
                app.state::<crate::capture::CaptureState>().inner(),
                app,
            )
            .map_err(domain)?,
        )
        .map_err(encode),
        "replay_pause" => serde_json::to_value(
            crate::replay::replay_pause_inner(
                app.state::<crate::replay::ReplayState>().inner(),
                app,
            )
            .map_err(domain)?,
        )
        .map_err(encode),
        "replay_step" => serde_json::to_value(
            crate::replay::replay_step_inner(
                app.state::<crate::replay::ReplayState>().inner(),
                app,
            )
            .map_err(domain)?,
        )
        .map_err(encode),
        "replay_seek" => {
            let params: ReplaySeekParams = parse(params)?;
            serde_json::to_value(
                crate::replay::replay_seek_inner(
                    app.state::<crate::replay::ReplayState>().inner(),
                    app,
                    params.t_ns,
                )
                .map_err(domain)?,
            )
            .map_err(encode)
        }
        "replay_set_speed" => {
            let params: ReplaySetSpeedParams = parse(params)?;
            serde_json::to_value(
                crate::replay::replay_set_speed_inner(
                    app.state::<crate::replay::ReplayState>().inner(),
                    app,
                    params.speed,
                )
                .map_err(domain)?,
            )
            .map_err(encode)
        }
        "replay_status" => serde_json::to_value(
            app.state::<crate::replay::ReplayState>()
                .automation_status(),
        )
        .map_err(encode),
        // AU-006: the same dissection the UI's frame_detail returns.
        "trace_frame" => {
            let params: TraceFrameParams = parse(params)?;
            let catalog = app.state::<crate::catalog::CatalogState>();
            let capture = app.state::<crate::capture::CaptureState>();
            let detail = match &params.from {
                Some(crate::rows::TraceFrom::File { path }) => catalog.with_active(|active| {
                    crate::tracefile::trace_file_frame(
                        app.state::<crate::replay::ReplayState>().inner(),
                        path,
                        params.idx,
                        active,
                    )
                }),
                _ => catalog.with_active(|active| capture.frame_detail(params.idx, active)),
            };
            serde_json::to_value(detail.map_err(domain)?).map_err(encode)
        }
        "trace_query" => {
            let query: crate::rows::TraceQuery = parse(params)?;
            if query.limit.is_some_and(|limit| !(1..=500).contains(&limit)) {
                return Err((-32602, "limit must be 1..=500".into()));
            }
            let catalog = app.state::<crate::catalog::CatalogState>();
            let result = catalog.with_active(|active| match &query.from {
                Some(crate::rows::TraceFrom::File { path }) => crate::tracefile::trace_query_file(
                    app.state::<crate::replay::ReplayState>().inner(),
                    path,
                    &query,
                    active,
                )
                .map_err(domain),
                _ => crate::rows::trace_query_named(
                    app.state::<crate::capture::CaptureState>().inner(),
                    &query,
                    active,
                )
                .map_err(invalid_trace_params),
            })?;
            serde_json::to_value(result).map_err(encode)
        }
        "trace_stats" => serde_json::to_value(TraceStatsResult {
            session: app
                .state::<crate::capture::CaptureState>()
                .automation_status(),
            ring: crate::rows::trace_stats_ring(
                app.state::<crate::capture::CaptureState>().inner(),
            ),
        })
        .map_err(encode),
        // AU-023: empty the trace (ring + message statistics) mid-capture.
        "trace_clear" => {
            let cleared = app
                .state::<crate::capture::CaptureState>()
                .clear_trace()
                .map_err(domain)?;
            let _ = app.emit(crate::capture::EVENT_TRACE_CLEARED, &cleared);
            serde_json::to_value(cleared).map_err(encode)
        }
        // AU-022: per-message count, first/last time, min/mean/max interval.
        "message_stats" => {
            let query: crate::msgstats::MessageStatsQuery = parse(params)?;
            serde_json::to_value(
                app.state::<crate::capture::CaptureState>()
                    .message_stats(&query)
                    .map_err(invalid_trace_params)?,
            )
            .map_err(encode)
        }
        // AU-025: stop capture, rest-bus and recording, then end the process.
        "app_shutdown" => {
            if !app.can_shut_down() {
                return Err((-32004, "this host cannot be shut down remotely".into()));
            }
            let engine = app.clone();
            std::thread::Builder::new()
                .name("app-shutdown".into())
                .spawn(move || {
                    // Let the reply leave before the process goes.
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    engine.stop_all();
                    engine.request_shutdown();
                })
                .map_err(|e| domain(format!("spawn shutdown: {e}")))?;
            Ok(json!({ "shuttingDown": true }))
        }
        // AN-007: trace_analyze / service_summary / timing_report.
        "trace_analyze" => {
            let params: TraceAnalyzeParams = parse(params)?;
            let catalog = app.state::<crate::catalog::CatalogState>();
            let capture = app.state::<crate::capture::CaptureState>();
            serde_json::to_value(
                catalog
                    .with_active(|active| {
                        crate::analysis::analyze(
                            capture.inner(),
                            &params.from.unwrap_or(crate::analysis::AnalysisFrom::Ring),
                            &params.sections.unwrap_or_default(),
                            active,
                        )
                    })
                    .map_err(domain)?,
            )
            .map_err(encode)
        }
        "service_summary" => {
            let params: crate::analysis::ServiceSummaryParams = parse(params)?;
            let catalog = app.state::<crate::catalog::CatalogState>();
            let capture = app.state::<crate::capture::CaptureState>();
            serde_json::to_value(
                catalog
                    .with_active(|active| {
                        crate::analysis::service_summary(capture.inner(), params, active)
                    })
                    .map_err(domain)?,
            )
            .map_err(encode)
        }
        "timing_report" => {
            let params: crate::analysis::TimingReportParams = parse(params)?;
            let catalog = app.state::<crate::catalog::CatalogState>();
            let capture = app.state::<crate::capture::CaptureState>();
            serde_json::to_value(
                catalog
                    .with_active(|active| {
                        crate::analysis::timing_report(capture.inner(), params, active)
                    })
                    .map_err(domain)?,
            )
            .map_err(encode)
        }
        // NV-008: the passive topology, same snapshot as the Network view's canvas.
        "topology_snapshot" => {
            let catalog = app.state::<crate::catalog::CatalogState>();
            let capture = app.state::<crate::capture::CaptureState>();
            serde_json::to_value(
                catalog
                    .with_active(|active| capture.topology_snapshot(active))
                    .map_err(domain)?,
            )
            .map_err(encode)
        }
        // NV-002: the passive SD state machine with its transitions.
        "sd_state" => {
            let params: crate::sd_state::SdStateParams = parse(params)?;
            let catalog = app.state::<crate::catalog::CatalogState>();
            let capture = app.state::<crate::capture::CaptureState>();
            serde_json::to_value(
                catalog
                    .with_active(|active| capture.sd_state(&params, active))
                    .map_err(domain)?,
            )
            .map_err(encode)
        }
        // CN-032: the CAN channels: state, load, errors, cycles.
        "can_state" => {
            let params: crate::can_state::CanStateParams = parse(params)?;
            let catalog = app.state::<crate::catalog::CatalogState>();
            let capture = app.state::<crate::capture::CaptureState>();
            serde_json::to_value(
                catalog
                    .with_active(|active| capture.can_state(&params, active))
                    .map_err(domain)?,
            )
            .map_err(encode)
        }
        // NV-003: the passive gPTP model: sync tree, offsets, rate ratios.
        "ptp_state" => {
            let params: crate::ptp_state::PtpStateParams = parse(params)?;
            let capture = app.state::<crate::capture::CaptureState>();
            serde_json::to_value(capture.ptp_state(&params).map_err(domain)?).map_err(encode)
        }
        // AU-036, AU-037: the captured simulator's state and its faults.
        "sim_status" => {
            crate::simctl::status(app.state::<crate::capture::CaptureState>().inner())
        }
        "sim_fault" => crate::simctl::fault(
            app.state::<crate::capture::CaptureState>().inner(),
            params,
        ),
        // AU-012: the network description (ARXML catalog) through automation.
        "catalog_import" => {
            let params: crate::catalog::ImportParams = parse(params)?;
            let state = app.state::<crate::catalog::CatalogState>();
            let path = params.path.clone();
            let paths = params.paths.clone();
            let result = state.import_blocking(params);
            crate::catalog::emit_state(state.inner(), app);
            if let (Ok(imported), Some(path)) = (&result, path) {
                // VU-031, CN-025: imported again at the next start.
                app.state::<crate::settings::SettingsState>()
                    .remember_import(state.inner(), &path, imported);
            }
            if let (Ok(_), Some(paths)) = (&result, paths) {
                app.state::<crate::settings::SettingsState>()
                    .remember_catalogs(&paths);
            }
            serde_json::to_value(result.map_err(domain)?).map_err(encode)
        }
        "catalog_status" => {
            serde_json::to_value(app.state::<crate::catalog::CatalogState>().status())
                .map_err(encode)
        }
        // AU-020 / GR-017: decoded signal values, whole recording or ring.
        "signal_samples" => {
            let query: crate::signals::SignalQuery = parse(params)?;
            serde_json::to_value(
                crate::signals::samples(
                    app.state::<crate::capture::CaptureState>().inner(),
                    app.state::<crate::catalog::CatalogState>().inner(),
                    app.state::<crate::signals::SignalSourceState>().inner(),
                    &query,
                )
                .map_err(domain)?,
            )
            .map_err(encode)
        }
        // AU-030: subscriptions belong to a TCP connection (server.rs
        // serves them); an in-process call has nowhere to push updates.
        "signal_subscribe" | "signal_unsubscribe" => Err((
            -32000,
            format!("{method} needs an automation connection: updates are pushed on it as signal_update notifications"),
        )),
        // AU-031: radeau-mcp answers signal_poll itself.
        "signal_poll" => Err((
            -32601,
            "signal_poll is served by radeau-mcp; on a JSON-RPC connection updates arrive as signal_update notifications".into(),
        )),
        "catalog_signals" => {
            let query: crate::catalog::SignalQuery = parse(params)?;
            serde_json::to_value(
                app.state::<crate::catalog::CatalogState>()
                    .signals(&query)
                    .map_err(invalid_trace_params)?,
            )
            .map_err(encode)
        }
        // DG-046..047: the diagnostic database (ODX-D / DEXT) for agents.
        "diag_db_import" => {
            let params: crate::diagdb::ImportParams = parse(params)?;
            let path = params.path.clone();
            let state = app.state::<crate::diagdb::DiagDbState>();
            let result = state.import_blocking(params);
            if result.is_ok() {
                crate::diagdb::remember(app, &path);
            }
            crate::diagdb::emit_state(state.inner(), app);
            serde_json::to_value(result.map_err(domain)?).map_err(encode)
        }
        "diag_db_status" => {
            serde_json::to_value(app.state::<crate::diagdb::DiagDbState>().status()).map_err(encode)
        }
        "diag_services" => {
            let query: radeau_diagdb::ServiceQuery = parse(params)?;
            serde_json::to_value(
                app.state::<crate::diagdb::DiagDbState>()
                    .services(&query)
                    .map_err(invalid_trace_params)?,
            )
            .map_err(encode)
        }
        "diag_service" => {
            let params: crate::diagdb::ServiceParams = parse(params)?;
            serde_json::to_value(
                app.state::<crate::diagdb::DiagDbState>()
                    .service(&params)
                    .map_err(domain)?,
            )
            .map_err(encode)
        }
        // RB-016: the rest-bus through automation, same paths as the commands.
        "restbus_load" => {
            let params: crate::restbus::RestbusLoadParams = parse(params)?;
            let state = app.state::<crate::restbus::RestbusState>();
            let status = crate::restbus::load_from(state.inner(), params).map_err(domain)?;
            app.state::<crate::settings::SettingsState>()
                .remember_restbus(state.inner());
            serde_json::to_value(status).map_err(encode)
        }
        "restbus_start" => {
            let params: RestbusStartParams = parse(params)?;
            serde_json::to_value(
                crate::restbus::start_with_capture(app, params.target).map_err(domain)?,
            )
            .map_err(encode)
        }
        "restbus_stop" => serde_json::to_value(
            app.state::<crate::restbus::RestbusState>()
                .stop()
                .map_err(domain)?,
        )
        .map_err(encode),
        "restbus_status" => {
            serde_json::to_value(app.state::<crate::restbus::RestbusState>().status())
                .map_err(encode)
        }
        "restbus_update" => {
            let update: crate::restbus::RestbusUpdate = parse(params)?;
            let state = app.state::<crate::restbus::RestbusState>();
            let status = state.update(&update).map_err(domain)?;
            app.state::<crate::settings::SettingsState>()
                .restbus_edited(state.inner());
            serde_json::to_value(status).map_err(encode)
        }
        "restbus_send" => {
            let params: RestbusSendParams = parse(params)?;
            serde_json::to_value(
                app.state::<crate::restbus::RestbusState>()
                    .send_once(&params.name)
                    .map_err(domain)?,
            )
            .map_err(encode)
        }
        // RB-020, RB-022: catalog-bound messages and live signal editing.
        "restbus_catalog_add" => {
            let params: crate::restbus::CatalogAddParams = parse(params)?;
            let catalog = app.state::<crate::catalog::CatalogState>();
            let state = app.state::<crate::restbus::RestbusState>();
            let added = catalog
                .with_active(|c| state.catalog_add(c, &params))
                .map_err(domain)?;
            app.state::<crate::settings::SettingsState>()
                .restbus_edited(state.inner());
            serde_json::to_value(added).map_err(encode)
        }
        "restbus_signals" => {
            let params: crate::restbus::SignalsParams = parse(params)?;
            serde_json::to_value(
                app.state::<crate::restbus::RestbusState>()
                    .signals(params.name.as_deref())
                    .map_err(domain)?,
            )
            .map_err(encode)
        }
        "restbus_set_signal" => {
            let params: crate::restbus::SetSignalParams = parse(params)?;
            let state = app.state::<crate::restbus::RestbusState>();
            let signals = state.set_signal(&params).map_err(domain)?;
            app.state::<crate::settings::SettingsState>()
                .restbus_edited(state.inner());
            serde_json::to_value(signals).map_err(encode)
        }
        // RB-022, RB-028: the text, or a file written on this machine (the
        // server refuses `path` from other machines before this runs).
        "restbus_export" => {
            let params: crate::settings::ExportParams = parse(params)?;
            let state = app.state::<crate::restbus::RestbusState>();
            match params.path {
                Some(path) => crate::settings::export_to(state.inner(), &path).map_err(domain),
                None => state
                    .export()
                    .map(|text| json!({ "text": text }))
                    .map_err(domain),
            }
        }
        // AU-014: remembered settings and rest-bus presets.
        "settings_get" => {
            serde_json::to_value(app.state::<crate::settings::SettingsState>().view())
                .map_err(encode)
        }
        "restbus_presets" => serde_json::to_value(
            app.state::<crate::settings::SettingsState>()
                .presets()
                .map_err(domain)?,
        )
        .map_err(encode),
        "restbus_preset_save" => {
            let params: crate::settings::PresetParams = parse(params)?;
            serde_json::to_value(
                app.state::<crate::settings::SettingsState>()
                    .save_preset(
                        app.state::<crate::restbus::RestbusState>().inner(),
                        &params.name,
                        params.overwrite,
                    )
                    .map_err(domain)?,
            )
            .map_err(encode)
        }
        "restbus_preset_load" => {
            let params: crate::settings::PresetParams = parse(params)?;
            serde_json::to_value(
                app.state::<crate::settings::SettingsState>()
                    .load_preset(
                        app.state::<crate::restbus::RestbusState>().inner(),
                        &params.name,
                    )
                    .map_err(domain)?,
            )
            .map_err(encode)
        }
        "restbus_preset_import" => {
            let params: crate::settings::PresetImportParams = parse(params)?;
            serde_json::to_value(
                app.state::<crate::settings::SettingsState>()
                    .import_preset(&params.path, params.name.as_deref(), params.overwrite)
                    .map_err(domain)?,
            )
            .map_err(encode)
        }
        // AU-026..AU-028: the signals plotted in the Signals view.
        "plot_get" | "plot_set" | "plot_add" | "plot_remove" => plot_method(app, method, params),
        // MG-004: the Export button's CSV of a pane, written where the agent says.
        "plot_export_csv" => {
            if !app.windowed() {
                return Err((
                    -32004,
                    "plot_export_csv is not supported by radeau-headless: there is no Signals view"
                        .into(),
                ));
            }
            let p: crate::plot::PlotExportParams = parse(params)?;
            serde_json::to_value(crate::plot::export(app, &p)?).map_err(encode)
        }
        "ui_stats" => {
            // HL-005: the headless engine keeps the method and says why it
            // cannot answer, so both hosts share one method list.
            if !app.windowed() {
                return Err((
                    -32004,
                    "ui_stats is not supported by radeau-headless: there is no window".into(),
                ));
            }
            serde_json::to_value(app.state::<crate::ui::UiState>().snapshot()).map_err(encode)
        }
        // AU-032: the script runner, for clients on this machine only.
        "script_run" | "script_status" | "script_stop" => {
            if !client_loopback {
                return Err((-32003, SCRIPTS_LOCAL_ONLY.into()));
            }
            let scripts = app.state::<crate::scripts::ScriptState>();
            match method {
                "script_run" => {
                    let p: crate::scripts::RunParams = parse(params)?;
                    let port = app.state::<super::AutomationState>().port();
                    serde_json::to_value(scripts.run(p, port)?).map_err(encode)
                }
                "script_stop" => {
                    let p: crate::scripts::StopParams = parse(params)?;
                    serde_json::to_value(scripts.stop(p.id)?).map_err(encode)
                }
                _ => scripts.status(parse(params)?),
            }
        }
        // AU-035: the node plane's nodes (PRD §8.3).
        "nodes_list" => {
            let _: Empty = parse(params)?;
            serde_json::to_value(crate::nodeplane::nodes_list(app)).map_err(encode)
        }
        _ => Err((-32601, "unknown method".into())),
    }
}

fn plot_method(app: &Engine, method: &str, params: Option<Value>) -> RpcResult {
    use crate::plot::{self, PlotState};
    // AU-028, HL-005: the headless engine has no graph to configure.
    if !app.windowed() {
        return Err((
            -32004,
            format!("{method} is not supported by radeau-headless: there is no Signals view"),
        ));
    }
    let state = app.state::<PlotState>();
    let catalog = app.state::<crate::catalog::CatalogState>();
    let view = match method {
        "plot_get" => {
            let _: Empty = parse(params)?;
            state.view()
        }
        "plot_set" => {
            let p: plot::PlotSetParams = parse(params)?;
            let mut panes = Vec::with_capacity(p.panes.len());
            for refs in &p.panes {
                panes.push(catalog.with_active(|c| plot::resolve(c, refs))?);
            }
            let layout = plot::layout_for_set(&state.layout(), panes)?;
            plot::apply(app, layout, Vec::new())
        }
        "plot_add" => {
            let p: plot::PlotAddParams = parse(params)?;
            if p.signals.is_empty() {
                return Err((-32602, "signals must name at least one signal".into()));
            }
            let signals = catalog.with_active(|c| plot::resolve(c, &p.signals))?;
            let layout = plot::layout_for_add(&state.layout(), signals, p.pane)?;
            plot::apply(app, layout, Vec::new())
        }
        _ => {
            let p: plot::PlotRemoveParams = parse(params)?;
            let (layout, not_plotted) = plot::layout_for_remove(&state.layout(), &p)?;
            plot::apply(app, layout, not_plotted)
        }
    };
    serde_json::to_value(view).map_err(encode)
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Empty {}

fn parse<T: DeserializeOwned>(params: Option<Value>) -> Result<T, (i64, String)> {
    serde_json::from_value(params.unwrap_or_else(|| json!({}))).map_err(|error| {
        let message = error.to_string();
        (-32602, message)
    })
}

fn domain(error: String) -> (i64, String) {
    (-32000, error)
}

fn encode(error: serde_json::Error) -> (i64, String) {
    (-32000, error.to_string())
}

fn invalid_trace_params(error: String) -> (i64, String) {
    if error.contains("limit") || error.contains("dir") {
        (-32602, error)
    } else {
        domain(error)
    }
}

fn capture_kinds() -> Vec<&'static str> {
    // AU-015: a capture through radeau-relay is a source kind like the others.
    let mut kinds = vec!["sim", "pcap", "pcapStream", "live", "remote", "virtual"];
    #[cfg(debug_assertions)]
    kinds.push("devgen");
    // CN-043: SocketCAN is part of Linux.
    #[cfg(target_os = "linux")]
    kinds.push("can");
    kinds
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, Paths};

    #[test]
    fn hl_005_headless_keeps_ui_stats_and_says_it_is_not_supported() {
        // HL-005: same method list, honest answer.
        let headless = Engine::new(Paths::default(), None);
        let (code, message) = dispatch(&headless, "ui_stats", None, true).unwrap_err();
        assert_eq!(code, -32004);
        assert!(message.contains("not supported"));
    }

    #[test]
    fn au_028_headless_answers_plot_methods_not_supported() {
        // AU-028 / HL-005: same method list, honest answer.
        let headless = Engine::new(Paths::default(), None);
        for m in [
            "plot_get",
            "plot_set",
            "plot_add",
            "plot_remove",
            "plot_export_csv",
        ] {
            let (code, message) = dispatch(&headless, m, None, true).unwrap_err();
            assert_eq!(code, -32004, "{m}");
            assert!(message.contains("not supported"), "{m}");
        }
    }

    #[test]
    fn au_026_plot_methods_change_the_layout_and_answer_without_a_view() {
        // AU-026 over the dispatch table, with a window sink nobody answers.
        struct Quiet;
        impl crate::EventSink for Quiet {
            fn emit(&self, _: &str, _: &serde_json::value::RawValue) {}
        }
        let engine = Engine::new(Paths::default(), Some(std::sync::Arc::new(Quiet)));
        let empty = dispatch(&engine, "plot_get", None, true).unwrap();
        assert_eq!(empty["signalCount"], 0);
        assert_eq!(empty["reportAgeMs"], Value::Null);
        // The embedded catalog is active at start.
        let a = engine
            .state::<crate::catalog::CatalogState>()
            .with_active(|c| {
                let s = &c.expect("embedded catalog").services[0];
                let e = &s.events[0];
                format!("{}.{}.{}", s.name, e.name, e.signals[0].name)
            });
        let added = dispatch(
            &engine,
            "plot_add",
            Some(json!({ "signals": [a], "pane": 2 })),
            true,
        )
        .unwrap();
        assert_eq!(added["split"], true);
        assert_eq!(added["applied"], false);
        assert_eq!(added["panes"][1]["signals"][0]["path"], json!(a));
        let removed = dispatch(
            &engine,
            "plot_remove",
            Some(json!({ "signals": [a, "X.Y.Z"] })),
            true,
        )
        .unwrap();
        assert_eq!(removed["signalCount"], 0);
        assert_eq!(removed["notPlotted"], json!(["X.Y.Z"]));
        assert_eq!(
            dispatch(
                &engine,
                "plot_set",
                Some(json!({ "panes": [["X.Y.Z"]] })),
                true
            )
            .unwrap_err()
            .0,
            -32602
        );
        assert_eq!(
            dispatch(&engine, "plot_get", Some(json!({ "x": 1 })), true)
                .unwrap_err()
                .0,
            -32602
        );
    }

    #[test]
    fn mg_004_plot_export_csv_waits_for_the_view_and_answers_what_it_wrote() {
        // MG-004 over the dispatch table: a window that answers `plot:export`
        // by handing over its CSV, as SignalsView does.
        use std::sync::{Arc, Mutex};
        struct Answering(Mutex<Option<Engine>>);
        impl crate::EventSink for Answering {
            fn emit(&self, event: &str, payload: &serde_json::value::RawValue) {
                if event != crate::plot::EVENT_PLOT_EXPORT {
                    return;
                }
                let req: Value = serde_json::from_str(payload.get()).unwrap();
                let engine = self.0.lock().unwrap().clone().unwrap();
                std::thread::spawn(move || {
                    let csv = "time [s],Speed [km/h]\n0.100000,12.5\n0.200000,13\n";
                    let state = engine.state::<crate::plot::PlotState>();
                    crate::plot::write_csv(
                        &state,
                        crate::plot::PlotCsv {
                            request: req["id"].as_u64(),
                            pane: req["pane"].as_u64().unwrap() as usize,
                            path: req["path"].as_str().unwrap().into(),
                            csv: csv.into(),
                            rows: 2,
                            columns: vec!["time [s]".into(), "Speed [km/h]".into()],
                        },
                    )
                    .unwrap();
                });
            }
        }
        let sink = Arc::new(Answering(Mutex::new(None)));
        let engine = Engine::new(Paths::default(), Some(sink.clone()));
        *sink.0.lock().unwrap() = Some(engine.clone());
        let path = std::env::temp_dir().join(format!("radeau-mg004-{}.csv", std::process::id()));
        let path_s = path.to_str().unwrap().to_string();
        // Before the view reported anything it is not running.
        assert_eq!(
            dispatch(
                &engine,
                "plot_export_csv",
                Some(json!({ "path": path_s })),
                true
            )
            .unwrap_err()
            .0,
            -32000
        );
        engine
            .state::<crate::plot::PlotState>()
            .report(crate::plot::PlotReport {
                layout: crate::plot::PlotLayout::default(),
                applied: 0,
            });
        // Pane 2 of an unsplit view, a relative path, pane 3: refused.
        for bad in [
            json!({ "pane": 2, "path": path_s }),
            json!({ "path": "pane.csv" }),
            json!({ "pane": 3, "path": path_s }),
        ] {
            assert_eq!(
                dispatch(&engine, "plot_export_csv", Some(bad.clone()), true)
                    .unwrap_err()
                    .0,
                -32602,
                "{bad}"
            );
        }
        let done = dispatch(
            &engine,
            "plot_export_csv",
            Some(json!({ "pane": 1, "path": path_s })),
            true,
        )
        .unwrap();
        assert_eq!(done["rows"], 2);
        assert_eq!(done["pane"], 1);
        assert_eq!(done["columns"], json!(["time [s]", "Speed [km/h]"]));
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.starts_with("time [s],Speed [km/h]\n0.100000,12.5"));
        assert_eq!(done["bytes"], written.len());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn au_025_app_shutdown_needs_a_host_that_can_stop() {
        // AU-025: reply first, then the host stops.
        let engine = Engine::new(Paths::default(), None);
        assert_eq!(
            dispatch(&engine, "app_shutdown", None, true).unwrap_err().0,
            -32004
        );
        let (tx, rx) = std::sync::mpsc::channel();
        engine.set_shutdown_hook(move || {
            let _ = tx.send(());
        });
        assert_eq!(
            dispatch(&engine, "app_shutdown", None, true).unwrap(),
            json!({ "shuttingDown": true })
        );
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("the host's shutdown hook ran");
    }

    #[test]
    fn au_022_au_023_au_024_methods_answer_without_a_session() {
        // AU-022, AU-023, AU-024 over the dispatch table.
        let engine = Engine::new(Paths::default(), None);
        let stats = dispatch(
            &engine,
            "message_stats",
            Some(json!({ "minCount": 2 })),
            true,
        )
        .unwrap();
        assert_eq!(stats["messages"], json!([]));
        assert_eq!(
            dispatch(&engine, "message_stats", Some(json!({ "limit": 0 })), true)
                .unwrap_err()
                .0,
            -32602
        );
        let cleared = dispatch(&engine, "trace_clear", None, true).unwrap();
        assert_eq!(cleared, json!({ "clearedFrames": 0, "running": false }));
        assert_eq!(
            dispatch(
                &engine,
                "recording_start",
                Some(json!({ "file": "x" })),
                true
            )
            .unwrap_err()
            .0,
            -32602
        );
        let dir = std::env::temp_dir().join(format!("radeau-au024-{}", std::process::id()));
        let path = dir.join("case.pcapng");
        let armed = dispatch(
            &engine,
            "recording_start",
            Some(json!({ "path": path.display().to_string() })),
            true,
        )
        .unwrap();
        // No session yet: armed, and the path waits for the next start.
        assert_eq!(armed["armed"], json!(true));
        assert_eq!(armed["nextPath"], json!(path.display().to_string()));
        dispatch(&engine, "recording_stop", None, true).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    // AU-032: the runner is refused to clients not on this machine and
    // needs the automation port open; AU-030/031: subscriptions need a
    // connection, signal_poll is radeau-mcp's.
    #[test]
    fn au_032_scripts_are_local_only_and_need_the_port() {
        let engine = Engine::new(Paths::default(), None);
        for method in ["script_run", "script_status", "script_stop"] {
            let err = dispatch(&engine, method, Some(json!({})), false).unwrap_err();
            assert_eq!(err.0, -32003, "{method}");
        }
        let list = dispatch(&engine, "script_status", None, true).unwrap();
        assert_eq!(list, json!({ "scripts": [], "running": 0, "max": 4 }));
        let me = std::env::current_exe().unwrap();
        let no_port = dispatch(
            &engine,
            "script_run",
            Some(json!({ "path": me.display().to_string() })),
            true,
        )
        .unwrap_err();
        assert_eq!(no_port.0, -32000);
        assert!(no_port.1.contains("automation port"));
        assert_eq!(
            dispatch(&engine, "signal_subscribe", Some(json!({})), true)
                .unwrap_err()
                .0,
            -32000
        );
        assert_eq!(
            dispatch(&engine, "signal_poll", Some(json!({})), true)
                .unwrap_err()
                .0,
            -32601
        );
    }
}
