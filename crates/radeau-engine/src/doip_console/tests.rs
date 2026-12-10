//! DG-049, DG-050, DG-051, DG-053, DG-054 unit tests: synthetic DoIP
//! conversations on the wire, split, coalesced, retransmitted, reordered and
//! cut, then paired.

use super::core::{Console, Outcome, Row, DEFAULT_P2_STAR_NS};
use super::*;
use radeau_proto::ethernet::EthernetFrame;
use radeau_proto::ipv4::Ipv4Packet;
use radeau_proto::tcp::TcpSegment;
use radeau_proto::udp::UdpDatagram;

const TESTER: [u8; 4] = [10, 0, 0, 1];
const ENTITY: [u8; 4] = [10, 0, 0, 2];
const TPORT: u16 = 50_000;
const ACK: u16 = 0x010;
const PSH: u16 = 0x008;
const SYN: u16 = 0x002;
const FIN: u16 = 0x001;
const MS: u64 = 1_000_000;

fn tcp_frame(to_entity: bool, seq: u32, flags: u16, payload: &[u8]) -> Vec<u8> {
    tcp_frame_ack(to_entity, seq, 1, flags, payload)
}

fn tcp_frame_ack(to_entity: bool, seq: u32, ack: u32, flags: u16, payload: &[u8]) -> Vec<u8> {
    let (sip, dip, sp, dp) = if to_entity {
        (TESTER, ENTITY, TPORT, 13_400)
    } else {
        (ENTITY, TESTER, 13_400, TPORT)
    };
    let mut seg = Vec::new();
    TcpSegment::build(sp, dp, seq, ack, flags, 65_535, payload, &mut seg);
    let mut ip = Vec::new();
    Ipv4Packet::build(sip, dip, 6, 1, 64, 0, &seg, &mut ip);
    let mut eth = Vec::new();
    EthernetFrame::build([2; 6], [4; 6], 0x0800, &ip, &mut eth);
    eth
}

fn udp_frame(to_entity: bool, payload: &[u8]) -> Vec<u8> {
    let (sip, dip, sp, dp) = if to_entity {
        (TESTER, ENTITY, TPORT, 13_400)
    } else {
        (ENTITY, TESTER, 13_400, TPORT)
    };
    let mut udp = Vec::new();
    UdpDatagram::build(sip, dip, sp, dp, payload, &mut udp);
    let mut ip = Vec::new();
    Ipv4Packet::build(sip, dip, 17, 1, 64, 0, &udp, &mut ip);
    let mut eth = Vec::new();
    EthernetFrame::build([2; 6], [4; 6], 0x0800, &ip, &mut eth);
    eth
}

fn doip(ty: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    radeau_proto::doip::build_message(0x02, ty, body, &mut out);
    out
}

fn diag(sa: u16, ta: u16, uds: &[u8]) -> Vec<u8> {
    let mut b = sa.to_be_bytes().to_vec();
    b.extend_from_slice(&ta.to_be_bytes());
    b.extend_from_slice(uds);
    doip(0x8001, &b)
}

fn diag_ack(sa: u16, ta: u16) -> Vec<u8> {
    let mut b = sa.to_be_bytes().to_vec();
    b.extend_from_slice(&ta.to_be_bytes());
    b.push(0);
    doip(0x8002, &b)
}

/// A conversation on one TCP connection, with sequence numbers kept.
struct Wire {
    console: Console,
    idx: u64,
    seq: [u32; 2],
}

impl Wire {
    fn new() -> Self {
        let mut w = Self {
            console: Console::default(),
            idx: 0,
            seq: [1000, 9000],
        };
        w.raw(0, tcp_frame(true, 999, SYN, &[]));
        w.raw(0, tcp_frame(false, 8999, SYN | ACK, &[]));
        w
    }

    fn raw(&mut self, t_ms: u64, frame: Vec<u8>) {
        self.console.push_frame(self.idx, t_ms * MS, &frame);
        self.idx += 1;
    }

