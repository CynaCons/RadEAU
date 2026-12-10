//! The signals plotted in the Signals view, for agents (AU-026..AU-028).
//!
//! The view's plot store (src/graph/plotState.ts) stays the owner of what is
//! drawn. The engine keeps a copy: the view reports its layout after every
//! change (`plot_report`), and an agent's change is sent to the view as a
//! `plot:apply` event carrying a revision. The view applies it and reports
//! back with that revision, so `plot_set` / `plot_add` / `plot_remove` can
//! answer with what the window shows (`applied`), not only what was asked.
//! A view that starts after an agent's change reads it with `plot_state`.

use serde::{Deserialize, Serialize};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// Sent to the window when an agent changes the plotted signals.
pub const EVENT_PLOT_APPLY: &str = "plot:apply";

/// Sent to the window when an agent asks for a pane's CSV (MG-004).
pub const EVENT_PLOT_EXPORT: &str = "plot:export";

/// How long `plot_export_csv` waits for the view to hand over the file.
const EXPORT_WAIT: Duration = Duration::from_secs(10);

/// At most this many signals in all panes: the view reads every plotted
/// signal in one `signal_samples` call, which takes 64 keys.
pub const MAX_PLOTTED: usize = 64;

/// How long an agent's change waits for the view to report it applied.
const APPLY_WAIT: Duration = Duration::from_millis(1500);

/// One plotted signal, in the view's `PlotSignal` shape plus its colour and
/// visibility.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlottedSignal {
    /// `service:event:signal`, the view's identity for the signal.
    pub id: String,
    pub service: u16,
    pub event: u16,
    pub signal: String,
    pub name: String,
    pub unit: String,
    pub event_name: String,
    pub service_name: String,
    /// Series colour the view gave it; null until the view reported it.
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default = "yes")]
    pub visible: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlotPane {
    /// The view's pane id: `pane-1`, `pane-2`.
    pub id: String,
    pub signals: Vec<PlottedSignal>,
}

/// The panes and their signals, as the view holds them.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlotLayout {
    pub panes: Vec<PlotPane>,
}

impl Default for PlotLayout {
    fn default() -> Self {
        Self {
            panes: vec![PlotPane {
                id: pane_id(1),
                signals: Vec::new(),
            }],
        }
    }
}

fn pane_id(n: usize) -> String {
    format!("pane-{n}")
}

/// `plot:apply` payload and `plot_state` result.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlotApply {
    pub revision: u64,
    #[serde(flatten)]
    pub layout: PlotLayout,
}

/// What the view sends after every change of its plot store.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlotReport {
    #[serde(flatten)]
    pub layout: PlotLayout,
    /// The last `plot:apply` revision the view applied; 0 for none.
    #[serde(default)]
    pub applied: u64,
}

#[derive(Default)]
struct Inner {
    layout: PlotLayout,
    /// Bumped by every agent change.
    revision: u64,
    /// Last agent revision the view reported applied.
    applied: u64,
    reported_at: Option<Instant>,
    /// VU-040: reports are saved to settings once the start's restore has
    /// run, and only those that echo its revision (an older report from a
    /// view that started before the restore would save an empty plot).
    persist_from: Option<u64>,
    /// MG-004: last `plot:export` request id, and the answers not yet taken.
    export_seq: u64,
    exports: Vec<(u64, Result<PlotExportDone, String>)>,
}

#[derive(Default)]
pub struct PlotState {
    inner: Mutex<Inner>,
    reported: Condvar,
}

/// A signal named by an agent: `{service, event, signal}` (as `signal_samples`
/// keys) or the path `Service.Event.Signal` (as `catalog_signals` lists it).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum SignalRef {
    Path(String),
    Key {
        service: u16,
        event: u16,
        signal: String,
        #[serde(default)]
        visible: Option<bool>,
    },
    PathWith {
        path: String,
        #[serde(default)]
        visible: Option<bool>,
    },
}

impl SignalRef {
    fn visible(&self) -> Option<bool> {
        match self {
            SignalRef::Path(_) => None,
            SignalRef::Key { visible, .. } | SignalRef::PathWith { visible, .. } => *visible,
        }
    }

    fn describe(&self) -> String {
        match self {
            SignalRef::Path(p) | SignalRef::PathWith { path: p, .. } => p.clone(),
            SignalRef::Key {
                service,
                event,
                signal,
                ..
            } => format!("0x{service:04X}.0x{event:04X}.{signal}"),
        }
    }

