//! SRS_diagnostics, the DoIP tester and the DoIP console end to end: a
//! radeau-headless child, driven over its automation port and over
//! radeau-mcp, against doip-ecu-sim (in process).
//!
//! The capture test needs libpcap and capture rights on `lo`; without them it
//! says so and returns (the evidence run is recorded in SRS_diagnostics §14).

mod common;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use common::{mcp_binary, wait_until, Headless, Mcp};
use doip_ecu_sim::{Sim, SimConfig};
use serde_json::{json, Value};

fn sim(cfg: Value) -> Sim {
    let cfg: SimConfig = serde_json::from_value(cfg).expect("sim config");
    Sim::start(cfg, false).expect("start doip-ecu-sim")
}

/// One call, through radeau-mcp when it was built, else straight to the port.
enum Client {
    Mcp(Mcp),
    Rpc(common::Rpc),
}

impl Client {
    fn new(h: &Headless) -> Self {
        match mcp_binary() {
            Some(bin) => Client::Mcp(Mcp::start(&bin, h.port)),
            None => {
                eprintln!(
                    "radeau-mcp not built next to radeau-headless: calling the port directly"
                );
                Client::Rpc(h.client())
            }
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        match self {
            Client::Mcp(m) => m
                .call(method, params.clone())
                .unwrap_or_else(|e| panic!("{method} {params}: {e}")),
            Client::Rpc(r) => r.call(method, params),
        }
    }
}

/// DG-016: a 0x78 chain far longer than one call may last. `uds_request`
/// with `wait` returns `pending` with the id within 20 s, and each
/// `uds_result` long-poll returns within 25 s, so every MCP call stays under
/// radeau-mcp's 30 s read timeout; the final answer comes from the last poll.
/// The chain lasts 50 s by default (`RADEAU_DG016_CHAIN_S` overrides; the
/// SRS evidence run used 90 s).
#[test]
fn dg_016_long_response_pending_chain_over_mcp() {
    let chain_s: u64 = std::env::var("RADEAU_DG016_CHAIN_S")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(50);
    let every_ms = 2000;
    let pendings = (chain_s * 1000 / every_ms) as u32;
    let sim = sim(json!({
        "listen": "127.0.0.1:0",
        "udp": false,
        "ecus": [{ "address": "0x1001", "name": "ECU_A", "rules": [
            { "match": "31 01 FF 00", "actions": [
                { "pending": pendings, "everyMs": every_ms },
                { "respond": "71 01 FF 00 00" }
            ] }
        ] }]
    }));
    let h = Headless::start("dg016", &[]);
    let mut c = Client::new(&h);
    let st = c.call(
        "doip_connect",
        json!({ "entity": sim.addr().to_string(), "targets": [{ "address": "0x1001" }], "reconnect": false }),
    );
    assert_eq!(st["state"], "active", "{st}");

    let t0 = Instant::now();
    let first = c.call("uds_request", json!({ "hex": "31 01 FF 00", "wait": true }));
    let took = t0.elapsed();
    assert_eq!(first["state"], "pending", "{first}");
    assert!(first["outcome"].is_null());
    assert!(
        took >= Duration::from_millis(19_000) && took <= Duration::from_secs(20),
        "uds_request returned after {took:?}"
    );
    let id = first["id"].as_u64().expect("request id");

    let mut polls = Vec::new();
    let done = loop {
        let t = Instant::now();
        let r = c.call("uds_result", json!({ "id": id, "waitMs": 60_000 }));
        let took = t.elapsed();
        polls.push(took);
        assert!(took <= Duration::from_secs(25), "uds_result took {took:?}");
        if r["state"] == "done" {
            break r;
        }
        assert_eq!(r["state"], "pending", "{r}");
        assert!(
            took >= Duration::from_millis(24_000),
            "a pending poll returned early: {took:?}"
        );
        assert!(polls.len() < 10, "never ended");
    };
    let total = t0.elapsed();
    assert_eq!(done["outcome"], "positive", "{done}");
    assert_eq!(
        done["responses"][0]["hex"]
            .as_str()
            .unwrap()
            .replace(' ', ""),
        "7101FF0000"
    );
    assert_eq!(done["pending"].as_array().unwrap().len(), pendings as usize);
    assert!(
        total >= Duration::from_millis(chain_s * 1000 - 500)
            && total <= Duration::from_millis(chain_s * 1000 + 3000),
        "chain ended after {total:?}"
    );
    eprintln!(
        "DG-016: chain {chain_s} s, {pendings} x 0x78; uds_request {took:?}, polls {polls:?}, total {total:?}"
    );
}

/// DG-032: a recovery measured after an ECU reset (DG-030) is reported in
/// `doip_events` (kind `recovery`) and in `doip_status.lastRecovery`, the
/// same report in both (the DoIP page renders it: DoipPage.render.test).
#[test]
fn dg_032_recovery_report_in_events_and_status() {
    let sim = sim(json!({
        "listen": "127.0.0.1:0",
        "udp": false,
        "ecus": [{ "address": "0x1001", "name": "ECU_A",
                   "reset": { "downMs": 800, "tcp": "keep" },
                   "bootBusyMs": 500, "bootNrc": 34 }]
    }));
    let h = Headless::start("dg032", &[]);
    let mut c = h.client();
    let st = c.call(
        "doip_connect",
        json!({ "entity": sim.addr().to_string(), "targets": [{ "address": "0x1001" }], "reconnect": false }),
    );
    assert_eq!(st["state"], "active", "{st}");
    let reset = c.call("uds_request", json!({ "hex": "11 01" }));
    assert_eq!(reset["outcome"], "positive", "{reset}");
    let mut status = Value::Null;
    assert!(
        wait_until(Duration::from_secs(10), || {
            status = c.call("doip_status", json!({}));
            status["connections"][0]["lastRecovery"]["0x1001"].is_object()
        }),
        "no lastRecovery: {status}"
    );
    let report = &status["connections"][0]["lastRecovery"]["0x1001"];
    assert_eq!(report["outcome"], "recovered", "{report}");
    let total = report["resetToFirstPositiveMs"].as_f64().unwrap();
    assert!((1300.0..3000.0).contains(&total), "{total}");
    let events = c.call("doip_events", json!({ "kinds": ["recovery"] }));
    let evs = events["events"].as_array().unwrap();
    assert_eq!(evs.len(), 1, "{events}");
    assert_eq!(evs[0]["kind"], "recovery");
    assert_eq!(
        evs[0]["detail"]["resetToFirstPositiveMs"], report["resetToFirstPositiveMs"],
        "event {} vs status {report}",
        evs[0]
    );
    eprintln!("DG-032: recovered in {total} ms; event and status agree");
}

/// DG-058: event seqs keep rising across a disconnect and a new
/// `doip_connect` under the same name, so a client that pages `doip_events`
/// with the `nextSeq` it kept from the first connection (the DoIP page does,
/// VU-034) sees every request of the second one. They used to start again
/// at 1 and the first requests after the reconnect were skipped.
#[test]
fn dg_058_request_history_survives_disconnect_and_reconnect() {
    let sim = sim(json!({
        "listen": "127.0.0.1:0",
        "udp": false,
        "ecus": [{ "address": "0x1001", "name": "ECU_A", "rules": [] }]
    }));
    let h = Headless::start("dg058", &[]);
    let mut c = h.client();
    let connect = json!({ "entity": sim.addr().to_string(), "targets": [{ "address": "0x1001" }], "reconnect": false });
    let st = c.call("doip_connect", connect.clone());
    assert_eq!(st["state"], "active", "{st}");
    let mut cursor = 0;
    let mut seen: Vec<u64> = Vec::new();
    let mut sent: Vec<u64> = Vec::new();
    let pull = |c: &mut common::Rpc, cursor: &mut u64, seen: &mut Vec<u64>| {
        let page = c.call(
            "doip_events",
            json!({ "afterSeq": *cursor, "kinds": ["request"], "limit": 200 }),
        );
        for e in page["events"].as_array().unwrap() {
            seen.push(e["requestId"].as_u64().unwrap());
        }
        *cursor = page["nextSeq"].as_u64().unwrap();
    };
    for hex in ["22 F1 90", "22 F1 8C", "3E 00"] {
        let r = c.call("uds_request", json!({ "hex": hex }));
        assert_eq!(r["state"], "done", "{r}");
        sent.push(r["id"].as_u64().unwrap());
    }
    pull(&mut c, &mut cursor, &mut seen);
    let before = cursor;
    let st = c.call("doip_disconnect", json!({}));
    assert_ne!(st["state"], "active", "{st}");
    pull(&mut c, &mut cursor, &mut seen);
    let st = c.call("doip_connect", connect);
    assert_eq!(st["state"], "active", "{st}");
    // Two requests: fewer events than the first connection logged, the case
    // a restarted numbering hid entirely.
    for hex in ["22 F1 90", "10 01"] {
        let r = c.call("uds_request", json!({ "hex": hex }));
        assert_eq!(r["state"], "done", "{r}");
        sent.push(r["id"].as_u64().unwrap());
    }
    pull(&mut c, &mut cursor, &mut seen);
    let all = c.call("doip_events", json!({ "limit": 2000 }));
    let first = all["events"][0]["seq"].as_u64().unwrap();
    assert!(
        first > before,
        "new connection numbered from {first}, cursor was {before}"
    );
    assert_eq!(seen, sent, "history after the reconnect");
    eprintln!(
        "DG-058: cursor {before} before the reconnect, new log from seq {first}; requests {seen:?}"
    );
}

// ------------------------------------------------------------------ capture

fn doip_msg(ty: u16, body: &[u8]) -> Vec<u8> {
    let mut m = vec![0x02, 0xFD];
    m.extend_from_slice(&ty.to_be_bytes());
    m.extend_from_slice(&(body.len() as u32).to_be_bytes());
    m.extend_from_slice(body);
    m
}

fn read_msg(s: &mut TcpStream) -> (u16, Vec<u8>) {
    let mut h = [0u8; 8];
    s.read_exact(&mut h).unwrap();
    let len = u32::from_be_bytes([h[4], h[5], h[6], h[7]]) as usize;
    let mut b = vec![0u8; len];
    s.read_exact(&mut b).unwrap();
    (u16::from_be_bytes([h[2], h[3]]), b)
}

/// A second tester (0x0E81) scripted by hand: routing activation, then
/// `22 F1 90` to 0x1001, answered.
fn scripted_tester(entity: SocketAddr) {
    let mut s = TcpStream::connect(entity).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(&doip_msg(0x0005, &[0x0E, 0x81, 0x00, 0, 0, 0, 0]))
        .unwrap();
    let (ty, body) = read_msg(&mut s);
    assert_eq!((ty, body[4]), (0x0006, 0x10), "routing activation");
    s.write_all(&doip_msg(
        0x8001,
        &[0x0E, 0x81, 0x10, 0x01, 0x22, 0xF1, 0x90],
    ))
    .unwrap();
    loop {
        let (ty, body) = read_msg(&mut s);
        if ty == 0x8001 && body.get(4) == Some(&0x62) {
            break;
        }
    }
    std::thread::sleep(Duration::from_millis(200));
}

/// The comparable part of a console row: what was asked, of whom, how it
/// ended, after how long (capture time, so ring and file agree).
fn key(r: &Value) -> Value {
    json!([
        r["tester"],
        r["target"],
        r["sid"],
        r["requestHex"],
        r["outcome"],
        r["pendings"],
        r["responders"],
        r["latencyMs"],
        r["functional"]
    ])
}

/// DG-036, DG-050, DG-051, DG-053, DG-054: a live capture of `lo` while
/// RadEAU's tester (0x0E80) and a second scripted tester (0x0E81) talk to
/// doip-ecu-sim, recorded to a file. The console from the ring pairs every
/// request (positive, NRC, 3 x 0x78 then positive, functional with three
/// responders, suppressed, unanswered); the recording opened as a file, not
/// played, gives the same rows; filters, paging and `view` work over the port
/// and over radeau-mcp; `doip_status` reports the measured host/wire offset.
#[test]
fn dg_036_dg_050_dg_051_dg_053_live_lo_capture_with_two_testers() {
    // The console follows port 13400: a loopback address of our own, so a
    // sim on 127.0.0.1:13400 elsewhere on the machine is not in the way.
    let ip = format!(
        "127.0.{}.{}",
        100 + std::process::id() % 100,
        2 + std::process::id() % 200
    );
    let cfg = json!({
        "listen": format!("{ip}:13400"),
        "udp": false,
        "ecus": [
            { "address": "0x1001", "name": "ECU_A", "dids": { "F190": "5752414445415531" },
              "rules": [ { "match": "31 01 FF 00", "actions": [
                  { "pending": 3, "everyMs": 300 }, { "respond": "71 01 FF 00 00" } ] } ] },
            { "address": "0x1002", "name": "ECU_B",
              "rules": [ { "match": "22 01 00", "actions": [ {} ] } ] },
            { "address": "0x1003", "name": "ECU_C" }
        ]
    });
    let cfg: SimConfig = serde_json::from_value(cfg).unwrap();
    let sim = match Sim::start(cfg, false) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("SKIP: cannot listen on {ip}:13400 ({e})");
            return;
        }
    };
    let h = Headless::start("console", &[]);
    let mut c = h.client();
    let rec = h.dir.join("doip-two-testers.pcapng");
    c.call(
        "recording_start",
        json!({ "path": rec.display().to_string() }),
    );
    let started = c.raw(
        "capture_start",
        json!({ "source": { "kind": "live", "interfaceId": "lo", "filter": format!("host {ip}") } }),
    );
    if let Some(e) = started.get("error") {
        eprintln!("SKIP: no live capture on lo here: {e}");
        return;
    }
    std::thread::sleep(Duration::from_millis(500));

    let entity = format!("{ip}:13400");
    let st = c.call(
        "doip_connect",
        json!({ "entity": entity, "reconnect": false,
                "targets": [{ "address": "0x1001" }, { "address": "0x1002" }, { "address": "0x1003" }] }),
    );
    assert_eq!(st["state"], "active", "{st}");
    let req = |c: &mut common::Rpc, p: Value| c.call("uds_request", p);
    assert_eq!(
        req(&mut c, json!({ "hex": "22 F1 90", "target": "0x1001" }))["outcome"],
        "positive"
    );
    assert_eq!(
        req(&mut c, json!({ "hex": "22 DE AD", "target": "0x1001" }))["outcome"],
        "negative"
    );
    let chain = req(&mut c, json!({ "hex": "31 01 FF 00", "target": "0x1001" }));
    assert_eq!(
        (
            chain["outcome"].clone(),
            chain["pending"].as_array().unwrap().len()
        ),
        (json!("positive"), 3)
    );
    let func = req(
        &mut c,
        json!({ "hex": "3E 00", "addressing": "functional" }),
    );
    assert_eq!(func["responses"].as_array().unwrap().len(), 3, "{func}");
    let sup = req(&mut c, json!({ "hex": "3E 80", "target": "0x1001" }));
    assert_eq!(sup["outcome"], "noResponse", "{sup}");
    let silent = req(
        &mut c,
        json!({ "hex": "22 01 00", "target": "0x1002", "giveUpMs": 500 }),
    );
    assert_eq!(silent["outcome"], "timeout", "{silent}");
    scripted_tester(entity.parse().unwrap());
    // P2* (5 s without a database) passes in capture time; one more request
    // moves the capture clock past it.
    std::thread::sleep(Duration::from_millis(5300));
    assert_eq!(
        req(&mut c, json!({ "hex": "22 F1 90", "target": "0x1001" }))["outcome"],
        "positive"
    );

    // DG-036: host stamps vs wire stamps of the matched messages.
    let status = c.call("doip_status", json!({ "conn": "default" }));
    let clock = &status["captureClock"];
    assert_eq!(clock["hostStampsOnCaptureAxis"], true, "{clock}");
    let off = &clock["hostMinusWire"];
    assert!(off["n"].as_u64().unwrap() >= 10, "{clock}");
    for k in ["meanMs", "minMs", "maxMs"] {
        assert!(off[k].as_f64().unwrap().abs() < 20.0, "{k}: {clock}");
    }

    // DG-051 / DG-053: the ring, incrementally followed.
    let mut ring = Value::Null;
    assert!(
        wait_until(Duration::from_secs(5), || {
            ring = c.call(
                "doip_trace_history",
                json!({ "from": { "kind": "ring" }, "limit": 500 }),
            );
            ring["rows"].as_array().is_some_and(|r| r.len() >= 8)
        }),
        "{ring}"
    );
    let rows = ring["rows"].as_array().unwrap().clone();
    let by = |hex: &str, tester: u64| {
        rows.iter()
            .find(|r| r["requestHex"] == hex && r["tester"] == tester)
            .unwrap_or_else(|| panic!("no row {hex} from {tester:#x}: {rows:#?}"))
            .clone()
    };
    // DG-050: each pairing case.
    assert_eq!(by("22 F1 90", 0x0E80)["outcome"], "positive");
    assert_eq!(by("22 DE AD", 0x0E80)["outcome"], "negative");
    assert_eq!(by("22 DE AD", 0x0E80)["nrc"], 0x31);
    let ch = by("31 01 FF 00", 0x0E80);
    assert_eq!(
        (ch["outcome"].clone(), ch["pendings"].clone()),
        (json!("positive"), json!(3))
    );
    assert!(
        (850.0..1500.0).contains(&ch["latencyMs"].as_f64().unwrap()),
        "{ch}"
    );
    let f = by("3E 00", 0x0E80);
    assert_eq!(f["functional"], true);
    let mut responders: Vec<u64> = f["responders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap())
        .collect();
    responders.sort_unstable();
    assert_eq!(responders, [0x1001, 0x1002, 0x1003], "{f}");
    assert_eq!(by("3E 80", 0x0E80)["outcome"], "suppressed");
    assert_eq!(by("22 01 00", 0x0E80)["outcome"], "noResponse");
    // DG-051: traffic from any tester counts.
    assert_eq!(by("22 F1 90", 0x0E81)["outcome"], "positive");
    // DG-054: connection events are hidden by default, rows of their own on request.
    assert!(rows.iter().all(|r| r["kind"] == "request"));
    let with_events = c.call(
        "doip_trace_history",
        json!({ "from": { "kind": "ring" }, "events": true, "limit": 500 }),
    );
    let ev_kinds: Vec<String> = with_events["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["kind"] == "event")
        .flat_map(|r| {
            r["messages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["kind"].as_str().unwrap().to_string())
        })
        .collect();
    for k in [
        "tcpOpen",
        "routingActivationRequest",
        "routingActivationResponse",
    ] {
        assert!(ev_kinds.iter().any(|e| e == k), "{k} not in {ev_kinds:?}");
    }

    // The recording, opened as a file without playing it.
    c.call("recording_stop", json!({}));
    c.call("capture_stop", json!({}));
    let file = c.call(
        "doip_trace_history",
        json!({ "from": { "kind": "file", "path": rec.display().to_string() }, "wait": true, "limit": 500 }),
    );
    let ring_keys: Vec<Value> = rows.iter().map(key).collect();
    let file_keys: Vec<Value> = file["rows"].as_array().unwrap().iter().map(key).collect();
    assert_eq!(ring_keys, file_keys, "ring and file rows differ");

    // DG-053: filters, paging and `view`, on the file.
    let from = json!({ "kind": "file", "path": rec.display().to_string() });
    let q = |c: &mut common::Rpc, extra: Value| {
        let mut p = json!({ "from": from, "wait": true });
        p.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        c.call("doip_trace_history", p)
    };
    let n = |v: &Value| v["rows"].as_array().unwrap().len();
    assert_eq!(
        n(&q(&mut c, json!({ "ecu": "0x1002" }))),
        2,
        "the unanswered request and the functional one 0x1002 answered"
    );
    assert_eq!(n(&q(&mut c, json!({ "sid": "0x31" }))), 1);
    assert_eq!(n(&q(&mut c, json!({ "outcome": "negative" }))), 1);
    assert_eq!(n(&q(&mut c, json!({ "tester": "0x0E81" }))), 1);
    let p1 = q(&mut c, json!({ "limit": 3 }));
    assert_eq!((n(&p1), p1["more"].clone()), (3, json!(true)));
    let p2 = q(&mut c, json!({ "afterSeq": p1["nextSeq"], "limit": 500 }));
    assert_eq!(n(&p1) + n(&p2), file_keys.len());
    let viewed = q(
        &mut c,
        json!({ "view": { "jq": "[.rows[] | select(.outcome == \"positive\") | .requestHex]" } }),
    );
    assert_eq!(
        viewed["result"],
        json!(["22 F1 90", "31 01 FF 00", "3E 00", "22 F1 90", "22 F1 90"]),
        "{viewed}"
    );
    assert_eq!(viewed["view"]["outputs"], 1);

    // The same query over radeau-mcp.
    if let Some(bin) = mcp_binary() {
        let mut m = Mcp::start(&bin, h.port);
        let r = m
            .call(
                "doip_trace_history",
                json!({ "from": from, "wait": true, "tester": "0x0E81", "brief": true }),
            )
            .unwrap();
        assert_eq!(r["rows"][0]["requestHex"], "22 F1 90", "{r}");
    }
    eprintln!(
        "DG-036 hostMinusWire {off}; DG-051 {} rows from ring and file; counters {}",
        file_keys.len(),
        file["counters"]
    );
    drop(sim);
}
