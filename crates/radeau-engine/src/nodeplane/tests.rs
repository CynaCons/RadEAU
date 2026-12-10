//! AU-033..AU-035: the node plane's state machine, server, fan-out and list.

use super::*;
use crate::host::{EventSink, Paths};
use serde_json::value::RawValue;
use std::io::{BufRead, BufReader};

struct Collect(Mutex<Vec<(String, String)>>);
impl EventSink for Collect {
    fn emit(&self, event: &str, payload: &RawValue) {
        self.0
            .lock()
            .unwrap()
            .push((event.to_string(), payload.get().to_string()));
    }
}

fn engine() -> (Engine, Arc<Collect>) {
    let sink = Arc::new(Collect(Mutex::new(Vec::new())));
    let engine = Engine::new(Paths::default(), Some(sink.clone()));
    (engine, sink)
}

fn serve(app: &Engine) -> SocketAddr {
    start_with(app.clone(), NodePlaneConfig::loopback(0)).expect("bind node plane")
}

/// A test node speaking the wire protocol.
struct TestNode {
    reader: BufReader<TcpStream>,
    deframer: RecordDeframer,
}

#[derive(Debug)]
enum Got {
    Frame { port: u16, frame: Vec<u8> },
    Gap { dropped: u32 },
    Control(Value),
}

impl TestNode {
    fn connect(addr: SocketAddr) -> Self {
        let stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        Self {
            reader: BufReader::new(stream),
            deframer: RecordDeframer::new(),
        }
    }

    fn send_line(&mut self, value: &Value) {
        let mut text = value.to_string();
        text.push('\n');
        self.reader.get_mut().write_all(text.as_bytes()).unwrap();
    }

    fn line(&mut self) -> Value {
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or(Value::Null)
    }

    fn hello(addr: SocketAddr, id: &str) -> (Self, Value) {
        let mut node = Self::connect(addr);
        node.send_line(
            &json!({ "type": "hello", "version": 1, "node": id, "name": format!("Node {id}") }),
        );
        let welcome = node.line();
        (node, welcome)
    }

    fn control(&mut self, value: Value) {
        let mut record = Vec::new();
        encode_control_record(0, &value, &mut record);
        self.reader.get_mut().write_all(&record).unwrap();
    }

    fn subscribe(&mut self) -> Value {
        self.control(json!({ "type": "subscribe" }));
        match self.next() {
            Some(Got::Control(v)) => v,
            other => panic!("expected a state record, got {other:?}"),
        }
    }

    fn inject(&mut self, frame: &[u8]) {
        let mut record = Vec::new();
        encode_frame_record(0, 0, 0, frame, &mut record);
        self.reader.get_mut().write_all(&record).unwrap();
    }

    /// The next record, `None` on timeout or EOF.
    fn next(&mut self) -> Option<Got> {
        loop {
            match self.deframer.next_record() {
                Ok(Some(MonitorRecord::Gap { dropped_count, .. })) => {
                    return Some(Got::Gap {
                        dropped: dropped_count,
                    })
                }
                Ok(Some(MonitorRecord::Frame {
                    port_id,
                    direction,
                    frame,
                    ..
                })) => {
                    if port_id == CONTROL_PORT_ID && direction == CONTROL_DIRECTION {
                        return Some(Got::Control(serde_json::from_slice(&frame).unwrap()));
                    }
                    return Some(Got::Frame {
                        port: port_id,
                        frame,
                    });
                }
                Ok(None) => {}
                Err(e) => panic!("bad record from the core: {e}"),
            }
            let mut buf = [0u8; 8192];
            match self.reader.read(&mut buf) {
                Ok(0) | Err(_) => return None,
                Ok(n) => self.deframer.push(&buf[..n]),
            }
        }
    }

    fn set_timeout(&mut self, timeout: Duration) {
        self.reader
            .get_ref()
            .set_read_timeout(Some(timeout))
            .unwrap();
    }
}

/// An Ethernet frame whose payload names its sender and number.
fn frame(sender: &str, n: u32) -> Vec<u8> {
    let mut f = vec![0xff; 6];
    f.extend_from_slice(&[0x02, 0, 0, 0, 0, sender.as_bytes()[0]]);
    f.extend_from_slice(&[0x88, 0xb5]);
    f.extend_from_slice(format!("node-plane {sender} #{n:05}").as_bytes());
    f
}

