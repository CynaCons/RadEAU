//! SRS_restbus RB-016 (and the RB-015 timing loop as measured from outside):
//! the rest-bus driven end to end through radeau-mcp against radeau-headless,
//! on the virtual bus.

mod common;

use std::time::{Duration, Instant};

use common::{mcp_binary, Headless, Mcp};
use serde_json::{json, Value};

fn message<'a>(status: &'a Value, name: &str) -> &'a Value {
    status["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == name)
        .unwrap_or_else(|| panic!("no message {name}: {status}"))
}

/// RB-016: `restbus_load`, `restbus_start`, `restbus_status`,
/// `restbus_update`, `restbus_send` and `restbus_stop` are MCP tools, and
/// each does what the Rest-bus page does: load the example, run it on the
/// virtual bus (whose capture starts with it), edit a cycle and an enable
/// flag live, send an on-demand message once, stop.
#[test]
fn rb_016_rest_bus_through_radeau_mcp() {
    let Some(bin) = mcp_binary() else {
        eprintln!(
            "SKIP: radeau-mcp is not built next to radeau-headless (cargo build -p radeau-mcp)"
        );
        return;
    };
    let h = Headless::start("rb016", &[]);
    let mut m = Mcp::start(&bin, h.port);
    let tools = m.tools();
    for t in [
        "restbus_load",
        "restbus_start",
        "restbus_stop",
        "restbus_status",
        "restbus_update",
        "restbus_send",
    ] {
        assert!(tools.iter().any(|x| x == t), "{t} is not an MCP tool");
    }
    let mut call = |tool: &str, args: Value| {
        m.call(tool, args.clone())
            .unwrap_or_else(|e| panic!("{tool} {args}: {e}"))
    };

    let loaded = call("restbus_load", json!({ "example": true }));
    assert_eq!(loaded["loaded"], true, "{loaded}");
    assert_eq!(loaded["running"], false);
    let started = call("restbus_start", json!({ "target": { "kind": "virtual" } }));
    assert_eq!(started["running"], true, "{started}");

    std::thread::sleep(Duration::from_millis(2000));
    let s1 = call("restbus_status", json!({}));
    let v1 = message(&s1, "Gateway_VehicleState");
    let sent1 = v1["sent"].as_u64().unwrap();
    // 10 ms message: one send per cycle of the time it really ran (a busy
    // machine sleeps longer than the 2 s asked for).
    let ran_s = s1["elapsedS"].as_f64().unwrap();
    assert!(ran_s >= 1.9, "{ran_s} s");
    // A cycle the machine slept through is counted as missed, not sent late,
    // so the grid is: sent + missed = time / cycle.
    let cycles1 = sent1 + v1["missed"].as_u64().unwrap();
    assert!(
        (cycles1 as f64 - ran_s * 100.0).abs() <= 2.0,
        "{sent1} sends in {ran_s} s: {v1}"
    );
    assert_eq!(v1["errors"], 0);
    // The virtual capture started with it and saw the frames.
    let cap = call("capture_status", json!({}));
    assert_eq!(cap["running"], true, "{cap}");

    // Live edits: a cycle (new grid from now) and an enable flag.
    let objects_before = message(&s1, "Adas_ObjectList")["sent"].as_u64().unwrap();
    call(
        "restbus_update",
        json!({ "name": "Gateway_VehicleState", "cycleMs": 50.0 }),
    );
    call(
        "restbus_update",
        json!({ "name": "Adas_ObjectList", "enabled": false }),
    );
    let edited = Instant::now();
    let s_edit = call("restbus_status", json!({}));
    let base_vehicle = message(&s_edit, "Gateway_VehicleState")["sent"]
        .as_u64()
        .unwrap();
    let base_objects = message(&s_edit, "Adas_ObjectList")["sent"]
        .as_u64()
        .unwrap();
    assert!(base_objects >= objects_before);
    // One-shot send of the on-demand message.
    let heartbeat = message(&s_edit, "Adas_Heartbeat")["sent"].as_u64().unwrap();
    call("restbus_send", json!({ "name": "Adas_Heartbeat" }));
    std::thread::sleep(Duration::from_millis(1000));
    let s2 = call("restbus_status", json!({}));
    let waited = edited.elapsed().as_secs_f64();
    let vehicle = message(&s2, "Gateway_VehicleState");
    assert_eq!(vehicle["cycleMs"], 50.0);
    let new_sends = vehicle["sent"].as_u64().unwrap() - base_vehicle;
    let expected = waited * 1000.0 / 50.0;
    assert!(
        (new_sends as f64 - expected).abs() <= 3.0,
        "{new_sends} sends in {waited:.3} s at 50 ms"
    );
    let objects = message(&s2, "Adas_ObjectList");
    assert_eq!(objects["enabled"], false);
    assert!(
        objects["sent"].as_u64().unwrap() <= base_objects + 1,
        "a disabled message keeps sending: {objects}"
    );
    let hb = message(&s2, "Adas_Heartbeat");
    assert!(hb["sent"].as_u64().unwrap() > heartbeat, "{hb}");

    let stopped = call("restbus_stop", json!({}));
    assert_eq!(stopped["running"], false, "{stopped}");
    let total = stopped["sent"].as_u64().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        call("restbus_status", json!({}))["sent"].as_u64().unwrap(),
        total
    );
    eprintln!(
        "RB-016: {sent1} sends of the 10 ms message in {ran_s:.3} s; {new_sends} at 50 ms in {waited:.3} s; total {total}"
    );
}

/// RB-015 as seen from outside on this machine: over 3 s on the virtual bus
/// the 10 ms message keeps its grid (sends = elapsed / cycle ± 2) and its
/// lateness stays below a millisecond on average. (The Windows timer
/// resolution clause needs a Windows machine.)
#[test]
fn rb_015_timing_loop_keeps_the_grid() {
    let h = Headless::start("rb015", &[]);
    let mut c = h.client();
    c.call("restbus_load", json!({ "example": true }));
    let t0 = Instant::now();
    c.call("restbus_start", json!({ "target": { "kind": "virtual" } }));
    std::thread::sleep(Duration::from_millis(3000));
    let s = c.call("restbus_status", json!({}));
    let elapsed = t0.elapsed().as_secs_f64();
    c.call("restbus_stop", json!({}));
    let v = message(&s, "Gateway_VehicleState");
    let sent = v["sent"].as_u64().unwrap() as f64;
    let late_mean = v["lateMeanUs"].as_f64().unwrap();
    let late_max = v["lateMaxUs"].as_f64().unwrap();
    // The grid: every cycle of the time it ran was sent or counted as missed.
    let missed = v["missed"].as_u64().unwrap() as f64;
    assert!(
        (sent + missed - s["elapsedS"].as_f64().unwrap() * 100.0).abs() <= 2.0,
        "{sent} sends and {missed} missed in {} s",
        s["elapsedS"]
    );
    assert!(sent <= elapsed * 100.0 + 2.0);
    // No cycle is missed on a machine of our own. A shared CI runner can
    // stop the whole process for tens of milliseconds (64 ms seen on macOS):
    // there a few missed cycles are the runner's, up to 5 % of them.
    let allowed = if std::env::var_os("CI").is_some() {
        (0.05 * (sent + missed)).floor()
    } else {
        0.0
    };
    assert!(missed <= allowed, "{v}");
    assert!(late_mean < 1000.0, "mean lateness {late_mean} µs");
    eprintln!(
        "RB-015: {sent} sends in {:.3} s; lateness mean {late_mean:.1} µs, max {late_max:.1} µs; all messages missed {}",
        s["elapsedS"], s["missed"]
    );
}
