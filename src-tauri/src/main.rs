// RadEAU native core — Tauri 2 shell.
// The core owns capture links, files, and network surfaces; the WebView owns
// all visualization. IPC is exactly commands (request/response) and events
// (push) — see PRD.md §3.1.
// Windowed subsystem unconditionally: launching the executable (even a debug
// build) must never pop a console window. Diagnostics flow through the
// automation/event surfaces and the E2E CDP harness instead of stdout.
#![cfg_attr(not(test), windows_subsystem = "windows")]
use radeau_engine::{automation, catalog, diag, log, recording, settings, Engine, Paths};
use tauri::Manager;

// Capture, decoding, recording, replay, rest-bus, DoIP and the automation
// port live in the radeau-engine crate (HL-001); this crate is the window.
mod commands;
mod demo;
// VU-032: Linux only. MO-001: on macOS the .app bundle carries the icon and
// the dock entry; MO-004: it declares macOS 13 (tauri.conf.json
// bundle.macOS), the web bundle targets its WKWebView (vite.config.ts
// safari16). MO-005, MO-006: .github/workflows/release.yml builds the
// universal .dmg and helper tarball, ad-hoc signed.
#[cfg(target_os = "linux")]
mod desktop_entry;
mod window;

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
        .on_window_event(window::on_window_event)
        .setup(|app| {
            window::fit_to_screen(app.handle());
            let resolver = app.path();
            let paths = Paths {
                app_data_dir: resolver.app_data_dir().ok(),
                // VU-052: a test run keeps its settings apart from the user's.
                app_config_dir: std::env::var_os("RADEAU_CONFIG_DIR")
                    .filter(|dir| !dir.is_empty())
                    .map(Into::into)
                    .or_else(|| resolver.app_config_dir().ok()),
                app_log_dir: resolver.app_log_dir().ok(),
                document_dir: resolver.document_dir().ok(),
                home_dir: resolver.home_dir().ok(),
            };
            if let Some(dir) = paths.app_log_dir.clone() {
                log::init(dir);
                diag::log_startup();
            }
            // HL-002: every engine update reaches the WebView through this sink.
            let engine = Engine::new(paths, Some(window::sink(app.handle())));
            engine
                .state::<recording::RecordingState>()
                .init_dir(&engine);
            // VU-031: settings that stick between starts.
            if let Some(dir) = engine.paths().app_config_dir.clone() {
                engine.state::<settings::SettingsState>().init(dir);
            }
            settings::restore_at_start(&engine);
            // VU-032: dock icon for an AppImage / tarball on Linux.
            #[cfg(target_os = "linux")]
            std::thread::spawn(desktop_entry::install_at_start);
            catalog::emit_initial(engine.state::<catalog::CatalogState>().inner(), &engine);
            // AU-025: app_shutdown closes the desktop app like its close button.
            let handle = app.handle().clone();
            engine.set_shutdown_hook(move || handle.exit(0));
            // CP-025: SIGTERM / SIGINT / SIGHUP close the app the same way,
            // with the signal in the log first.
            #[cfg(unix)]
            window::exit_on_signal(app.handle().clone());
            app.manage(engine.clone());
            // AU-033: the node plane on 5562 (PRD §8.3).
            radeau_engine::nodeplane::start(engine.clone());
            automation::start(engine);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::capture_start,
            commands::capture_stop,
            commands::capture_status,
            commands::capture_list_interfaces,
            commands::capture_list_can_interfaces,
            commands::ack_frames,
            commands::export_ring,
            commands::catalog_model,
            commands::catalog_load,
            commands::catalog_unload,
            commands::catalog_import,
            commands::catalog_reload,
            commands::catalog_diagnostics,
            commands::catalog_database_remove,
            commands::catalog_database_channels,
            commands::diag_db_import,
            commands::diag_db_status,
            commands::diag_services,
            commands::diag_service,
            commands::frame_detail,
            commands::trace_file_page,
            commands::trace_file_distinct,
            commands::trace_file_frame,
            commands::signal_samples,
            commands::dependency_probe,
            commands::diagnostics_report,
            commands::app_info,
            commands::log_path,
            commands::open_url,
            commands::trace_analyze,
            commands::recording_state,
            commands::recording_arm,
            commands::recording_dir_get,
            commands::recording_dir_set,
            commands::recording_rotate_set,
            commands::recording_list,
            commands::replay_open,
            commands::replay_close,
            commands::replay_play,
            commands::replay_status,
            commands::replay_pause,
            commands::replay_step,
            commands::replay_seek,
            commands::replay_set_speed,
            commands::export_jsonl,
            commands::restbus_load,
            commands::restbus_unload,
            commands::restbus_start,
            commands::restbus_stop,
            commands::restbus_status,
            commands::restbus_update,
            commands::restbus_send,
            commands::restbus_example,
            commands::restbus_signals,
            commands::restbus_set_signal,
            commands::restbus_catalog_add,
            commands::restbus_export,
            commands::doip_call,
            commands::doip_set_allow_remote,
            commands::sd_client_call,
            commands::script_call,
            commands::settings_get,
            commands::settings_set_capture,
            commands::settings_set_ui,
            commands::settings_set_autosave,
            commands::settings_reset,
            commands::restbus_presets,
            commands::restbus_preset_save,
            commands::restbus_preset_load,
            commands::restbus_preset_import,
            commands::restbus_preset_delete,
            commands::restbus_export_file,
            window::ui_stats_report,
            commands::plot_report,
            commands::plot_state,
            commands::plot_export_write,
            window::ui_close_clicked,
            window::ui_close_confirmed,
            commands::topology_snapshot,
            commands::nodes_list,
            commands::sd_state,
            commands::ptp_state,
            commands::can_state,
            demo::demo_start,
            demo::dropped_file_save,
        ])
        .build(tauri::generate_context!())
        .expect("error while building RadEAU");
    app.run(window::on_run_event);
}
