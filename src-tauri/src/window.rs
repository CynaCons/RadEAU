//! Window lifecycle (moved from ui.rs when the engine split out, HL-001):
//! close/exit logging that reaches disk before the call returns (CP-025),
//! the close confirmation while a capture or rest-bus runs (VU-030), and the
//! WebView's frame-rate report (VU-029).

use std::sync::Arc;

use radeau_engine::log::{self, Level};
use radeau_engine::ui::{busy_work, should_hold_close, UiFrameStats, UiState};
use radeau_engine::Engine;
use serde_json::value::RawValue;
use tauri::{AppHandle, Emitter, Manager, Runtime, Window, WindowEvent};

/// Emitted when a close is held for confirmation; payload names what runs.
pub const EVENT_CLOSE_CONFIRM: &str = "window:close-confirm";

/// HL-002: engine updates go to every WebView, exactly as `app.emit` did.
pub struct WindowSink(pub AppHandle);

impl radeau_engine::EventSink for WindowSink {
    fn emit(&self, event: &str, payload: &RawValue) {
        let _ = self.0.emit(event, payload);
    }
}

pub fn sink(app: &AppHandle) -> Arc<dyn radeau_engine::EventSink> {
    Arc::new(WindowSink(app.clone()))
}

#[tauri::command]
pub fn ui_stats_report(engine: tauri::State<'_, Engine>, stats: UiFrameStats) {
    radeau_engine::ui::ui_stats_report(engine.state(), stats);
}

/// The app-bar close button logs itself before it asks the window to close,
/// so the log tells a click apart from a window-manager close (CP-025).
#[tauri::command]
pub fn ui_close_clicked() {
    log::log_now(
        Level::Info,
        "window",
        "close button clicked",
        serde_json::json!({"source": "app bar"}),
    );
}

/// The user confirmed the close dialog: let the next close through and close.
#[tauri::command]
pub fn ui_close_confirmed<R: Runtime>(
    window: tauri::WebviewWindow<R>,
    engine: tauri::State<'_, Engine>,
) {
    log::log_now(
        Level::Info,
        "window",
        "close confirmed",
        serde_json::json!({"window": window.label()}),
    );
    engine.state::<UiState>().confirm_close();
    let _ = window.close();
}

/// CP-025 / VU-030: log window lifecycle at once; hold a close while work runs.
pub fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    match event {
        WindowEvent::CloseRequested { api, .. } => {
            let Some(engine) = window.app_handle().try_state::<Engine>() else {
                return;
            };
            let busy = busy_work(&engine);
            let confirmed = engine.state::<UiState>().take_close_confirmed();
            let hold = should_hold_close(&busy, confirmed);
            log::log_now(
                Level::Info,
                "window",
                "close requested",
                serde_json::json!({
                    "window": window.label(),
                    "captureRunning": busy.capture,
                    "restbusRunning": busy.restbus,
                    "confirmed": confirmed,
                    "held": hold,
                }),
            );
            if hold {
                api.prevent_close();
                let _ = window.emit(EVENT_CLOSE_CONFIRM, &busy);
            }
        }
        WindowEvent::Destroyed => {
            log::log_now(
                Level::Info,
                "window",
                "window destroyed",
                serde_json::json!({"window": window.label()}),
            );
        }
        _ => {}
    }
}

/// CP-025: exit requested / exit reach the log before the event returns.
/// AU-032: scripts started from the app end with it (they lead their own
/// process groups, so nothing else would end them).
pub fn on_run_event<R: Runtime>(app: &AppHandle<R>, event: tauri::RunEvent) {
    match &event {
        tauri::RunEvent::ExitRequested { code, .. } => {
            log::log_now(
                Level::Info,
                "session",
                "exit requested",
                serde_json::json!({"code": code}),
            );
        }
        tauri::RunEvent::Exit => {
            if let Some(engine) = app.try_state::<Engine>() {
                engine
                    .state::<radeau_engine::scripts::ScriptState>()
                    .stop_all();
            }
            log::log_now(Level::Info, "session", "exit", serde_json::Value::Null);
        }
        _ => {}
    }
}

/// CP-025: a kill (SIGTERM, SIGINT from a terminal, SIGHUP from a closing
/// session) used to end the process with nothing in the log. The handler
/// only records the signal; a watcher thread logs it (on disk before it goes
/// on) and exits the app like `app_shutdown`, so `exit requested` and `exit`
/// follow. The default action is restored first: a second signal still kills.
#[cfg(unix)]
pub fn exit_on_signal<R: Runtime>(app: AppHandle<R>) {
    use std::sync::atomic::{AtomicI32, Ordering};
    static CAUGHT: AtomicI32 = AtomicI32::new(0);
    extern "C" fn on_signal(signal: libc::c_int) {
        // Async-signal-safe: one atomic store.
        CAUGHT.store(signal, Ordering::SeqCst);
    }
    const SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];
    for signal in SIGNALS {
        // SAFETY: installs a handler that only stores an atomic.
        unsafe {
            libc::signal(signal, on_signal as *const () as libc::sighandler_t);
        }
    }
    let _ = std::thread::Builder::new()
        .name("exit-signal".into())
        .spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let signal = CAUGHT.swap(0, Ordering::SeqCst);
            if signal == 0 {
                continue;
            }
            for s in SIGNALS {
                // SAFETY: restores the default action.
                unsafe {
                    libc::signal(s, libc::SIG_DFL);
                }
            }
            let name = match signal {
                libc::SIGTERM => "SIGTERM",
                libc::SIGINT => "SIGINT",
                libc::SIGHUP => "SIGHUP",
                _ => "signal",
            };
            log::log_now(
                Level::Info,
                "session",
                "signal received",
                serde_json::json!({ "signal": name }),
            );
            app.exit(0);
            return;
        });
}
