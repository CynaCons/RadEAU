//! Window lifecycle and renderer health: the WebView's frame-rate report
//! (VU-029, served to agents as `ui_stats`, AU-011), close/exit logging that
//! reaches disk before the call returns (CP-025), and the close confirmation
//! while a capture or rest-bus runs (VU-030).

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;
use tauri::{AppHandle, Emitter, Manager, Runtime, Window, WindowEvent};

use crate::log::{self, Level};

/// Emitted when a close is held for confirmation; payload names what runs.
pub const EVENT_CLOSE_CONFIRM: &str = "window:close-confirm";

/// What the WebView reports about its own rendering, twice a second while a
/// session runs (`active: false` once it stops).
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UiFrameStats {
    pub active: bool,
    pub fps: f64,
    pub long_frames: u32,
    pub median_ms: f64,
    pub max_ms: f64,
    pub batches_per_sec: f64,
    /// Ms since the last frame batch reached the WebView; null before the first.
    pub batch_age_ms: Option<f64>,
    /// Raw animation frames per second: the display's refresh rate (LM-005).
    #[serde(default)]
    pub display_hz: f64,
    /// Maximum frame rate the user set; 0 = unlimited (LM-005).
    #[serde(default)]
    pub max_fps: u32,
}

/// `ui_stats` result: the last report plus how old it is. A stale report
/// (`reportAgeMs` well above 500) means the WebView itself stopped running.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UiStatsDto {
    #[serde(flatten)]
    pub stats: UiFrameStats,
    /// Ms since the WebView last reported; null if it never has.
    pub report_age_ms: Option<u64>,
}

#[derive(Default)]
pub struct UiState {
    last: Mutex<Option<(UiFrameStats, Instant)>>,
    /// Set once the user confirmed closing; the next close goes through.
    close_confirmed: AtomicBool,
}

impl UiState {
    pub fn record(&self, stats: UiFrameStats) {
        if let Ok(mut last) = self.last.lock() {
            *last = Some((stats, Instant::now()));
        }
    }

    pub fn snapshot(&self) -> UiStatsDto {
        let last = self.last.lock().ok().and_then(|g| g.clone());
        match last {
            Some((stats, at)) => UiStatsDto {
                stats,
                report_age_ms: Some(at.elapsed().as_millis() as u64),
            },
            None => UiStatsDto {
                stats: UiFrameStats::default(),
                report_age_ms: None,
            },
        }
    }
}

#[tauri::command]
pub fn ui_stats_report(state: tauri::State<'_, UiState>, stats: UiFrameStats) {
    state.record(stats);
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
    state: tauri::State<'_, UiState>,
) {
    log::log_now(
        Level::Info,
        "window",
        "close confirmed",
        serde_json::json!({"window": window.label()}),
    );
    state.close_confirmed.store(true, Ordering::Release);
    let _ = window.close();
}

/// What is still running and would stop if the window closed.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BusyWork {
    pub capture: bool,
    pub restbus: bool,
}

impl BusyWork {
    pub fn any(&self) -> bool {
        self.capture || self.restbus
    }
}

/// VU-030: a close while work runs is held unless already confirmed.
pub fn should_hold_close(busy: &BusyWork, confirmed: bool) -> bool {
    busy.any() && !confirmed
}

fn busy_work<R: Runtime>(app: &AppHandle<R>) -> BusyWork {
    BusyWork {
        capture: app
            .try_state::<crate::capture::CaptureState>()
            .is_some_and(|s| s.is_running()),
        restbus: app
            .try_state::<crate::restbus::RestbusState>()
            .is_some_and(|s| s.is_running()),
    }
}

/// CP-025 / VU-030: log window lifecycle at once; hold a close while work runs.
pub fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    match event {
        WindowEvent::CloseRequested { api, .. } => {
            let app = window.app_handle();
            let busy = busy_work(app);
            let confirmed = app
                .try_state::<UiState>()
                .is_some_and(|s| s.close_confirmed.swap(false, Ordering::AcqRel));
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
pub fn on_run_event<R: Runtime>(_app: &AppHandle<R>, event: tauri::RunEvent) {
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
            log::log_now(Level::Info, "session", "exit", serde_json::Value::Null);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vu_030_close_is_held_only_while_work_runs_and_unconfirmed() {
        let idle = BusyWork {
            capture: false,
            restbus: false,
        };
        let capturing = BusyWork {
            capture: true,
            restbus: false,
        };
        let sending = BusyWork {
            capture: false,
            restbus: true,
        };
        assert!(!should_hold_close(&idle, false));
        assert!(should_hold_close(&capturing, false));
        assert!(should_hold_close(&sending, false));
        assert!(!should_hold_close(&capturing, true));
    }

    #[test]
    fn au_011_ui_stats_reports_last_sample_and_its_age() {
        let state = UiState::default();
        let empty = state.snapshot();
        assert_eq!(empty.report_age_ms, None);
        assert!(!empty.stats.active);
        state.record(UiFrameStats {
            active: true,
            fps: 59.8,
            long_frames: 2,
            median_ms: 16.7,
            max_ms: 41.0,
            batches_per_sec: 30.0,
            batch_age_ms: Some(12.0),
            display_hz: 143.9,
            max_fps: 60,
        });
        let snap = state.snapshot();
        assert!(snap.report_age_ms.is_some_and(|ms| ms < 1_000));
        let json = serde_json::to_value(&snap).unwrap();
        assert_eq!(json["fps"], 59.8);
        assert_eq!(json["longFrames"], 2);
        assert_eq!(json["batchesPerSec"], 30.0);
        assert_eq!(json["batchAgeMs"], 12.0);
        assert!(json["reportAgeMs"].is_u64());
        assert_eq!(json["displayHz"], 143.9);
        assert_eq!(json["maxFps"], 60);
    }

    #[test]
    fn lm_005_an_older_report_without_limit_fields_still_parses() {
        let old = serde_json::json!({
            "active": true, "fps": 60.0, "longFrames": 0, "medianMs": 16.7,
            "maxMs": 17.0, "batchesPerSec": 30.0, "batchAgeMs": null
        });
        let stats: UiFrameStats = serde_json::from_value(old).unwrap();
        assert_eq!(stats.max_fps, 0);
        assert_eq!(stats.display_hz, 0.0);
    }
}