    /// Sends `bytes` as one segment from the tester (true) or the entity.
    fn send(&mut self, t_ms: u64, to_entity: bool, bytes: &[u8]) -> u32 {
        let d = usize::from(!to_entity);
        let seq = self.seq[d];
        self.seq[d] = seq.wrapping_add(bytes.len() as u32);
        self.raw(t_ms, tcp_frame(to_entity, seq, ACK | PSH, bytes));
        seq
    }

    fn rows(&self) -> Vec<&Row> {
        self.console
            .rows()
            .iter()
            .filter(|r| r.kind == "request")
            .collect()
    }
}

#[test]
fn dg_049_split_and_coalesced_messages() {
    let mut w = Wire::new();
    // Request split over three segments, the header itself cut in two.
    let req = diag(0x0e80, 0x1001, &[0x22, 0xf1, 0x90]);
    w.send(1, true, &req[..5]);
    w.send(1, true, &req[5..9]);
    w.send(1, true, &req[9..]);
    // ACK and the positive response in one segment.
    let mut both = diag_ack(0x1001, 0x0e80);
    let mut vin = vec![0x62, 0xf1, 0x90];
    vin.extend_from_slice(b"WVWZZZ1KZ6W000001");
    both.extend_from_slice(&diag(0x1001, 0x0e80, &vin));
    w.send(13, false, &both);
    let rows = w.rows();
    assert_eq!(rows.len(), 1);
    let r = rows[0];
    assert_eq!(r.outcome, Some(Outcome::Positive));
    assert_eq!(r.tester, Some(0x0e80));
    assert_eq!(r.target, Some(0x1001));
    assert_eq!(r.request_hex, "22 F1 90");
    assert_eq!(r.latency_ms, Some(12.0));
    let kinds: Vec<_> = r.messages.iter().map(|m| m.kind).collect();
    assert_eq!(kinds, ["request", "ack", "positive"]);
    // The request completes in the frame that carried its last byte.
    assert_eq!(r.messages[0].frame_idx, 4);
    assert_eq!(w.console.counters.stream.messages, 3);
    assert_eq!(w.console.counters.stream.gaps, 0);
}

#[test]
fn dg_049_retransmission_and_reordering() {
    let mut w = Wire::new();
    let req = diag(0x0e80, 0x1001, &[0x10, 0x03]);
    let seq = w.send(1, true, &req);
    // Retransmitted whole: no second request.
    w.raw(2, tcp_frame(true, seq, ACK | PSH, &req));
    assert_eq!(w.rows().len(), 1);
    assert!(w.console.counters.stream.retransmitted_bytes >= req.len() as u64);
    // Response sent in two segments that arrive out of order.
    let resp = diag(0x1001, 0x0e80, &[0x50, 0x03, 0x00, 0x32, 0x01, 0xf4]);
    let s0 = w.seq[1];
    w.seq[1] = s0 + resp.len() as u32;
    w.raw(5, tcp_frame(false, s0 + 6, ACK | PSH, &resp[6..]));
    assert_eq!(w.rows()[0].outcome, Some(Outcome::Pending));
    w.raw(6, tcp_frame(false, s0, ACK | PSH, &resp[..6]));
    let r = w.rows()[0];
    assert_eq!(r.outcome, Some(Outcome::Positive));
    assert_eq!(r.latency_ms, Some(5.0));
    assert!(!r.open);
}

#[test]
fn dg_049_cut_frame_hole_resynchronises() {
    let mut w = Wire::new();
    // A capture cut to 60 bytes: the IP length claims more than is kept.
    let body: Vec<u8> = [0x2e, 0xf1, 0x90].into_iter().chain([0xaa; 200]).collect();
    let big = diag(0x0e80, 0x1001, &body);
    let mut frame = tcp_frame(true, w.seq[0], ACK | PSH, &big);
    w.seq[0] += big.len() as u32;
    frame.truncate(60);
    w.raw(1, frame);
    assert_eq!(w.console.counters.stream.gaps, 1);
    assert!(w.rows().is_empty());
    // The next request parses after the hole.
    w.send(2, true, &diag(0x0e80, 0x1001, &[0x3e, 0x00]));
    w.send(3, false, &diag(0x1001, 0x0e80, &[0x7e, 0x00]));
    let rows = w.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sid, Some(0x3e));
    assert_eq!(rows[0].outcome, Some(Outcome::Positive));
}