    /// True when this ref names the plotted signal `s`.
    fn names(&self, s: &PlottedSignal) -> bool {
        match self {
            SignalRef::Key {
                service,
                event,
                signal,
                ..
            } => s.service == *service && s.event == *event && s.signal == *signal,
            SignalRef::Path(p) | SignalRef::PathWith { path: p, .. } => {
                let full = format!("{}.{}.{}", s.service_name, s.event_name, s.signal);
                full == *p || full.eq_ignore_ascii_case(p)
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlotSetParams {
    /// One list per pane: one list = one pane, two = split view.
    pub panes: Vec<Vec<SignalRef>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlotAddParams {
    pub signals: Vec<SignalRef>,
    /// 1 (default) or 2; pane 2 splits the view.
    #[serde(default)]
    pub pane: Option<u8>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlotRemoveParams {
    #[serde(default)]
    pub signals: Vec<SignalRef>,
    /// Remove every plotted signal (the panes stay).
    #[serde(default)]
    pub all: bool,
}

/// One plotted signal as agents read it.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlotSignalDto {
    pub path: String,
    pub service: u16,
    pub event: u16,
    pub signal: String,
    pub unit: String,
    pub color: Option<String>,
    pub visible: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlotPaneDto {
    pub pane: usize,
    pub signals: Vec<PlotSignalDto>,
}

/// `plot_get` result, also returned by every change.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlotView {
    pub panes: Vec<PlotPaneDto>,
    pub split: bool,
    pub signal_count: usize,
    /// Ms since the view last reported its plot; null if it never has.
    pub report_age_ms: Option<u64>,
    /// Changes only: the view reported this change applied in time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied: Option<bool>,
    /// `plot_remove` only: refs that named no plotted signal.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_plotted: Vec<String>,
}

/// `plot_export_csv` parameters (MG-004).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlotExportParams {
    /// 1 (default) or 2.
    #[serde(default)]
    pub pane: Option<u8>,
    /// Absolute path of the CSV file to write.
    pub path: String,
}

/// `plot:export` payload: the view builds the pane's CSV and hands it back
/// with `plot_export_write`, carrying `id`.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlotExportRequest {
    pub id: u64,
    pub pane: usize,
    pub path: String,
}

/// The view's CSV of one pane (the Export button, or an agent's request).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlotCsv {
    /// The `plot:export` id this answers; absent for the Export button.
    #[serde(default)]
    pub request: Option<u64>,
    pub pane: usize,
    pub path: String,
    pub csv: String,
    /// Data rows (the header excluded).
    pub rows: u64,
    /// Header cells, time first.
    pub columns: Vec<String>,
}

/// What a written CSV holds; `plot_export_csv`'s answer.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlotExportDone {
    pub pane: usize,
    pub path: String,
    pub rows: u64,
    pub columns: Vec<String>,
    pub bytes: u64,
}

/// Errors of a change: `(code, message)` like the dispatcher's.
pub type PlotError = (i64, String);

fn invalid(msg: String) -> PlotError {
    (-32602, msg)
}

/// Resolves refs against the loaded catalog; every unknown ref is named.
pub fn resolve(
    catalog: Option<&radeau_catalog::Catalog>,
    refs: &[SignalRef],
) -> Result<Vec<PlottedSignal>, PlotError> {
    let Some(catalog) = catalog else {
        return Err((
            -32000,
            "no network description loaded: import one with catalog_import first".into(),
        ));
    };
    let mut out = Vec::with_capacity(refs.len());
    let mut unknown = Vec::new();
    for r in refs {
        match find(catalog, r) {
            Some(mut s) => {
                if let Some(v) = r.visible() {
                    s.visible = v;
                }
                out.push(s);
            }
            None => unknown.push(r.describe()),
        }
    }
    if !unknown.is_empty() {
        return Err(invalid(format!(
            "unknown signals (see catalog_signals): {}",
            unknown.join(", ")
        )));
    }
    Ok(out)
}

fn plotted(
    s: &radeau_catalog::Service,
    e: &radeau_catalog::Event,
    sig: &radeau_catalog::Signal,
) -> PlottedSignal {
    PlottedSignal {
        id: format!("{}:{}:{}", s.service_id, e.event_id, sig.name),
        service: s.service_id,
        event: e.event_id,
        signal: sig.name.clone(),
        name: sig.name.clone(),
        unit: sig.unit.clone(),
        event_name: e.name.clone(),
        service_name: s.name.clone(),
        color: None,
        visible: true,
    }
}

fn find(catalog: &radeau_catalog::Catalog, r: &SignalRef) -> Option<PlottedSignal> {
    match r {
        SignalRef::Key {
            service,
            event,
            signal,
            ..
        } => catalog
            .services
            .iter()
            .filter(|s| s.service_id == *service)
            .find_map(|s| {
                s.events
                    .iter()
                    .filter(|e| e.event_id == *event)
                    .find_map(|e| {
                        e.signals
                            .iter()
                            .find(|g| g.name == *signal)
                            .map(|g| plotted(s, e, g))
                    })
            }),
        SignalRef::Path(p) | SignalRef::PathWith { path: p, .. } => {
            // Service and event names are short names (no dots); a signal
            // name can hold dots (`Objects[1].PosX`).
            let mut parts = p.splitn(3, '.');
            let (svc, ev, sig) = (parts.next()?, parts.next()?, parts.next()?);
            let pick = |exact: bool| {
                let eq = |a: &str, b: &str| {
                    if exact {
                        a == b
                    } else {
                        a.eq_ignore_ascii_case(b)
                    }
                };
                catalog
                    .services
                    .iter()
                    .filter(|s| eq(&s.name, svc))
                    .find_map(|s| {
                        s.events.iter().filter(|e| eq(&e.name, ev)).find_map(|e| {
                            e.signals
                                .iter()
                                .find(|g| eq(&g.name, sig))
                                .map(|g| plotted(s, e, g))
                        })
                    })
            };
            pick(true).or_else(|| pick(false))
        }
    }
}

/// Builds the new layout for `plot_set`: one or two panes, no duplicates.
pub fn layout_for_set(
    current: &PlotLayout,
    panes: Vec<Vec<PlottedSignal>>,
) -> Result<PlotLayout, PlotError> {
    if panes.is_empty() || panes.len() > 2 {
        return Err(invalid("panes must hold one or two lists".into()));
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (i, signals) in panes.into_iter().enumerate() {
        let mut kept = Vec::new();
        for s in signals {
            if !seen.insert(s.id.clone()) {
                return Err(invalid(format!(
                    "{}.{}.{} is listed twice",
                    s.service_name, s.event_name, s.signal
                )));
            }
            kept.push(keep_color(current, s));
        }
        out.push(PlotPane {
            id: pane_id(i + 1),
            signals: kept,
        });
    }
    check_count(PlotLayout { panes: out })
}

/// Builds the new layout for `plot_add`: like the view's `assign`, a signal
/// plotted in another pane moves; one already in the target pane stays put.
pub fn layout_for_add(
    current: &PlotLayout,
    signals: Vec<PlottedSignal>,
    pane: Option<u8>,
) -> Result<PlotLayout, PlotError> {
    let pane = pane.unwrap_or(1);
    if !(1..=2).contains(&pane) {
        return Err(invalid("pane must be 1 or 2".into()));
    }
    let target = pane_id(pane as usize);
    let mut layout = current.clone();
    if layout.panes.is_empty() {
        layout = PlotLayout::default();
    }
    if pane == 2 && layout.panes.len() < 2 {
        layout.panes.push(PlotPane {
            id: pane_id(2),
            signals: Vec::new(),
        });
    }
    for s in signals {
        let existing = layout
            .panes
            .iter()
            .flat_map(|p| p.signals.iter())
            .find(|x| x.id == s.id)
            .cloned();
        let in_target = layout
            .panes
            .iter()
            .any(|p| p.id == target && p.signals.iter().any(|x| x.id == s.id));
        if in_target {
            for p in &mut layout.panes {
                for x in &mut p.signals {
                    if x.id == s.id {
                        x.visible = s.visible;
                    }
                }
            }
            continue;
        }
        let mut s = s;
        if let Some(old) = existing {
            s.color = old.color;
        }
        for p in &mut layout.panes {
            p.signals.retain(|x| x.id != s.id);
        }
        if let Some(p) = layout.panes.iter_mut().find(|p| p.id == target) {
            p.signals.push(s);
        }
    }
    check_count(layout)
}

/// Builds the new layout for `plot_remove`; returns refs that named nothing.
pub fn layout_for_remove(
    current: &PlotLayout,
    params: &PlotRemoveParams,
) -> Result<(PlotLayout, Vec<String>), PlotError> {
    if !params.all && params.signals.is_empty() {
        return Err(invalid("give signals or all: true".into()));
    }
    let mut layout = current.clone();
    if params.all {
        for p in &mut layout.panes {
            p.signals.clear();
        }
        return Ok((layout, Vec::new()));
    }
    let mut not_plotted = Vec::new();
    for r in &params.signals {
        let mut hit = false;
        for p in &mut layout.panes {
            let before = p.signals.len();
            p.signals.retain(|s| !r.names(s));
            hit |= p.signals.len() != before;
        }
        if !hit {
            not_plotted.push(r.describe());
        }
    }
    Ok((layout, not_plotted))
}

fn keep_color(current: &PlotLayout, mut s: PlottedSignal) -> PlottedSignal {
    if let Some(old) = current
        .panes
        .iter()
        .flat_map(|p| p.signals.iter())
        .find(|x| x.id == s.id)
    {
        s.color = old.color.clone();
    }
    s
}

fn check_count(layout: PlotLayout) -> Result<PlotLayout, PlotError> {
    let n: usize = layout.panes.iter().map(|p| p.signals.len()).sum();
    if n > MAX_PLOTTED {
        return Err(invalid(format!(
            "at most {MAX_PLOTTED} signals can be plotted ({n} asked)"
        )));
    }
    Ok(layout)
}

impl PlotState {
    /// The view's report (or the first one after it started).
    /// Returns the layout to save when saving is open (VU-040).
    pub fn report(&self, report: PlotReport) -> Option<PlotLayout> {
        let mut save = None;
        if let Ok(mut i) = self.inner.lock() {
            // Reports come on every plot store change (zoom, cursor); only
            // a changed layout is worth a write, and a reset (VU-041) is not
            // undone by the next zoom.
            let changed = i.layout != report.layout || i.reported_at.is_none();
            i.layout = report.layout;
            i.applied = i.applied.max(report.applied);
            i.reported_at = Some(Instant::now());
            if changed && i.persist_from.is_some_and(|rev| report.applied >= rev) {
                save = Some(i.layout.clone());
            }
        }
        self.reported.notify_all();
        save
    }

    /// VU-040: from now on, reports at or after `revision` are saved.
    pub fn open_persist(&self, revision: u64) {
        if let Ok(mut i) = self.inner.lock() {
            i.persist_from = Some(revision);
        }
    }

    /// The current agent revision (0 before any change).
    pub fn revision(&self) -> u64 {
        self.inner.lock().map(|i| i.revision).unwrap_or(0)
    }

    /// What the view should show: read by a view at start.
    pub fn state(&self) -> PlotApply {
        let i = self.inner.lock().expect("plot state poisoned");
        PlotApply {
            revision: i.revision,
            layout: i.layout.clone(),
        }
    }

    pub fn layout(&self) -> PlotLayout {
        self.inner
            .lock()
            .map(|i| i.layout.clone())
            .unwrap_or_default()
    }

    pub fn view(&self) -> PlotView {
        let i = self.inner.lock().expect("plot state poisoned");
        view_of(&i, None, Vec::new())
    }

    /// Stores an agent's layout and returns the `plot:apply` payload.
    pub fn begin_change(&self, layout: PlotLayout) -> PlotApply {
        let mut i = self.inner.lock().expect("plot state poisoned");
        i.revision += 1;
        i.layout = layout;
        PlotApply {
            revision: i.revision,
            layout: i.layout.clone(),
        }
    }

    /// Waits until the view reports `revision` applied, or `wait` passes.
    pub fn wait_applied(
        &self,
        revision: u64,
        wait: Duration,
        not_plotted: Vec<String>,
    ) -> PlotView {
        let deadline = Instant::now() + wait;
        let mut i = self.inner.lock().expect("plot state poisoned");
        // A view that never reported is not running yet; it reads the
        // layout with `plot_state` when it starts.
        while i.applied < revision && i.reported_at.is_some() {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            i = match self.reported.wait_timeout(i, deadline - now) {
                Ok((g, _)) => g,
                Err(p) => p.into_inner().0,
            };
        }
        let applied = i.applied >= revision;
        view_of(&i, Some(applied), not_plotted)
    }
}

impl PlotState {
    /// MG-004: a new export request for the view, or why there is none.
    pub fn begin_export(&self, params: &PlotExportParams) -> Result<PlotExportRequest, PlotError> {
        let pane = usize::from(params.pane.unwrap_or(1));
        if pane == 0 || pane > 2 {
            return Err(invalid(format!("pane must be 1 or 2 ({pane} asked)")));
        }
        let path = params.path.trim();
        if path.is_empty() || !std::path::Path::new(path).is_absolute() {
            return Err(invalid(format!(
                "path must be an absolute file path ({path:?} given)"
            )));
        }
        let mut i = self.inner.lock().expect("plot state poisoned");
        if i.reported_at.is_none() {
            return Err((-32000, "the Signals view has not started yet".into()));
        }
        if pane > i.layout.panes.len() {
            return Err(invalid(format!(
                "pane {pane} is not shown: the Signals view has {} pane(s)",
                i.layout.panes.len()
            )));
        }
        i.export_seq += 1;
        Ok(PlotExportRequest {
            id: i.export_seq,
            pane,
            path: path.to_string(),
        })
    }

    /// The view's answer to request `id` (written or failed).
    pub fn finish_export(&self, id: u64, result: Result<PlotExportDone, String>) {
        if let Ok(mut i) = self.inner.lock() {
            // Answers nobody waits for any more do not pile up.
            i.exports.retain(|(n, _)| id.saturating_sub(*n) < 16);
            i.exports.push((id, result));
        }
        self.reported.notify_all();
    }

    /// Waits for the answer to request `id`, or `wait` passes.
    pub fn wait_export(&self, id: u64, wait: Duration) -> Result<PlotExportDone, PlotError> {
        let deadline = Instant::now() + wait;
        let mut i = self.inner.lock().expect("plot state poisoned");
        loop {
            if let Some(at) = i.exports.iter().position(|(n, _)| *n == id) {
                let (_, result) = i.exports.swap_remove(at);
                return result.map_err(|e| (-32000, e));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err((
                    -32000,
                    format!(
                        "the Signals view did not hand over the CSV within {} s",
                        wait.as_secs()
                    ),
                ));
            }
            i = match self.reported.wait_timeout(i, deadline - now) {
                Ok((g, _)) => g,
                Err(p) => p.into_inner().0,
            };
        }
    }
}

/// Writes a pane's CSV (MG-004); the answer of an agent's request also
/// releases its `plot_export_csv` call.
pub fn write_csv(state: &PlotState, csv: PlotCsv) -> Result<PlotExportDone, String> {
    let result = std::fs::write(&csv.path, csv.csv.as_bytes())
        .map(|()| PlotExportDone {
            pane: csv.pane,
            path: csv.path.clone(),
            rows: csv.rows,
            columns: csv.columns.clone(),
            bytes: csv.csv.len() as u64,
        })
        .map_err(|e| format!("cannot write {}: {e}", csv.path));
    if let Some(id) = csv.request {
        state.finish_export(id, result.clone());
    }
    result
}

/// Desktop command: the view hands over a pane's CSV to write.
pub fn plot_export_write(
    state: crate::host::State<'_, PlotState>,
    csv: PlotCsv,
) -> Result<PlotExportDone, String> {
    write_csv(&state, csv)
}

/// `plot_export_csv`: asks the view for the pane's CSV of its visible window
/// and answers once the file is written (MG-004, the Export button's file).
pub fn export(
    engine: &crate::Engine,
    params: &PlotExportParams,
) -> Result<PlotExportDone, PlotError> {
    let state = engine.state::<PlotState>();
    let request = state.begin_export(params)?;
    engine
        .emit(EVENT_PLOT_EXPORT, &request)
        .map_err(|e| (-32000, e))?;
    state.wait_export(request.id, EXPORT_WAIT)
}

fn view_of(i: &Inner, applied: Option<bool>, not_plotted: Vec<String>) -> PlotView {
    let panes: Vec<PlotPaneDto> = i
        .layout
        .panes
        .iter()
        .enumerate()
        .map(|(n, p)| PlotPaneDto {
            pane: n + 1,
            signals: p
                .signals
                .iter()
                .map(|s| PlotSignalDto {
                    path: format!("{}.{}.{}", s.service_name, s.event_name, s.signal),
                    service: s.service,
                    event: s.event,
                    signal: s.signal.clone(),
                    unit: s.unit.clone(),
                    color: s.color.clone(),
                    visible: s.visible,
                })
                .collect(),
        })
        .collect();
    PlotView {
        split: panes.len() > 1,
        signal_count: panes.iter().map(|p| p.signals.len()).sum(),
        panes,
        report_age_ms: i.reported_at.map(|t| t.elapsed().as_millis() as u64),
        applied,
        not_plotted,
    }
}

/// Sends an agent's layout to the window and waits for the view to apply it.
pub fn apply(engine: &crate::Engine, layout: PlotLayout, not_plotted: Vec<String>) -> PlotView {
    let state = engine.state::<PlotState>();
    let payload = state.begin_change(layout);
    let _ = engine.emit(EVENT_PLOT_APPLY, &payload);
    state.wait_applied(payload.revision, APPLY_WAIT, not_plotted)
}

/// Desktop command: the view reports its plot after every change; once the
/// start's restore has run, the layout is remembered (VU-040).
pub fn plot_report(
    state: crate::host::State<'_, PlotState>,
    settings: crate::host::State<'_, crate::settings::SettingsState>,
    report: PlotReport,
) {
    if let Some(layout) = state.report(report) {
        settings.remember_plot(layout);
    }
}

/// VU-040: the saved plot, resolved against the catalog now active. Each
/// signal is found by service id, event id and signal name, keeping its
/// colour and visibility; the ones not found are returned by path.
pub fn restore_layout(
    catalog: Option<&radeau_catalog::Catalog>,
    saved: &PlotLayout,
) -> (PlotLayout, Vec<String>) {
    let mut missing = Vec::new();
    let mut panes = Vec::new();
    for (n, pane) in saved.panes.iter().take(2).enumerate() {
        let mut signals = Vec::new();
        for s in &pane.signals {
            let r = SignalRef::Key {
                service: s.service,
                event: s.event,
                signal: s.signal.clone(),
                visible: None,
            };
            match catalog.and_then(|c| find(c, &r)) {
                Some(mut found) if signals.len() + panes_len(&panes) < MAX_PLOTTED => {
                    found.color = s.color.clone();
                    found.visible = s.visible;
                    signals.push(found);
                }
                _ => missing.push(format!("{}.{}.{}", s.service_name, s.event_name, s.signal)),
            }
        }
        panes.push(PlotPane {
            id: pane_id(n + 1),
            signals,
        });
    }
    if panes.is_empty() {
        panes.push(PlotPane {
            id: pane_id(1),
            signals: Vec::new(),
        });
    }
    (PlotLayout { panes }, missing)
}

fn panes_len(panes: &[PlotPane]) -> usize {
    panes.iter().map(|p| p.signals.len()).sum()
}

/// VU-040: at start, after the network description: puts the saved plot
/// back in the window (as an agent's change would) and opens saving. A
/// signal no longer in the catalog becomes a restore note.
pub fn restore_at_start(engine: &crate::Engine) -> Vec<String> {
    let state = engine.state::<PlotState>();
    let settings = engine.state::<crate::settings::SettingsState>();
    let saved = settings.get().plot;
    let Some(saved) = saved.filter(|l| l.panes.iter().any(|p| !p.signals.is_empty())) else {
        state.open_persist(state.revision());
        return Vec::new();
    };
    let catalog = engine.state::<crate::catalog::CatalogState>();
    let (layout, missing) = catalog.with_active(|c| restore_layout(c, &saved));
    let payload = state.begin_change(layout);
    state.open_persist(payload.revision);
    let _ = engine.emit(EVENT_PLOT_APPLY, &payload);
    missing
}

/// Desktop command: the view reads the agent's layout when it starts.
pub fn plot_state(state: crate::host::State<'_, PlotState>) -> PlotApply {
    state.state()
}

#[cfg(test)]
mod tests {
    use super::*;
    use radeau_catalog::Catalog;
    use serde_json::json;

    fn catalog() -> Catalog {
        let bytes = include_bytes!("../../../fixtures/arxml/adaptive-r19.arxml");
        crate::catalog::parse_bytes(bytes).unwrap().0
    }

    fn refs(v: serde_json::Value) -> Vec<SignalRef> {
        serde_json::from_value(v).unwrap()
    }

    fn ids(l: &PlotLayout) -> Vec<Vec<String>> {
        l.panes
            .iter()
            .map(|p| p.signals.iter().map(|s| s.signal.clone()).collect())
            .collect()
    }

    #[test]
    fn au_026_refs_resolve_by_key_or_path_and_unknown_ones_are_named() {
        let c = catalog();
        let first = &c.services[0];
        let ev = &first.events[0];
        let sig = &ev.signals[0];
        let by_key = resolve(
            Some(&c),
            &refs(
                json!([{ "service": first.service_id, "event": ev.event_id, "signal": sig.name }]),
            ),
        )
        .unwrap();
        let path = format!("{}.{}.{}", first.name, ev.name, sig.name);
        let by_path = resolve(Some(&c), &refs(json!([path.to_lowercase()]))).unwrap();
        assert_eq!(by_key, by_path);
        assert_eq!(
            by_key[0].id,
            format!("{}:{}:{}", first.service_id, ev.event_id, sig.name)
        );
        let err = resolve(Some(&c), &refs(json!(["No.Such.Signal", path]))).unwrap_err();
        assert_eq!(err.0, -32602);
        assert!(err.1.contains("No.Such.Signal") && !err.1.contains(&sig.name));
        assert_eq!(resolve(None, &refs(json!([path]))).unwrap_err().0, -32000);
        let hidden = resolve(Some(&c), &refs(json!([{ "path": path, "visible": false }]))).unwrap();
        assert!(!hidden[0].visible);
    }

    #[test]
    fn au_026_dotted_signal_names_resolve_by_path() {
        let c = catalog();
        let (s, e, g) = c
            .services
            .iter()
            .flat_map(|s| s.events.iter().map(move |e| (s, e)))
            .flat_map(|(s, e)| e.signals.iter().map(move |g| (s, e, g)))
            .find(|(_, _, g)| g.name.contains('.'))
            .expect("the fixture has a dotted signal name");
        let got = resolve(
            Some(&c),
            &refs(json!([format!("{}.{}.{}", s.name, e.name, g.name)])),
        )
        .unwrap();
        assert_eq!(got[0].signal, g.name);
    }

    fn sig(name: &str) -> PlottedSignal {
        PlottedSignal {
            id: format!("1:2:{name}"),
            service: 1,
            event: 2,
            signal: name.into(),
            name: name.into(),
            unit: String::new(),
            event_name: "Ev".into(),
            service_name: "Svc".into(),
            color: None,
            visible: true,
        }
    }

    #[test]
    fn au_026_set_replaces_panes_and_keeps_known_colours() {
        let mut current = PlotLayout::default();
        let mut a = sig("A");
        a.color = Some("#123456".into());
        current.panes[0].signals.push(a);
        let set = layout_for_set(&current, vec![vec![sig("B")], vec![sig("A")]]).unwrap();
        assert_eq!(ids(&set), vec![vec!["B"], vec!["A"]]);
        assert_eq!(set.panes[1].signals[0].color.as_deref(), Some("#123456"));
        assert_eq!(set.panes[1].id, "pane-2");
        assert!(layout_for_set(&current, vec![]).is_err());
        assert!(layout_for_set(&current, vec![vec![], vec![], vec![]]).is_err());
        assert!(layout_for_set(&current, vec![vec![sig("A")], vec![sig("A")]]).is_err());
        let many: Vec<_> = (0..65).map(|n| sig(&format!("S{n}"))).collect();
        assert!(layout_for_set(&current, vec![many])
            .unwrap_err()
            .1
            .contains("at most 64"));
    }

    #[test]
    fn au_026_add_moves_between_panes_and_splits_for_pane_two() {
        let one = layout_for_add(&PlotLayout::default(), vec![sig("A"), sig("B")], None).unwrap();
        assert_eq!(ids(&one), vec![vec!["A", "B"]]);
        let two = layout_for_add(&one, vec![sig("A")], Some(2)).unwrap();
        assert_eq!(ids(&two), vec![vec!["B"], vec!["A"]]);
        // Already in the target pane: stays where it is.
        let same = layout_for_add(&two, vec![sig("B")], Some(1)).unwrap();
        assert_eq!(ids(&same), ids(&two));
        assert!(layout_for_add(&two, vec![sig("C")], Some(3)).is_err());
    }

    #[test]
    fn au_026_remove_by_ref_or_all_names_what_was_not_plotted() {
        let l = layout_for_set(
            &PlotLayout::default(),
            vec![vec![sig("A"), sig("B")], vec![sig("C")]],
        )
        .unwrap();
        let params: PlotRemoveParams =
            serde_json::from_value(json!({ "signals": ["svc.ev.a", { "service": 1, "event": 2, "signal": "C" }, "Svc.Ev.Z"] }))
                .unwrap();
        let (after, missing) = layout_for_remove(&l, &params).unwrap();
        assert_eq!(ids(&after), vec![vec!["B"], vec![]]);
        assert_eq!(missing, vec!["Svc.Ev.Z"]);
        let all: PlotRemoveParams = serde_json::from_value(json!({ "all": true })).unwrap();
        let (empty, _) = layout_for_remove(&l, &all).unwrap();
        assert_eq!(ids(&empty), vec![Vec::<String>::new(), vec![]]);
        let none: PlotRemoveParams = serde_json::from_value(json!({})).unwrap();
        assert!(layout_for_remove(&l, &none).is_err());
    }

    #[test]
    fn au_027_a_change_waits_for_the_view_to_report_its_revision() {
        let state = std::sync::Arc::new(PlotState::default());
        // No view yet: answers at once, not applied.
        let p = state
            .begin_change(layout_for_set(&PlotLayout::default(), vec![vec![sig("A")]]).unwrap());
        let started = Instant::now();
        let v = state.wait_applied(p.revision, Duration::from_secs(5), vec![]);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(v.applied, Some(false));
        assert_eq!(v.report_age_ms, None);
        // A view that runs but does not answer: not applied, after the wait.
        state.report(PlotReport {
            layout: PlotLayout::default(),
            applied: 0,
        });
        let p = state
            .begin_change(layout_for_set(&PlotLayout::default(), vec![vec![sig("A")]]).unwrap());
        let v = state.wait_applied(p.revision, Duration::from_millis(50), vec![]);
        assert_eq!(v.applied, Some(false));
        // A view that reports the revision (with its colour) releases the wait.
        let p = state
            .begin_change(layout_for_set(&PlotLayout::default(), vec![vec![sig("B")]]).unwrap());
        let s2 = state.clone();
        let mut shown = p.layout.clone();
        shown.panes[0].signals[0].color = Some("#3D7EFF".into());
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            s2.report(PlotReport {
                layout: shown,
                applied: p.revision,
            });
        });
        let v = state.wait_applied(p.revision, Duration::from_secs(5), vec![]);
        t.join().unwrap();
        assert_eq!(v.applied, Some(true));
        assert_eq!(v.panes[0].signals[0].color.as_deref(), Some("#3D7EFF"));
        assert_eq!(v.panes[0].signals[0].path, "Svc.Ev.B");
        assert_eq!(state.state().revision, 3);
    }