fn sender_of(frame: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(frame.get(14..)?).ok()?;
    let rest = text.strip_prefix("node-plane ")?;
    rest.split(' ').next().map(str::to_string)
}

fn wait_for(mut cond: impl FnMut() -> bool, what: &str) {
    let until = Instant::now() + Duration::from_secs(8);
    while Instant::now() < until {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}");
}

#[test]
fn au_033_state_machine_covers_every_transition_and_rejection() {
    use NodeEvent as E;
    use NodeState as S;
    assert_eq!(next_state(S::Connected, &E::Hello), (S::Declared, None));
    assert_eq!(next_state(S::Declared, &E::Subscribe), (S::Active, None));
    assert_eq!(
        next_state(S::Active, &E::Bye),
        (S::Closed, Some("bye".into()))
    );
    assert_eq!(
        next_state(S::Declared, &E::Bye),
        (S::Closed, Some("bye".into()))
    );
    for state in [S::Connected, S::Declared, S::Active] {
        assert_eq!(
            next_state(state, &E::Eof),
            (S::Closed, Some("peer closed".into()))
        );
        let (s, reason) = next_state(state, &E::Violation("x".into()));
        assert_eq!(s, S::Rejected);
        assert_eq!(reason.as_deref(), Some("violation: x"));
    }
    let (s, reason) = next_state(S::Connected, &E::Timeout);
    assert_eq!(s, S::Rejected);
    assert_eq!(reason.as_deref(), Some("timeout: no hello within 5 s"));
    let (s, reason) = next_state(S::Declared, &E::Timeout);
    assert_eq!(s, S::Rejected);
    assert_eq!(reason.as_deref(), Some("timeout: no subscribe within 5 s"));
    // An idle ACTIVE node stays.
    assert_eq!(next_state(S::Active, &E::Timeout), (S::Active, None));
    let (s, reason) = next_state(
        S::Connected,
        &E::BadHello("protocol version 2, expected 1".into()),
    );
    assert_eq!(s, S::Rejected);
    assert_eq!(reason.as_deref(), Some("protocol version 2, expected 1"));
    // Out-of-order messages are violations.
    assert_eq!(next_state(S::Connected, &E::Subscribe).0, S::Rejected);
    assert_eq!(next_state(S::Connected, &E::Bye).0, S::Rejected);
    assert_eq!(next_state(S::Declared, &E::Hello).0, S::Rejected);
    assert_eq!(next_state(S::Active, &E::Subscribe).0, S::Rejected);
    // Terminal states stay.
    for state in [S::Closed, S::Rejected] {
        for event in [E::Hello, E::Subscribe, E::Bye, E::Eof, E::Timeout] {
            assert_eq!(next_state(state, &event), (state, None));
        }
    }
}

#[test]
fn au_033_a_node_is_welcomed_subscribes_and_is_closed_on_bye() {
    let (app, sink) = engine();
    let addr = serve(&app);
    let (mut node, welcome) = TestNode::hello(addr, "ecu-a");
    assert_eq!(welcome["type"], "welcome");
    assert_eq!(welcome["version"], 1);
    assert_eq!(welcome["node"], "ecu-a");
    assert_eq!(welcome["session"]["running"], false);
    assert_eq!(welcome["capabilities"]["maxNodes"], 16);
    assert_eq!(welcome["capabilities"]["queueFrames"], 4096);
    assert_eq!(welcome["capabilities"]["framing"], "ecu-netsim-monitor/1");
    let list = nodes_list(&app);
    assert_eq!(list.nodes[0].state, NodeState::Declared);
    assert_eq!(list.nodes[0].name, "Node ecu-a");
    assert_eq!(
        node.subscribe(),
        json!({ "type": "state", "state": "ACTIVE" })
    );
    assert_eq!(nodes_list(&app).active, 1);
    node.control(json!({ "type": "bye" }));
    match node.next() {
        Some(Got::Control(v)) => {
            assert_eq!(
                v,
                json!({ "type": "state", "state": "CLOSED", "reason": "bye" })
            )
        }
        other => panic!("{other:?}"),
    }
    assert!(node.next().is_none(), "closed after bye");
    wait_for(|| nodes_list(&app).attached == 0, "the node to close");
    wait_for(
        || {
            sink.0
                .lock()
                .unwrap()
                .iter()
                .any(|(e, p)| e == "nodes:state" && p.contains("\"state\":\"CLOSED\""))
        },
        "the CLOSED event",
    );
    let list = nodes_list(&app);
    assert_eq!(list.nodes[0].state, NodeState::Closed);
    assert_eq!(list.nodes[0].reason.as_deref(), Some("bye"));
    // Every transition went to the UI.
    let states: Vec<String> = sink
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|(e, _)| e == "nodes:state")
        .map(|(_, p)| p.clone())
        .collect();
    for state in ["CONNECTED", "DECLARED", "ACTIVE", "CLOSED"] {
        assert!(
            states
                .iter()
                .any(|p| p.contains(&format!("\"state\":\"{state}\""))),
            "no nodes:state with {state}"
        );
    }
}