/// CP-042 (DG-049): a live capture on loopback lost the tester's first request; every
/// later request of that connection waited behind the hole and the console
/// showed none of them.
#[test]
fn cp_042_segment_lost_by_the_capture_is_skipped_once_the_peer_acks_past_it() {
    let mut w = Wire::new();
    // Request 1 went out on the wire but the capture lost it.
    let lost = diag(0x0e80, 0x1001, &[0x22, 0xf1, 0x90]);
    w.seq[0] += lost.len() as u32;
    // The entity answered it (captured), acknowledging only up to the hole.
    let a = w.seq[1];
    let mut ans = diag_ack(0x1001, 0x0e80);
    ans.extend_from_slice(&diag(0x1001, 0x0e80, &[0x62, 0xf1, 0x90, 0x41]));
    w.seq[1] += ans.len() as u32;
    w.raw(2, tcp_frame_ack(false, a, 1000, ACK | PSH, &ans));
    // Request 2 is captured, but sits behind the hole.
    let req2 = diag(0x0e80, 0x1001, &[0x10, 0x03]);
    let r2 = w.seq[0];
    w.seq[0] += req2.len() as u32;
    w.raw(3, tcp_frame_ack(true, r2, w.seq[1], ACK | PSH, &req2));
    assert!(w.rows().is_empty());
    // The entity's answer acknowledges past the hole: request 2 comes out first.
    let b = w.seq[1];
    let mut resp = diag_ack(0x1001, 0x0e80);
    resp.extend_from_slice(&diag(0x1001, 0x0e80, &[0x50, 0x03, 0x00, 0x32, 0x01, 0xf4]));
    w.seq[1] += resp.len() as u32;
    w.raw(4, tcp_frame_ack(false, b, w.seq[0], ACK | PSH, &resp));
    let rows = w.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sid, Some(0x10));
    assert_eq!(rows[0].outcome, Some(Outcome::Positive));
    assert_eq!(rows[0].latency_ms, Some(1.0));
    assert_eq!(w.console.counters.stream.gaps, 1);
}

#[test]
fn cp_042_held_messages_come_out_when_the_connection_closes() {
    let mut w = Wire::new();
    w.seq[0] += 15; // lost by the capture
    let req = diag(0x0e80, 0x1001, &[0x3e, 0x00]);
    let r = w.seq[0];
    w.seq[0] += req.len() as u32;
    // Acknowledgements that prove nothing (ack field below the hole).
    w.raw(1, tcp_frame(true, r, ACK | PSH, &req));
    assert!(w.rows().is_empty());
    let f = w.seq[0];
    w.raw(2, tcp_frame(true, f, ACK | FIN, &[]));
    let rows = w.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sid, Some(0x3e));
}

#[test]
fn dg_049_mid_stream_join_finds_the_next_header() {
    let mut c = Console::default();
    let req = diag(0x0e80, 0x1001, &[0x22, 0xf1, 0x90]);
    // No SYN seen; the first segment starts inside an earlier message.
    let mut junk = vec![0x55, 0x66, 0x77];
    junk.extend_from_slice(&req);
    c.push_frame(0, 0, &tcp_frame(true, 5000, ACK | PSH, &junk));
    c.push_frame(
        1,
        MS,
        &tcp_frame(
            false,
            7000,
            ACK | PSH,
            &diag(0x1001, 0x0e80, &[0x62, 0xf1, 0x90, 1]),
        ),
    );
    let rows: Vec<_> = c.rows().iter().filter(|r| r.kind == "request").collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].outcome, Some(Outcome::Positive));
}

