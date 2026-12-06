// RadEAU native core — Tauri 2 shell.
// The core owns capture links, files, and network surfaces; the WebView owns
// all visualization. IPC is exactly commands (request/response) and events
// (push) — see PRD.md §3.1.
// Windowed subsystem unconditionally: launching the executable (even a debug
// build) must never pop a console window. Diagnostics flow through the
// automation/event surfaces and the E2E CDP harness instead of stdout.
#![cfg_attr(not(test), windows_subsystem = "windows")]
use tauri::Manager;

// The dev frame generator is a runtime-gated development data source
// (PRD §3.8) — compiled in every profile, activated only by an explicit
// capture profile, and superseded as the default source by ecu-netsim (v0.4).
mod analysis;
mod automation;
mod capture;
mod catalog;
mod channel;
mod classify;
mod codes;
mod deps;
#[cfg(target_os = "linux")]
mod desktop_entry;
#[cfg(any(debug_assertions, test))]
mod devgen;
mod diag;
mod diagdb;
mod dissect;
mod dissect_auto;
mod doip;
mod endpoints;
mod export;
mod frame;
mod log;
mod recording;
mod replay;
mod restbus;
mod rows;
mod settings;
mod signals;
mod simlink;
mod topology;
mod ui;

fn main() {
    // AU-018: a copy of this executable runs agents' jq programs, so a runaway
    // program is killed without touching the app (radeau-view).
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == radeau_view::WORKER_FLAG)
    {
        std::process::exit(radeau_view::worker_main());
    }
    // Touch the shared protocol crate so the workspace dependency graph is
    // exercised from the first build.
    let _ = radeau_proto::CRATE_NAME;
    // CP-025: panics reach the log before unwinding (no-op until log::init).
    log::install_panic_hook();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(capture::CaptureState::default())
        .manage(automation::AutomationState::default())
        .manage(catalog::CatalogState::default())
        .manage(diagdb::DiagDbState::default())
        .manage(recording::RecordingState::default())
        .manage(replay::ReplayState::default())
        .manage(restbus::RestbusState::default())
        .manage(doip::DoipState::default())
        .manage(settings::SettingsState::default())
        .manage(signals::SignalSourceState::default())
        .manage(ui::UiState::default())
        .on_window_event(ui::on_window_event)
        .setup(|app| {
            if let Ok(dir) = app.path().app_log_dir() {
                log::init(dir);
                diag::log_startup();
            }
            app.state::<recording::RecordingState>()
                .init_dir(app.handle());
            // VU-031: settings that stick between starts.
            if let Ok(dir) = app.path().app_config_dir() {
                app.state::<settings::SettingsState>().init(dir);
            }
            settings::restore_at_start(app.handle());
            // VU-032: dock icon for an AppImage / tarball on Linux.
            #[cfg(target_os = "linux")]
            std::thread::spawn(desktop_entry::install_at_start);
            catalog::emit_initial(app.state::<catalog::CatalogState>().inner(), app.handle());
            automation::start(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            capture::capture_start,
            capture::capture_stop,
            capture::capture_list_interfaces,
            capture::ack_frames,
            capture::export_ring,
            catalog::catalog_model,
            catalog::catalog_load,
            catalog::catalog_unload,
            catalog::catalog_import,
            catalog::catalog_reload,
            catalog::catalog_diagnostics,
            diagdb::diag_db_import,
            diagdb::diag_db_status,
            diagdb::diag_services,
            diagdb::diag_service,
            dissect::frame_detail,
            signals::signal_samples,
            diag::dependency_probe,
            diag::diagnostics_report,
            diag::app_info,
            diag::log_path,
            diag::open_url,
            analysis::trace_analyze,
            recording::recording_state,
            recording::recording_arm,
            recording::recording_dir_get,
            recording::recording_dir_set,
            recording::recording_rotate_set,
            recording::recording_list,
            replay::replay_open,
            replay::replay_play,
            replay::replay_status,
            replay::replay_pause,
            replay::replay_step,
            replay::replay_seek,
            replay::replay_set_speed,
            export::export_jsonl,
            restbus::restbus_load,
            restbus::restbus_unload,
            restbus::restbus_start,
            restbus::restbus_stop,
            restbus::restbus_status,
            restbus::restbus_update,
            restbus::restbus_send,
            restbus::restbus_example,
            restbus::restbus_signals,
            restbus::restbus_set_signal,
            restbus::restbus_catalog_add,
            restbus::restbus_export,
            doip::doip_call,
            doip::doip_set_allow_remote,
            settings::settings_get,
            settings::settings_set_capture,
            settings::restbus_presets,
            settings::restbus_preset_save,
            settings::restbus_preset_load,
            settings::restbus_preset_import,
            settings::restbus_preset_delete,
            settings::restbus_export_file,
            ui::ui_stats_report,
            ui::ui_close_clicked,
            ui::ui_close_confirmed,
            topology::topology_snapshot,
        ])
        .build(tauri::generate_context!())
        .expect("error while building RadEAU");
    app.run(ui::on_run_event);
}
