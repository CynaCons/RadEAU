//! Renderer health and what a window close would stop: the WebView's
//! frame-rate report (VU-029, served to agents as `ui_stats`, AU-011) and the
//! busy check behind the close confirmation (VU-030). The window event
//! handlers themselves live in the desktop app (src-tauri/src/window.rs).

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;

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
    /// Chart engines and WebGL2 context-loss counters (GR-006); absent from
    /// WebViews before v0.1.50.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<GraphStats>,
    /// PF-006: used JS heap bytes where the WebView exposes them
    /// (`performance.memory`, Chromium/WebView2 only); absent elsewhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub js_heap_bytes: Option<u64>,
}

/// Which engine the mounted charts run and how their WebGL2 contexts fared
/// (GR-006): losses, recoveries (restore or forced re-init on a new canvas)
/// and fallbacks to Canvas2D.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GraphStats {
    pub webgl2: u32,
    pub canvas2d: u32,
    pub context_losses: u32,
    pub context_recoveries: u32,
    pub fallbacks: u32,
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

pub fn ui_stats_report(state: crate::host::State<'_, UiState>, stats: UiFrameStats) {
    state.record(stats);
}

impl UiState {
    /// The user confirmed the close dialog: the next close goes through.
    pub fn confirm_close(&self) {
        self.close_confirmed.store(true, Ordering::Release);
    }

    /// Takes the confirmation, so only one close goes through per click.
    pub fn take_close_confirmed(&self) -> bool {
        self.close_confirmed.swap(false, Ordering::AcqRel)
    }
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

pub fn busy_work(engine: &crate::host::Engine) -> BusyWork {
    BusyWork {
        capture: engine.state::<crate::capture::CaptureState>().is_running(),
        restbus: engine.state::<crate::restbus::RestbusState>().is_running(),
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
            graph: Some(GraphStats {
                webgl2: 2,
                canvas2d: 0,
                context_losses: 1,
                context_recoveries: 1,
                fallbacks: 0,
            }),
            js_heap_bytes: Some(48_000_000),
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
        // GR-006: the chart engines and context-loss counters ride along.
        assert_eq!(json["graph"]["webgl2"], 2);
        assert_eq!(json["graph"]["contextLosses"], 1);
        assert_eq!(json["graph"]["contextRecoveries"], 1);
        assert_eq!(json["graph"]["fallbacks"], 0);
        // PF-006: the JS heap rides along where the WebView exposes it, and
        // a report without it (WebKitGTK) omits the field.
        assert_eq!(json["jsHeapBytes"], 48_000_000u64);
        let without: UiFrameStats = serde_json::from_value(serde_json::json!({
            "active": true, "fps": 60.0, "longFrames": 0, "medianMs": 16.7,
            "maxMs": 17.0, "batchesPerSec": 30.0, "batchAgeMs": null
        }))
        .unwrap();
        assert_eq!(without.js_heap_bytes, None);
        assert!(serde_json::to_value(&without)
            .unwrap()
            .get("jsHeapBytes")
            .is_none());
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
        assert_eq!(stats.graph, None);
    }
}