    #[test]
    fn mg_004_an_export_the_view_does_not_answer_times_out_and_answers_do_not_pile_up() {
        let state = PlotState::default();
        state.report(PlotReport {
            layout: PlotLayout::default(),
            applied: 0,
        });
        let params = PlotExportParams {
            pane: None,
            path: std::env::temp_dir().join("x.csv").display().to_string(),
        };
        let r = state.begin_export(&params).unwrap();
        assert_eq!((r.id, r.pane), (1, 1));
        let err = state
            .wait_export(r.id, Duration::from_millis(30))
            .unwrap_err();
        assert_eq!(err.0, -32000);
        // A late answer is kept only for a while; a failed write is the error.
        for id in 1..=40 {
            state.finish_export(id, Err(format!("e{id}")));
        }
        assert!(state.inner.lock().unwrap().exports.len() <= 16);
        assert_eq!(
            state
                .wait_export(40, Duration::from_millis(1))
                .unwrap_err()
                .1,
            "e40"
        );
    }

    #[test]
    fn au_027_report_and_view_use_the_documented_names() {
        let report: PlotReport = serde_json::from_value(json!({
            "panes": [{ "id": "pane-1", "signals": [{
                "id": "1:2:A", "service": 1, "event": 2, "signal": "A", "name": "A", "unit": "m/s",
                "eventName": "Ev", "serviceName": "Svc", "color": "#fff"
            }]}],
            "applied": 0
        }))
        .unwrap();
        let state = PlotState::default();
        state.report(report);
        let v = serde_json::to_value(state.view()).unwrap();
        assert_eq!(v["panes"][0]["pane"], 1);
        assert_eq!(v["panes"][0]["signals"][0]["path"], "Svc.Ev.A");
        assert_eq!(v["panes"][0]["signals"][0]["visible"], true);
        assert_eq!(v["split"], false);
        assert_eq!(v["signalCount"], 1);
        assert!(v["reportAgeMs"].is_u64());
        assert!(v.get("applied").is_none());
        let apply = serde_json::to_value(state.state()).unwrap();
        assert_eq!(apply["revision"], 0);
        assert_eq!(apply["panes"][0]["signals"][0]["serviceName"], "Svc");
    }

