//! CN-031: an agent drives CAN end to end through radeau-mcp: import a DBC,
//! open a log, find a message and read its signal.

mod common;

use common::{mcp_binary, Headless, Mcp};
use serde_json::json;

fn fixture(name: &str) -> String {
    format!("{}/../../fixtures/can/{name}", env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn cn_031_an_agent_imports_a_dbc_opens_a_log_finds_a_message_and_reads_a_signal() {
    let Some(bin) = mcp_binary() else {
        eprintln!("radeau-mcp is not built next to radeau-headless; skipped");
        return;
    };
    let server = Headless::start("can", &[]);
    let mut mcp = Mcp::start(&bin, server.port);

    let imported = mcp
        .call(
            "catalog_import",
            json!({ "path": fixture("vehicle-chassis.dbc") }),
        )
        .expect("catalog_import");
    assert!(
        imported.to_string().contains("vehicle-chassis"),
        "{imported}"
    );

    // The first log of the drive: its path is the source of what follows.
    let log = fixture("drive.asc");
    mcp.call("replay_open", json!({ "path": log }))
        .expect("replay_open");
    let found = mcp
        .call(
            "trace_query",
            json!({
                "filter": "can.name == \"VehicleMotion\"",
                "from": { "kind": "file", "path": log },
                "limit": 5
            }),
        )
        .expect("trace_query");
    assert!(found["total"].as_u64().unwrap() > 0, "{found}");
    let row = &found["rows"][0];
    assert!(row.to_string().contains("VehicleMotion"), "{row}");

    let services = mcp
        .call("catalog_signals", json!({ "name": "VehicleSpeed" }))
        .expect("catalog_signals");
    assert!(services.to_string().contains("VehicleMotion"), "{services}");

    let samples = mcp
        .call(
            "signal_samples",
            json!({
                "keys": [{ "service": 0x1_0001, "event": 0x100, "signal": "VehicleSpeed" }],
                "from": { "kind": "file", "path": log }
            }),
        )
        .expect("signal_samples");
    assert!(
        samples["values"][0]
            .as_array()
            .is_some_and(|v| v.len() > 10),
        "{samples}"
    );
}
