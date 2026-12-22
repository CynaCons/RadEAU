//! AU-036, AU-037: an agent faults the simulator it is capturing and finds
//! the consequence in the trace, over radeau-mcp (when built) against two
//! in-process simulators like the Try demo one.

mod common;

use common::{mcp_binary, wait_until, Headless, Mcp};
use serde_json::{json, Value};
use std::time::Duration;

enum Client {
    Mcp(Mcp),
    Rpc(common::Rpc),
}

impl Client {
    fn call(&mut self, method: &str, params: Value) -> Value {
        match self {
            Client::Mcp(m) => m
                .call(method, params.clone())
                .unwrap_or_else(|e| panic!("{method} {params}: {e}")),
            Client::Rpc(r) => r.call(method, params),
        }
    }

    fn service(&mut self, name: &str) -> Value {
        let status = self.call("sim_status", json!({}));
        let services = status["services"].as_array().expect("services");
        services
            .iter()
            .find(|s| s["name"] == name)
            .unwrap_or_else(|| panic!("no {name} in {status}"))
            .clone()
    }

    /// The SD monitor's state and reason for a service (seen from outside).
    fn observed(&mut self, id: u16) -> (String, String) {
        let sd = self.call("sd_state", json!({}));
        let rows = sd["services"].as_array().expect("sd services").clone();
        rows.iter()
            .find(|row| row["service"] == id)
            .map(|row| {
                (
                    row["state"].as_str().unwrap_or_default().to_string(),
                    row["reason"].as_str().unwrap_or_default().to_string(),
                )
            })
            .unwrap_or_default()
    }
}

const RADAR: u16 = 0x1102;

#[test]
fn au_037_an_agent_stops_a_service_finds_it_and_brings_it_back() {
    // The second simulator must not notice anything: the call goes to the
    // one in the trace, whatever ports both use.
    let captured = ecu_netsim::spawn_embedded(0, 0).expect("simulator");
    let other = ecu_netsim::spawn_embedded(0, 0).expect("second simulator");
    let h = Headless::start("simctl", &[]);
    let mut direct = h.client();
    let refused = direct.raw("sim_status", json!({}));
    assert_eq!(refused["error"]["code"], -32000, "{refused}");

    let mut c = match mcp_binary() {
        Some(bin) => Client::Mcp(Mcp::start(&bin, h.port)),
        None => Client::Rpc(h.client()),
    };
    let sim = |addr: std::net::SocketAddr| json!({ "source": { "kind": "sim", "addr": addr.to_string() } });
    c.call("capture_start", sim(captured.monitor));
    assert!(
        wait_until(Duration::from_secs(10), || c.observed(RADAR).0 == "up"),
        "radar never up: {:?}",
        c.observed(RADAR)
    );
    let status = c.call("sim_status", json!({}));
    assert_eq!(
        status["control"],
        captured.control.expect("control channel").to_string()
    );
    assert_eq!(status["nodes"].as_array().unwrap().len(), 5);
    assert_eq!(c.service("RadarTargets")["offering"], true);

    // The query that must come back empty after the fault finds events now.
    assert!(wait_until(Duration::from_secs(3), || {
        let events = json!({ "protocols": ["SOME/IP"], "nameContains": "0x1102" });
        c.call("trace_query", events)["total"].as_u64() > Some(3)
    }));

    // Trigger. The answer says where in the trace to look.
    let fault = c.call(
        "sim_fault",
        json!({ "verb": "stop_offer", "service": "RadarTargets" }),
    );
    assert_eq!(fault["applied"]["verb"], "stop_offer");
    let after = fault["trace"]["afterIdx"].as_u64().expect("afterIdx");
    assert!(fault["trace"]["utc"].is_string(), "{fault}");

    // Diagnose from the traffic alone.
    assert!(wait_until(Duration::from_secs(3), || c.observed(RADAR).0 == "down"));
    assert_eq!(c.observed(RADAR).1, "StopOffer");
    std::thread::sleep(Duration::from_millis(600));
    let sd = c.call("sd_state", json!({}));
    let stop = sd["transitions"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|t| t["reason"] == "StopOffer")
        .expect("the StopOffer transition")
        .clone();
    let stop_idx = stop["frameIdx"].as_u64().expect("frame of the StopOffer");
    assert!(stop_idx > after, "StopOffer {stop_idx} after {after}");
    let events =
        json!({ "protocols": ["SOME/IP"], "nameContains": "0x1102", "afterIdx": stop_idx });
    assert_eq!(c.call("trace_query", events.clone())["total"], 0);
    assert_eq!(c.service("RadarTargets")["eventsFlowing"], false);

    // Bring it back.
    c.call(
        "sim_fault",
        json!({ "verb": "resume_offer", "service": "0x1102" }),
    );
    assert!(wait_until(Duration::from_secs(5), || {
        c.call("trace_query", events.clone())["total"].as_u64() > Some(0)
    }));
    assert_eq!(c.observed(RADAR).0, "up");

    // The simulator's own parameter check reaches the client as such.
    let bad = direct.raw(
        "sim_fault",
        json!({ "verb": "delay_events", "service": "radar", "ms": 5 }),
    );
    assert_eq!(bad["error"]["code"], -32602, "{bad}");
    let message = bad["error"]["message"].as_str().unwrap();
    assert!(message.contains("durationMs"), "{message}");

    // The other simulator saw none of it.
    c.call("capture_stop", json!({}));
    c.call("capture_start", sim(other.monitor));
    assert!(wait_until(Duration::from_secs(5), || {
        direct.raw("sim_status", json!({}))["result"]["scenario"]["faultsApplied"] == json!([])
    }));
    assert_eq!(
        c.call("sim_status", json!({}))["control"],
        other.control.unwrap().to_string()
    );

    // A stopped simulator is said to be gone, not silently ignored.
    other.stop();
    assert!(wait_until(Duration::from_secs(5), || {
        direct.raw("sim_status", json!({}))["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("not connected") || m.contains("simulator stopped"))
    }));
    captured.stop();
}