#[test]
fn dg_049_random_bytes_never_panic() {
    let mut c = Console::default();
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    for i in 0..3000u64 {
        let mut payload = Vec::new();
        let n = (x % 300) as usize;
        for _ in 0..n {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            payload.push(x as u8);
        }
        // Sometimes a valid header with a random body length.
        if i % 7 == 0 && payload.len() > 8 {
            payload[0] = 0x02;
            payload[1] = 0xfd;
            payload[2] = 0x80;
            payload[3] = 0x01;
        }
        let seq = (x >> 20) as u32;
        let to = i % 2 == 0;
        let mut f = tcp_frame(
            to,
            seq,
            ACK | PSH | if i % 50 == 0 { FIN } else { 0 },
            &payload,
        );
        if i % 11 == 0 {
            f.truncate((x % 80) as usize);
        }
        c.push_frame(i, i * MS, &f);
        let mut g = udp_frame(to, &payload);
        g.truncate(g.len() - (i as usize % 5));
        c.push_frame(i, i * MS, &g);
    }
    c.finish();
}

#[test]
fn dg_050_response_pending_chain_then_positive() {
    let mut w = Wire::new();
    w.send(0, true, &diag(0x0e80, 0x1001, &[0x31, 0x01, 0xff, 0x00]));
    w.send(1, false, &diag_ack(0x1001, 0x0e80));
    for t in [40, 2040, 4040] {
        w.send(t, false, &diag(0x1001, 0x0e80, &[0x7f, 0x31, 0x78]));
    }
    w.send(
        5000,
        false,
        &diag(0x1001, 0x0e80, &[0x71, 0x01, 0xff, 0x00]),
    );
    let r = w.rows()[0];
    assert_eq!(r.pendings, 3);
    assert_eq!(r.outcome, Some(Outcome::Positive));
    assert_eq!(r.latency_ms, Some(5000.0));
    assert_eq!(r.messages.len(), 6);
}

#[test]
fn dg_050_negative_nack_and_unanswered() {
    let mut w = Wire::new();
    w.send(0, true, &diag(0x0e80, 0x1001, &[0x27, 0x01]));
    w.send(3, false, &diag(0x1001, 0x0e80, &[0x7f, 0x27, 0x33]));
    // A NACK (unknown target address).
    w.send(10, true, &diag(0x0e80, 0x2002, &[0x22, 0x01, 0x00]));
    let mut nack = 0x2002u16.to_be_bytes().to_vec();
    nack.extend_from_slice(&0x0e80u16.to_be_bytes());
    nack.push(0x03);
    w.send(11, false, &doip(0x8003, &nack));
    // Never answered.
    w.send(20, true, &diag(0x0e80, 0x1001, &[0x22, 0xf1, 0x86]));
    w.console.advance(20 * MS + DEFAULT_P2_STAR_NS - 1);
    assert_eq!(w.rows()[2].outcome, Some(Outcome::Pending));
    w.console.advance(20 * MS + DEFAULT_P2_STAR_NS + 1);
    let rows = w.rows();
    assert_eq!(rows[0].outcome, Some(Outcome::Negative));
    assert_eq!(rows[0].nrc, Some(0x33));
    assert_eq!(rows[1].outcome, Some(Outcome::Nack));
    assert_eq!(rows[1].nrc, Some(0x03));
    assert_eq!(rows[2].outcome, Some(Outcome::NoResponse));
    assert!(rows.iter().all(|r| !r.open));
}

#[test]
fn dg_050_database_p2_star_shortens_the_wait() {
    let mut w = Wire::new();
    w.console
        .set_p2_star(Box::new(|a| (a == 0x1001).then_some(100 * MS)));
    w.send(0, true, &diag(0x0e80, 0x1001, &[0x22, 0xf1, 0x86]));
    w.console.advance(101 * MS);
    assert_eq!(w.rows()[0].outcome, Some(Outcome::NoResponse));
}