    #[test]
    fn saved_plot_comes_back_in_its_colours_and_missing_signals_are_named_vu_040() {
        // VU-040: panes, order, colours and visibility come back; a signal
        // that no longer resolves is named.
        let cat = catalog();
        let svc = &cat.services[0];
        let ev = svc.events.iter().find(|e| e.signals.len() >= 2).unwrap();
        let mut a = super::plotted(svc, ev, &ev.signals[0]);
        a.color = Some("#123456".into());
        a.visible = false;
        let b = super::plotted(svc, ev, &ev.signals[1]);
        let mut gone = b.clone();
        gone.id = "1:2:Gone".into();
        gone.signal = "Gone".into();
        gone.name = "Gone".into();
        let saved = PlotLayout {
            panes: vec![
                PlotPane {
                    id: "pane-1".into(),
                    signals: vec![a.clone(), gone],
                },
                PlotPane {
                    id: "pane-2".into(),
                    signals: vec![b.clone()],
                },
            ],
        };
        let (layout, missing) = restore_layout(Some(&cat), &saved);
        assert_eq!(layout.panes.len(), 2);
        assert_eq!(layout.panes[0].signals, vec![a]);
        assert_eq!(layout.panes[1].signals, vec![b]);
        assert_eq!(missing.len(), 1);
        assert!(missing[0].ends_with(".Gone"), "{missing:?}");
        let (none, all_missing) = restore_layout(None, &saved);
        assert!(none.panes.iter().all(|p| p.signals.is_empty()));
        assert_eq!(all_missing.len(), 3);
    }

    #[test]
    fn reports_are_saved_only_after_the_restore_and_only_when_changed_vu_040() {
        // VU-040: the restore is not overwritten by the view's first report.
        let state = PlotState::default();
        let report = |layout: PlotLayout, applied: u64| PlotReport { layout, applied };
        let empty = PlotLayout::default();
        // A view that starts before the restore: not saved.
        assert!(state.report(report(empty.clone(), 0)).is_none());
        let restored = PlotLayout {
            panes: vec![
                PlotPane {
                    id: "pane-1".into(),
                    signals: vec![],
                },
                PlotPane {
                    id: "pane-2".into(),
                    signals: vec![],
                },
            ],
        };
        let rev = state.begin_change(restored.clone()).revision;
        state.open_persist(rev);
        // A late report from before the restore: not saved.
        assert!(state.report(report(empty.clone(), 0)).is_none());
        // The echo of the restore, then a user change: saved.
        state.report(report(restored.clone(), rev));
        assert_eq!(
            state.report(report(empty.clone(), rev)),
            Some(empty.clone())
        );
        // The same layout again (a zoom): no write.
        assert!(state.report(report(empty, rev)).is_none());
    }
}
