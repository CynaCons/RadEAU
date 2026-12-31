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

/// The window's preferred and smallest sizes, as in tauri.conf.json.
const PREFERRED: (f64, f64) = (1440.0, 900.0);
const SMALLEST: (f64, f64) = (1024.0, 700.0);

/// VU-046: the size and smallest size of the window on a screen whose work
/// area (without task bar and panels) is `area`, all in logical pixels.
fn fitted(area: (f64, f64)) -> ((f64, f64), (f64, f64)) {
    let size = (PREFERRED.0.min(area.0), PREFERRED.1.min(area.1));
    let smallest = (SMALLEST.0.min(size.0), SMALLEST.1.min(size.1));
    (size, smallest)
}

/// VU-046: where the window goes, or None when it is already inside the work
/// area. `area` and `window` are (x, y, width, height) in physical pixels.
fn placed(area: (i32, i32, i32, i32), window: (i32, i32, i32, i32)) -> Option<(i32, i32)> {
    let inside = window.0 >= area.0
        && window.1 >= area.1
        && window.0 + window.2 <= area.0 + area.2
        && window.1 + window.3 <= area.1 + area.3;
    (!inside).then(|| {
        (
            area.0 + (area.2 - window.2).max(0) / 2,
            area.1 + (area.3 - window.3).max(0) / 2,
        )
    })
}

/// VU-046: a screen smaller than the preferred window gets a window that fits
/// it, so the Start button and the left menu stay in reach. A window that the
/// system placed partly outside the work area moves inside it.
pub fn fit_to_screen<R: Runtime>(app: &AppHandle<R>) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let monitor = window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| window.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else {
        return;
    };
    let scale = monitor.scale_factor();
    let area = monitor.work_area();
    let logical = area.size.to_logical::<f64>(scale);
    let (size, smallest) = fitted((logical.width, logical.height));
    if size != PREFERRED {
        let _ = window.set_min_size(Some(tauri::LogicalSize::new(smallest.0, smallest.1)));
        let _ = window.set_size(tauri::LogicalSize::new(size.0, size.1));
    }
    let Ok(outer) = window.outer_position() else {
        return;
    };
    // Windows counts an invisible resize border around the visible window.
    let at = if cfg!(windows) {
        window.inner_position().unwrap_or(outer)
    } else {
        outer
    };
    let size = tauri::LogicalSize::new(size.0, size.1).to_physical::<i32>(scale);
    let work = (
        area.position.x,
        area.position.y,
        area.size.width as i32,
        area.size.height as i32,
    );
    if let Some((x, y)) = placed(work, (at.x, at.y, size.width, size.height)) {
        let _ = window.set_position(tauri::PhysicalPosition::new(
            x - (at.x - outer.x),
            y - (at.y - outer.y),
        ));
    }
}

#[cfg(test)]
mod fit_tests {
    use super::*;

    /// VU-046
    #[test]
    fn the_window_fits_the_work_area_vu_046() {
        assert_eq!(fitted((2560.0, 1400.0)), (PREFERRED, SMALLEST));
        assert_eq!(fitted((1366.0, 728.0)), ((1366.0, 728.0), SMALLEST));
        assert_eq!(fitted((1280.0, 672.0)), ((1280.0, 672.0), (1024.0, 672.0)));
    }

    /// VU-046: a preferred-size window placed behind the task bar moves up.
    #[test]
    fn a_window_outside_the_work_area_moves_inside_vu_046() {
        let area = (0, 0, 2880, 1824);
        assert_eq!(placed(area, (14, 108, 2880, 1800)), Some((0, 12)));
        assert_eq!(placed(area, (0, 12, 2880, 1800)), None);
        // A second screen left of the first.
        let left = (-1920, 0, 1920, 1040);
        assert_eq!(placed(left, (-1900, 200, 1440, 900)), Some((-1680, 70)));
        assert_eq!(placed(left, (-1800, 100, 1440, 900)), None);
    }
}