#[test]
fn au_033_bad_hellos_are_rejected_with_a_reason() {
    let (app, _) = engine();
    let addr = serve(&app);
    let cases = [
        (
            json!({ "type": "hello", "version": 2, "node": "a" }),
            "protocol version 2, expected 1",
        ),
        (
            json!({ "type": "hello", "version": 1, "node": "bad id!" }),
            "node id",
        ),
        (json!({ "type": "subscribe" }), "expected hello"),
    ];
    for (hello, reason) in cases {
        let mut node = TestNode::connect(addr);
        node.send_line(&hello);
        let reply = node.line();
        assert_eq!(reply["type"], "rejected");
        assert!(
            reply["reason"].as_str().unwrap().contains(reason),
            "{reply}"
        );
    }
    // A duplicate id while the first is attached.
    let (_first, _) = TestNode::hello(addr, "dup");
    let (_, reply) = TestNode::hello(addr, "dup");
    assert_eq!(reply["type"], "rejected");
    assert!(reply["reason"]
        .as_str()
        .unwrap()
        .contains("already attached"));
    wait_for(
        || {
            nodes_list(&app)
                .nodes
                .iter()
                .filter(|n| n.state == NodeState::Rejected)
                .count()
                == 4
        },
        "four rejected nodes in the list",
    );
}

#[test]
fn au_033_silent_peers_are_rejected_after_5_s_in_connected_and_declared() {
    let (app, _) = engine();
    let addr = serve(&app);
    let started = Instant::now();
    let mut silent = TestNode::connect(addr);
    let (mut declared, _) = TestNode::hello(addr, "never-subscribes");
    let reply = silent.line();
    assert_eq!(reply["type"], "rejected");
    assert_eq!(reply["reason"], "timeout: no hello within 5 s");
    match declared.next() {
        Some(Got::Control(v)) => {
            assert_eq!(v["state"], "REJECTED");
            assert_eq!(v["reason"], "timeout: no subscribe within 5 s");
        }
        other => panic!("{other:?}"),
    }
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_secs(5) && waited < Duration::from_secs(7),
        "{waited:?}"
    );
    wait_for(|| nodes_list(&app).attached == 0, "both rejected");
}

#[test]
fn au_033_the_17th_node_is_refused() {
    let (app, _) = engine();
    let addr = serve(&app);
    let mut nodes = Vec::new();
    for n in 0..MAX_NODES {
        let (node, welcome) = TestNode::hello(addr, &format!("n{n}"));
        assert_eq!(welcome["type"], "welcome", "node {n}");
        nodes.push(node);
    }
    assert_eq!(nodes_list(&app).attached, 16);
    let mut extra = TestNode::connect(addr);
    let reply = extra.line();
    assert_eq!(reply["type"], "rejected");
    assert_eq!(reply["reason"], "node plane full (16 nodes attached)");
    assert!(extra.next().is_none(), "the 17th is closed");
    assert_eq!(nodes_list(&app).attached, 16);
    // A slot that frees up takes a new node.
    drop(nodes.pop());
    wait_for(|| nodes_list(&app).attached == 15, "a slot to free");
    let (_, welcome) = TestNode::hello(addr, "late");
    assert_eq!(welcome["type"], "welcome");
}