#[test]
fn dg_050_functional_request_collects_every_responder() {
    let mut w = Wire::new();
    w.send(0, true, &diag(0x0e80, 0xe400, &[0x22, 0xf1, 0x90]));
    w.send(1, false, &diag_ack(0xe400, 0x0e80));
    for (t, ecu) in [(5, 0x1001u16), (7, 0x1002), (9, 0x1003)] {
        w.send(t, false, &diag(ecu, 0x0e80, &[0x62, 0xf1, 0x90, 0x41]));
    }
    {
        let r = w.rows()[0];
        assert!(r.functional);
        assert_eq!(r.responders, [0x1001, 0x1002, 0x1003]);
        assert_eq!(r.outcome, Some(Outcome::Positive));
        assert!(r.open, "a functional request waits for more ECUs");
        assert_eq!(r.latency_ms, Some(5.0));
    }
    w.console.finish();
    let r = w.rows()[0];
    assert!(!r.open);
    assert_eq!(r.outcome, Some(Outcome::Positive));
}

#[test]
fn dg_050_suppressed_and_superseded() {
    let mut w = Wire::new();
    w.send(0, true, &diag(0x0e80, 0x1001, &[0x3e, 0x80]));
    w.send(1, true, &diag(0x0e80, 0x1001, &[0x22, 0xf1, 0x90]));
    w.send(2, true, &diag(0x0e80, 0x1001, &[0x22, 0xf1, 0x91]));
    w.send(3, false, &diag(0x1001, 0x0e80, &[0x62, 0xf1, 0x91, 0x00]));
    w.console.finish();
    let rows = w.rows();
    assert_eq!(rows[0].outcome, Some(Outcome::Suppressed));
    assert_eq!(rows[1].outcome, Some(Outcome::Superseded));
    assert_eq!(rows[2].outcome, Some(Outcome::Positive));
}

#[test]
fn dg_054_connection_events_are_rows_of_their_own() {
    let mut w = Wire::new();
    let mut ra = 0x0e80u16.to_be_bytes().to_vec();
    ra.extend_from_slice(&[0, 0, 0, 0, 0]);
    w.send(0, true, &doip(0x0005, &ra));
    let mut rr = 0x0e80u16.to_be_bytes().to_vec();
    rr.extend_from_slice(&0x1001u16.to_be_bytes());
    rr.extend_from_slice(&[0x10, 0, 0, 0, 0]);
    w.send(1, false, &doip(0x0006, &rr));
    w.raw(2, tcp_frame(true, w.seq[0], ACK | FIN, &[]));
    let kinds: Vec<_> = w
        .console
        .rows()
        .iter()
        .map(|r| (r.kind, r.messages[0].kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("event", "tcpOpen"),
            ("event", "routingActivationRequest"),
            ("event", "routingActivationResponse"),
            ("event", "tcpClose"),
        ]
    );
    let text = w.console.rows()[2].event.clone().unwrap();
    assert!(text.contains("0x10"), "{text}");
    // UDP vehicle identification is an event too.
    w.raw(3, udp_frame(true, &doip(0x0001, &[])));
    assert_eq!(w.console.rows().back().unwrap().transport, "udp");
}

// ------------------------------------------------------------------ query

