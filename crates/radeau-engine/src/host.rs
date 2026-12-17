//! The engine's host boundary (HL-001, HL-002).
//!
//! Everything the desktop app used to keep in Tauri's managed state now lives
//! in one [`Engine`], and every update meant for a window goes out through one
//! [`EventSink`]. The desktop app hands in a sink that forwards to its
//! WebView; the headless binary hands in none, so nothing is serialized for a
//! window that does not exist.
//!
//! `Engine::state::<T>()` and `State<'_, T>` deliberately mirror Tauri's
//! `Manager::state` and `crate::host::State`, so the code that moved here reads the
//! way it did inside the app.

use std::ops::Deref;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::value::RawValue;

/// Where engine updates for a window go. Payloads arrive already encoded as
/// JSON, so a host forwards them without serializing twice.
pub trait EventSink: Send + Sync + 'static {
    fn emit(&self, event: &str, payload: &RawValue);
}

/// Directories the engine writes to. The desktop app fills these from Tauri's
/// path resolver; the headless binary from its command line and XDG defaults.
#[derive(Clone, Debug, Default)]
pub struct Paths {
    pub app_data_dir: Option<PathBuf>,
    pub app_config_dir: Option<PathBuf>,
    pub app_log_dir: Option<PathBuf>,
    pub document_dir: Option<PathBuf>,
    pub home_dir: Option<PathBuf>,
}

type ShutdownHook = Arc<dyn Fn() + Send + Sync>;

/// Shared engine state, cheap to clone (one `Arc`).
#[derive(Clone)]
pub struct Engine(Arc<Inner>);

pub struct Inner {
    sink: Option<Arc<dyn EventSink>>,
    paths: Paths,
    shutdown: Mutex<Option<ShutdownHook>>,
    capture: crate::capture::CaptureState,
    automation: crate::automation::AutomationState,
    catalog: crate::catalog::CatalogState,
    diagdb: crate::diagdb::DiagDbState,
    recording: crate::recording::RecordingState,
    replay: crate::replay::ReplayState,
    restbus: crate::restbus::RestbusState,
    doip: crate::doip::DoipState,
    doip_console: crate::doip_console::DoipConsoleState,
    sd_client: crate::sd_client::SdClientState,
    settings: crate::settings::SettingsState,
    scripts: crate::scripts::ScriptState,
    signals: crate::signals::SignalSourceState,
    ui: crate::ui::UiState,
    plot: crate::plot::PlotState,
    tracefile: crate::tracefile::TraceFileState,
    nodes: crate::nodeplane::NodePlaneState,
}

/// A piece of engine state reachable through [`Engine::state`].
pub trait Managed: 'static {
    #[doc(hidden)]
    fn get(inner: &Inner) -> &Self;
}

macro_rules! managed {
    ($($ty:ty => $field:ident),* $(,)?) => {
        $(impl Managed for $ty {
            fn get(inner: &Inner) -> &Self {
                &inner.$field
            }
        })*
    };
}

managed! {
    crate::capture::CaptureState => capture,
    crate::automation::AutomationState => automation,
    crate::catalog::CatalogState => catalog,
    crate::diagdb::DiagDbState => diagdb,
    crate::recording::RecordingState => recording,
    crate::replay::ReplayState => replay,
    crate::restbus::RestbusState => restbus,
    crate::doip::DoipState => doip,
    crate::doip_console::DoipConsoleState => doip_console,
    crate::sd_client::SdClientState => sd_client,
    crate::settings::SettingsState => settings,
    crate::scripts::ScriptState => scripts,
    crate::signals::SignalSourceState => signals,
    crate::ui::UiState => ui,
    crate::plot::PlotState => plot,
    crate::tracefile::TraceFileState => tracefile,
    crate::nodeplane::NodePlaneState => nodes,
}

/// A borrowed piece of engine state, shaped like `crate::host::State`.
pub struct State<'a, T>(&'a T);

impl<'a, T> State<'a, T> {
    pub fn inner(&self) -> &'a T {
        self.0
    }
}

impl<T> Clone for State<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for State<'_, T> {}

impl<T> Deref for State<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.0
    }
}

impl<'a, T> From<&'a T> for State<'a, T> {
    fn from(value: &'a T) -> Self {
        Self(value)
    }
}

