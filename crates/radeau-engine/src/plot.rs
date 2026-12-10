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
    pub fn report(&self, report: PlotReport) {
        if let Ok(mut i) = self.inner.lock() {
            i.layout = report.layout;
            i.applied = i.applied.max(report.applied);
            i.reported_at = Some(Instant::now());
        }
        self.reported.notify_all();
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

/// Desktop command: the view reports its plot after every change.
pub fn plot_report(state: crate::host::State<'_, PlotState>, report: PlotReport) {
    state.report(report);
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
}