#[test]
fn au_034_injection_without_a_running_session_is_an_error_reply() {
    let (app, _) = engine();
    let addr = serve(&app);
    let (mut node, _) = TestNode::hello(addr, "lonely");
    // Before subscribe: an error, the node stays.
    node.inject(&frame("l", 0));
    match node.next() {
        Some(Got::Control(v)) => assert_eq!(v["error"], "subscribe before injecting frames"),
        other => panic!("{other:?}"),
    }
    node.subscribe();
    node.inject(&frame("l", 1));
    match node.next() {
        Some(Got::Control(v)) => {
            assert_eq!(v["type"], "error");
            assert!(
                v["error"]
                    .as_str()
                    .unwrap()
                    .starts_with("no running session"),
                "{v}"
            );
        }
        other => panic!("{other:?}"),
    }
    node.inject(&[0u8; 10]);
    match node.next() {
        Some(Got::Control(v)) => assert!(v["error"]
            .as_str()
            .unwrap()
            .contains("shorter than an Ethernet header")),
        other => panic!("{other:?}"),
    }
    let info = nodes_list(&app).nodes[0].clone();
    assert_eq!(info.state, NodeState::Active);
    assert_eq!(info.inject_errors, 3);
    assert_eq!(info.injected, 0);
}

#[test]
fn au_034_a_full_queue_counts_drops_while_another_node_keeps_receiving() {
    // A node that never reads: its queue (4,096) fills and the rest is
    // counted; the other node gets every frame, then a gap record tells the
    // slow one how many it lost.
    let hub = NodeHub::new();
    let mut receivers = Vec::new();
    for (serial, id) in [(1u32, "slow"), (2, "fast")] {
        let (tx, rx) = std::sync::mpsc::sync_channel(QUEUE_FRAMES);
        let peer: SocketAddr = "127.0.0.1:1".parse().unwrap();
        hub.next_serial
            .store(u64::from(serial) - 1, Ordering::Relaxed);
        assert_eq!(hub.register(peer).ok(), Some(serial));
        hub.with_entry(serial, |e| {
            e.info.id = id.into();
            e.tx = Some(tx);
        });
        hub.apply(serial, &NodeEvent::Hello);
        hub.apply(serial, &NodeEvent::Subscribe);
        receivers.push(rx);
    }
    let total = 5_000u32;
    let fast = receivers.pop().unwrap();
    let slow = receivers.pop().unwrap();
    let mut fast_got = 0;
    for n in 0..total {
        hub.fanout(u64::from(n) * 1000, 0, &frame("c", n), None);
        while fast.try_recv().is_ok() {
            fast_got += 1;
        }
    }
    let list = hub.list();
    let by = |id: &str| list.nodes.iter().find(|n| n.id == id).unwrap().clone();
    assert_eq!(fast_got, total);
    assert_eq!(by("fast").delivered, u64::from(total));
    assert_eq!(by("fast").dropped, 0);
    assert_eq!(by("slow").delivered, QUEUE_FRAMES as u64);
    assert_eq!(by("slow").dropped, u64::from(total) - QUEUE_FRAMES as u64);
    // The slow node catches up: the next frame comes after a gap record.
    let drained = slow.try_iter().count();
    assert_eq!(drained, QUEUE_FRAMES);
    hub.fanout(9_999_999, 0, &frame("c", total), None);
    let mut gap = RecordDeframer::new();
    gap.push(&slow.try_recv().unwrap());
    match gap.next_record().unwrap() {
        Some(MonitorRecord::Gap { dropped_count, .. }) => {
            assert_eq!(dropped_count, total - QUEUE_FRAMES as u32)
        }
        other => panic!("{other:?}"),
    }
}