fn conversation_pcap(name: &str) -> std::path::PathBuf {
    let mut frames = Vec::new();
    let mut seq = [1000u32, 9000];
    let mut push = |t: u64, to: bool, bytes: Vec<u8>, frames: &mut Vec<(u64, Vec<u8>)>| {
        let d = usize::from(!to);
        frames.push((t, tcp_frame(to, seq[d], ACK | PSH, &bytes)));
        seq[d] += bytes.len() as u32;
    };
    frames.push((0, tcp_frame(true, 999, SYN, &[])));
    frames.push((0, tcp_frame(false, 8999, SYN | ACK, &[])));
    push(
        10 * MS,
        true,
        diag(0x0e80, 0x1001, &[0x22, 0xf1, 0x90]),
        &mut frames,
    );
    push(
        15 * MS,
        false,
        diag(0x1001, 0x0e80, &[0x62, 0xf1, 0x90, 0x41]),
        &mut frames,
    );
    push(
        20 * MS,
        true,
        diag(0x0e80, 0x1001, &[0x27, 0x01]),
        &mut frames,
    );
    push(
        22 * MS,
        false,
        diag(0x1001, 0x0e80, &[0x7f, 0x27, 0x35]),
        &mut frames,
    );
    // Another tester on the same entity (a second address on the link).
    push(
        30 * MS,
        true,
        diag(0x0e81, 0x1001, &[0x19, 0x02, 0xff]),
        &mut frames,
    );
    let path = std::env::temp_dir().join(format!(
        "radeau-doip-console-{name}-{}.pcapng",
        std::process::id()
    ));
    let mut w = radeau_pcap::PcapngWriter::new(Vec::new()).unwrap();
    for (t, f) in frames {
        w.write_record(1_700_000_000_000_000_000 + t, radeau_pcap::DIR_RX, &f)
            .unwrap();
    }
    std::fs::write(&path, w.into_inner()).unwrap();
    path
}

#[test]
fn dg_051_dg_053_file_read_whole_with_filters() {
    let path = conversation_pcap("file");
    let state = DoipConsoleState::default();
    let capture = CaptureState::default();
    let diagdb = DiagDbState::default();
    let p = path.to_string_lossy().to_string();
    let all = state
        .history(
            json!({"from": {"kind": "file", "path": p}, "wait": true}),
            &capture,
            &diagdb,
            None,
        )
        .unwrap();
    assert_eq!(all["progress"]["done"], true);
    assert_eq!(all["progress"]["frames"], 7);
    let rows = all["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{all}");
    assert_eq!(rows[0]["service"], "ReadDataByIdentifier");
    assert_eq!(rows[0]["epochNs"], 1_700_000_000_000_000_000u64 + 10 * MS);
    assert_eq!(rows[1]["nrcName"], "invalidKey");
    // The file ended before the second tester's request was answered.
    assert_eq!(rows[2]["outcome"], "noResponse");
    assert_eq!(rows[2]["tester"], 0x0e81);
    // Filters: by outcome, by SID as hex text, by words, events on.
    let neg = state
        .history(
            json!({"from": {"kind": "file", "path": p}, "outcome": "negative"}),
            &capture,
            &diagdb,
            None,
        )
        .unwrap();
    assert_eq!(neg["rows"].as_array().unwrap().len(), 1);
    let sid = state
        .history(
            json!({"from": {"kind": "file", "path": p}, "sid": "0x19", "brief": true}),
            &capture,
            &diagdb,
            None,
        )
        .unwrap();
    assert_eq!(sid["rows"][0]["sid"], 0x19);
    assert!(sid["rows"][0].get("messages").is_none());
    let text = state
        .history(
            json!({"from": {"kind": "file", "path": p}, "text": "security"}),
            &capture,
            &diagdb,
            None,
        )
        .unwrap();
    assert_eq!(text["rows"].as_array().unwrap().len(), 1);
    let ev = state
        .history(
            json!({"from": {"kind": "file", "path": p}, "events": true, "limit": 2}),
            &capture,
            &diagdb,
            None,
        )
        .unwrap();
    assert_eq!(ev["rows"].as_array().unwrap().len(), 2);
    assert_eq!(ev["matched"], 4);
    assert_eq!(ev["more"], true);
    let next = ev["nextSeq"].as_u64().unwrap();
    let rest = state
        .history(
            json!({"from": {"kind": "file", "path": p}, "events": true, "afterSeq": next}),
            &capture,
            &diagdb,
            None,
        )
        .unwrap();
    assert_eq!(rest["rows"].as_array().unwrap().len(), 2);
    // The Signals view's recording is the default source.
    let auto = state
        .history(Value::Null, &capture, &diagdb, Some(p.clone()))
        .unwrap();
    assert_eq!(auto["source"]["kind"], "file");
    let bad = state.history(json!({"outcome": "maybe"}), &capture, &diagdb, None);
    assert!(bad.unwrap_err().starts_with("invalid params"));
    let _ = std::fs::remove_file(path);
}