impl Engine {
    /// A windowed engine passes `Some(sink)`; a headless one `None`.
    pub fn new(paths: Paths, sink: Option<Arc<dyn EventSink>>) -> Self {
        Self(Arc::new(Inner {
            sink,
            paths,
            shutdown: Mutex::new(None),
            capture: Default::default(),
            automation: Default::default(),
            catalog: Default::default(),
            diagdb: Default::default(),
            recording: Default::default(),
            replay: Default::default(),
            restbus: Default::default(),
            doip: Default::default(),
            doip_console: Default::default(),
            sd_client: Default::default(),
            settings: Default::default(),
            scripts: Default::default(),
            signals: Default::default(),
            ui: Default::default(),
            plot: Default::default(),
            tracefile: Default::default(),
            nodes: Default::default(),
        }))
    }

    pub fn state<T: Managed>(&self) -> State<'_, T> {
        State(T::get(&self.0))
    }

    /// Always `Some`: kept so call sites read as they did under Tauri.
    pub fn try_state<T: Managed>(&self) -> Option<State<'_, T>> {
        Some(self.state())
    }

    pub fn paths(&self) -> &Paths {
        &self.0.paths
    }

    /// True when a window listens: batches, credits and UI events matter.
    pub fn windowed(&self) -> bool {
        self.0.sink.is_some()
    }

    /// HL-002: the one way out to a window. Headless engines skip the
    /// serialization entirely.
    pub fn emit<S: Serialize>(&self, event: &str, payload: S) -> Result<(), String> {
        let Some(sink) = &self.0.sink else {
            return Ok(());
        };
        let json = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
        let raw = RawValue::from_string(json).map_err(|e| e.to_string())?;
        sink.emit(event, &raw);
        Ok(())
    }

    /// The host's way to end the process (AU-025 `app_shutdown`).
    pub fn set_shutdown_hook(&self, hook: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut slot) = self.0.shutdown.lock() {
            *slot = Some(Arc::new(hook));
        }
    }

    pub fn can_shut_down(&self) -> bool {
        self.0.shutdown.lock().is_ok_and(|h| h.is_some())
    }

    /// Runs the host's shutdown hook; false when the host set none.
    pub fn request_shutdown(&self) -> bool {
        let hook = self.0.shutdown.lock().ok().and_then(|h| h.clone());
        match hook {
            Some(hook) => {
                hook();
                true
            }
            None => false,
        }
    }

    /// Stops what holds files or the network open: the rest-bus, the
    /// capture session, and with it the active recording (HL-006), and
    /// the scripts it started (AU-032).
    pub fn stop_all(&self) {
        self.state::<crate::scripts::ScriptState>().stop_all();
        let _ = self.state::<crate::restbus::RestbusState>().stop();
        // SC-006: StopSubscribe before the process goes.
        self.state::<crate::sd_client::SdClientState>().stop();
        let capture = self.state::<crate::capture::CaptureState>();
        if capture.is_running() {
            let _ = crate::capture::stop_session(capture.inner());
            crate::automation::emit_capture_state(self, false, None);
        }
        self.state::<crate::recording::RecordingState>().end(self);
    }
}

/// Runs blocking work off the async command workers and awaits it, without
/// tying the engine to the host's async runtime.
pub async fn spawn_blocking<F, R>(f: F) -> Result<R, String>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("engine-blocking".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .map_err(|e| format!("spawn worker: {e}"))?;
    rx.await
        .map_err(|_| "worker ended without a result".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Collect(Mutex<Vec<(String, String)>>);
    impl EventSink for Collect {
        fn emit(&self, event: &str, payload: &RawValue) {
            self.0
                .lock()
                .unwrap()
                .push((event.to_string(), payload.get().to_string()));
        }
    }

    #[test]
    fn hl_002_windowed_engine_forwards_encoded_events() {
        // HL-002: one sink, payload encoded once.
        let sink = Arc::new(Collect(Mutex::new(Vec::new())));
        let engine = Engine::new(Paths::default(), Some(sink.clone()));
        assert!(engine.windowed());
        engine.emit("x:y", serde_json::json!({ "a": 1 })).unwrap();
        let got = sink.0.lock().unwrap().clone();
        assert_eq!(got, vec![("x:y".to_string(), "{\"a\":1}".to_string())]);
    }

    #[test]
    fn hl_002_headless_engine_drops_events_without_error() {
        // HL-002: no sink, nothing encoded.
        let engine = Engine::new(Paths::default(), None);
        assert!(!engine.windowed());
        assert!(engine.emit("x:y", 1).is_ok());
        assert!(!engine.request_shutdown());
    }

    #[test]
    fn hl_001_state_is_shared_between_clones() {
        // HL-001: one engine state behind every handle.
        let engine = Engine::new(Paths::default(), None);
        let other = engine.clone();
        assert!(std::ptr::eq(
            engine.state::<crate::ui::UiState>().inner(),
            other.state::<crate::ui::UiState>().inner()
        ));
    }
}