/// Two nodes A and B exchange `count` frames each through a running session;
/// returns what each received, by sender.
fn exchange(app: &Engine, addr: SocketAddr, count: u32) -> (Vec<String>, Vec<String>) {
    let (mut a, welcome) = TestNode::hello(addr, "a");
    assert_eq!(welcome["session"]["running"], true);
    assert_eq!(welcome["session"]["inject"], true);
    let (mut b, _) = TestNode::hello(addr, "b");
    a.subscribe();
    b.subscribe();
    for n in 0..count {
        a.inject(&frame("a", n));
        b.inject(&frame("b", n));
    }
    let collect = |node: &mut TestNode, other: &str| {
        let mut got = Vec::new();
        node.set_timeout(Duration::from_secs(5));
        while got.iter().filter(|s| *s == other).count() < count as usize {
            match node.next() {
                Some(Got::Frame { frame, .. }) => {
                    if let Some(sender) = sender_of(&frame) {
                        got.push(sender);
                    }
                }
                Some(Got::Control(v)) => panic!("unexpected control {v}"),
                Some(Got::Gap { dropped }) => panic!("dropped {dropped}"),
                None => break,
            }
        }
        // Anything still in flight (an echo would come now).
        node.set_timeout(Duration::from_millis(300));
        while let Some(Got::Frame { frame, .. }) = node.next() {
            if let Some(sender) = sender_of(&frame) {
                got.push(sender);
            }
        }
        got
    };
    let at_a = collect(&mut a, "b");
    let at_b = collect(&mut b, "a");
    let list = nodes_list(app);
    for id in ["a", "b"] {
        let info = list.nodes.iter().find(|n| n.id == id).unwrap();
        assert_eq!(info.injected, u64::from(count), "{id} injected");
        assert_eq!(info.inject_errors, 0, "{id} inject errors");
        assert_eq!(info.dropped, 0, "{id} dropped");
    }
    (at_a, at_b)
}

fn assert_no_echo(at_a: &[String], at_b: &[String], count: usize) {
    assert_eq!(at_a.iter().filter(|s| *s == "b").count(), count);
    assert_eq!(at_b.iter().filter(|s| *s == "a").count(), count);
    assert_eq!(at_a.iter().filter(|s| *s == "a").count(), 0, "echo to a");
    assert_eq!(at_b.iter().filter(|s| *s == "b").count(), 0, "echo to b");
}

fn session_endpoints(sink: &Collect) -> String {
    sink.0
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|(e, _)| e == "capture:session")
        .map(|(_, p)| p.clone())
        .unwrap_or_default()
}

#[test]
fn au_034_au_035_two_nodes_exchange_frames_over_the_virtual_bus_with_zero_echo() {
    let _bus = crate::restbus::test_bus_lock();
    let (app, sink) = engine();
    let addr = serve(&app);
    let capture = app.state::<crate::capture::CaptureState>();
    crate::capture::start_session(
        capture.inner(),
        app.clone(),
        crate::channel::SourceSpec::Virtual,
    )
    .unwrap();
    wait_for(
        || nodes_list(&app).inject_channel.as_deref() == Some("virtual"),
        "the reader to offer the virtual bus",
    );
    let count = 200;
    let (at_a, at_b) = exchange(&app, addr, count);
    assert_no_echo(&at_a, &at_b, count as usize);
    // Every injected frame entered the pipeline, tagged with its node.
    wait_for(
        || capture.with_frame_ring(|ring| ring.len()).unwrap_or(0) >= 2 * count as usize,
        "the frames in the ring",
    );
    let endpoints = session_endpoints(&sink);
    assert!(endpoints.contains("\"name\":\"node:a\""), "{endpoints}");
    assert!(endpoints.contains("\"name\":\"node:b\""), "{endpoints}");
    crate::capture::stop_session(capture.inner()).unwrap();
    // Without a session, injection is refused again.
    wait_for(
        || nodes_list(&app).inject_channel.is_none(),
        "the session to end",
    );
}

/// A stand-in for ecu-netsim's monitor link: the handshake, then every
/// inject record comes back to every client as a port-7 monitor record.
fn fake_simulator() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
                stream
                    .write_all(b"{\"link\":\"ecu-netsim-monitor\",\"version\":1,\"scenario\":\"node-test\",\"ports\":[]}\n")
                    .unwrap();
                let mut deframer = RecordDeframer::new();
                let mut buf = [0u8; 8192];
                let mut t = 0u64;
                loop {
                    while let Ok(Some(MonitorRecord::Frame { frame, .. })) = deframer.next_record()
                    {
                        t += 1000;
                        let mut out = Vec::new();
                        encode_frame_record(t, 7, 0, &frame, &mut out);
                        if stream.write_all(&out).is_err() {
                            return;
                        }
                    }
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => deframer.push(&buf[..n]),
                    }
                }
            });
        }
    });
    addr
}