#[test]
fn dg_051_ring_follower_keeps_rows_after_the_ring_moves_on() {
    let state = DoipConsoleState::default();
    let capture = CaptureState::default();
    let diagdb = DiagDbState::default();
    let mut seq = [1000u32, 9000];
    let mut idx = 0u64;
    let mut push = |t_ms: u64, to: bool, bytes: Vec<u8>| {
        let d = usize::from(!to);
        let wire = tcp_frame(to, seq[d], ACK | PSH, &bytes);
        seq[d] += bytes.len() as u32;
        let t_s = t_ms as f64 / 1000.0;
        let frame = crate::classify::classify_captured(
            &wire,
            wire.len() as u32,
            idx,
            t_s,
            0,
            &mut crate::endpoints::EndpointTable::default(),
        );
        capture.retain_frame_for_test(frame, wire);
        idx += 1;
    };
    push(0, true, diag(0x0e80, 0x1001, &[0x22, 0xf1, 0x90]));
    push(3, false, diag(0x1001, 0x0e80, &[0x62, 0xf1, 0x90, 0x41]));
    let first = state
        .history(json!({"from": {"kind": "ring"}}), &capture, &diagdb, None)
        .unwrap();
    assert_eq!(first["rows"].as_array().unwrap().len(), 1, "{first}");
    let rev = first["rev"].as_u64().unwrap();
    // The ring is emptied (AU-023) and traffic goes on: rows stay.
    capture.clear_trace().unwrap();
    push(10, true, diag(0x0e80, 0x1001, &[0x10, 0x03]));
    let changed = state
        .history(
            json!({"from": {"kind": "ring"}, "changedSince": rev}),
            &capture,
            &diagdb,
            None,
        )
        .unwrap();
    let rows = changed["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["sid"], 0x10);
    let all = state.history(json!({}), &capture, &diagdb, None).unwrap();
    assert_eq!(all["total"], 2);
}

#[test]
fn dg_051_cp_040_gzip_and_cooked_wireshark_files_give_the_same_rows() {
    // A Wireshark "any" capture (SLL2), plain and gzipped, lists the same
    // DoIP events as the Ethernet original, frames counted from 0.
    let dir = format!(
        "{}/../../fixtures/pcap/wireshark",
        env!("CARGO_MANIFEST_DIR")
    );
    let capture = CaptureState::default();
    let diagdb = DiagDbState::default();
    let read = |name: &str| {
        let state = DoipConsoleState::default();
        let v = state
            .history(
                json!({"from": {"kind": "file", "path": format!("{dir}/{name}")}, "wait": true, "events": true}),
                &capture,
                &diagdb,
                None,
            )
            .unwrap();
        assert_eq!(
            v["progress"]["error"],
            serde_json::Value::Null,
            "{name}: {v}"
        );
        assert_eq!(
            v["progress"]["bytes"], v["progress"]["totalBytes"],
            "{name}"
        );
        let frames: Vec<_> = v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["messages"][0]["frameIdx"].clone(), r["epochNs"].clone()))
            .collect();
        (v["progress"]["frames"].clone(), frames)
    };
    let eth = read("eth-veth.pcapng");
    assert_eq!(eth.0, 487);
    assert!(!eth.1.is_empty());
    assert_eq!(eth.1[0].0, 0);
    assert_eq!(read("any-sll2.pcapng"), eth);
    assert_eq!(read("any-sll2.pcapng.gz"), eth);
}