#[test]
fn au_034_au_035_two_nodes_exchange_frames_over_the_simulator_link_with_zero_echo() {
    let (app, sink) = engine();
    let addr = serve(&app);
    let sim = fake_simulator();
    let capture = app.state::<crate::capture::CaptureState>();
    crate::capture::start_session(
        capture.inner(),
        app.clone(),
        crate::channel::SourceSpec::Sim {
            addr: sim.to_string(),
        },
    )
    .unwrap();
    wait_for(
        || {
            sink.0
                .lock()
                .unwrap()
                .iter()
                .any(|(e, p)| e == "capture:link" && p.contains("connected"))
        },
        "the simulator link",
    );
    let count = 200;
    let (at_a, at_b) = exchange(&app, addr, count);
    assert_no_echo(&at_a, &at_b, count as usize);
    assert_eq!(nodes_list(&app).inject_channel.as_deref(), Some("sim"));
    let endpoints = session_endpoints(&sink);
    assert!(endpoints.contains("\"name\":\"node:a\""), "{endpoints}");
    assert!(endpoints.contains("\"name\":\"node:b\""), "{endpoints}");
    crate::capture::stop_session(capture.inner()).unwrap();
}

#[test]
fn au_034_frames_from_the_channel_reach_every_node_and_a_live_capture_refuses_injection() {
    // The reader's fan-out without an origin reaches all ACTIVE nodes; a
    // session whose channel cannot transmit refuses node frames.
    let (app, _) = engine();
    let addr = serve(&app);
    let (mut a, _) = TestNode::hello(addr, "a");
    a.subscribe();
    let hub = app.state::<NodePlaneState>().hub();
    hub.set_session(99, "live", None);
    hub.fanout(5, 1, &frame("c", 1), None);
    match a.next() {
        Some(Got::Frame { port, frame: f }) => {
            assert_eq!(port, 0);
            assert_eq!(f, frame("c", 1));
        }
        other => panic!("{other:?}"),
    }
    a.inject(&frame("a", 0));
    match a.next() {
        Some(Got::Control(v)) => assert_eq!(
            v["error"],
            "the live channel cannot carry node frames (virtual bus or simulator link only)"
        ),
        other => panic!("{other:?}"),
    }
    hub.end_session(99);
}

#[test]
fn au_035_nodes_list_over_json_rpc_while_a_node_is_attached() {
    let (app, _) = engine();
    let addr = serve(&app);
    let (mut node, _) = TestNode::hello(addr, "rpc-node");
    node.subscribe();
    let list = crate::automation::call(&app, "nodes_list", None).unwrap();
    assert_eq!(list["attached"], 1);
    assert_eq!(list["active"], 1);
    assert_eq!(list["max"], 16);
    assert_eq!(list["queueFrames"], 4096);
    assert_eq!(list["port"], addr.port());
    assert_eq!(list["nodes"][0]["id"], "rpc-node");
    assert_eq!(list["nodes"][0]["name"], "Node rpc-node");
    assert_eq!(list["nodes"][0]["state"], "ACTIVE");
    assert!(list["nodes"][0]["peer"]
        .as_str()
        .unwrap()
        .starts_with("127.0.0.1:"));
    let err = crate::automation::call(&app, "nodes_list", Some(json!({ "x": 1 }))).unwrap_err();
    assert_eq!(err.0, -32602);
}

#[test]
fn au_034_a_frame_that_was_not_sent_is_not_taken_for_the_node() {
    // A refused injection leaves no signature behind: the same bytes from
    // the channel within the window are nobody's and reach every node.
    let hub = NodeHub::new();
    hub.set_session(7, "sim", Some(Injector::Sim(Arc::default())));
    let f = frame("a", 1);
    assert_eq!(hub.inject(1, &f).unwrap_err(), "the simulator link is down");
    assert_eq!(hub.take_origin(&f), None);
    hub.end_session(7);
}
