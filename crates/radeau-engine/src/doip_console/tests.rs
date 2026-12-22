//! DG-049, DG-050, DG-051, DG-053, DG-054 unit tests: synthetic DoIP
//! conversations on the wire, split, coalesced, retransmitted, reordered and
//! cut, then paired.

use super::core::{
    Console, Outcome, Row, BLOCK_HEX_BYTES, DEFAULT_P2_STAR_NS, MAX_CONNS, TRANSFER_MAX_EXTRA,
    TRANSFER_MAX_MESSAGES, WINDOW,
};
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

// ------------------------------------------------------------------ DG-056

/// RequestDownload of `blocks` × `per` bytes to 0x00080000 with the
/// counters given, each block acknowledged and answered; then the exit.
fn download(w: &mut Wire, counters: &[u8], per: usize, exit: bool) -> u64 {
    let size = (counters.len() * per) as u32;
    let mut rq = vec![0x34, 0x00, 0x44, 0x00, 0x08, 0x00, 0x00];
    rq.extend_from_slice(&size.to_be_bytes());
    w.send(0, true, &diag(0x0e80, 0x1001, &rq));
    w.send(1, false, &diag_ack(0x1001, 0x0e80));
    // maxNumberOfBlockLength 0x0102 (258) in two bytes.
    w.send(2, false, &diag(0x1001, 0x0e80, &[0x74, 0x20, 0x01, 0x02]));
    let mut t = 10;
    for &c in counters {
        let mut b = vec![0x36, c];
        b.extend(std::iter::repeat_n(c, per));
        w.send(t, true, &diag(0x0e80, 0x1001, &b));
        w.send(t + 1, false, &diag_ack(0x1001, 0x0e80));
        w.send(t + 2, false, &diag(0x1001, 0x0e80, &[0x76, c]));
        t += 10;
    }
    if exit {
        w.send(t, true, &diag(0x0e80, 0x1001, &[0x37]));
        w.send(t + 1, false, &diag_ack(0x1001, 0x0e80));
        w.send(t + 2, false, &diag(0x1001, 0x0e80, &[0x77]));
    }
    t + 2
}

#[test]
fn dg_056_download_of_64_blocks_is_one_transfer_row() {
    let mut w = Wire::new();
    let counters: Vec<u8> = (1..=64).collect();
    let end = download(&mut w, &counters, 256, true);
    let rows = w.rows();
    assert_eq!(rows.len(), 1, "0x36 and 0x37 fold into the 0x34 row");
    let r = rows[0];
    assert_eq!(r.sid, Some(0x34));
    assert_eq!(r.outcome, Some(Outcome::Positive));
    assert!(!r.open);
    let t = r.transfer.as_ref().unwrap();
    assert_eq!(t.direction, "download");
    assert_eq!(t.state, "complete");
    assert_eq!((t.address_bytes, t.size_bytes), (Some(4), Some(4)));
    assert_eq!(t.memory_address, Some(0x0008_0000));
    assert_eq!(t.memory_size, Some(64 * 256));
    assert_eq!(t.max_block_length, Some(258));
    assert_eq!((t.blocks, t.bytes), (64, 64 * 256));
    assert_eq!((t.first_counter, t.last_counter), (Some(0x01), Some(0x40)));
    assert_eq!((t.wraps, t.repeats, t.skips), (0, 0, 0));
    assert_eq!(t.size_matches, Some(true));
    assert_eq!(t.duration_ms, Some(end as f64));
    // 16,384 bytes in 652 ms.
    let bps = t.bytes_per_second.unwrap();
    assert!(
        (bps - 16_384.0 / (end as f64 / 1000.0)).abs() < 0.1,
        "{bps}"
    );
    // Request, ack, 0x74, then per block request and answer (acks are not
    // kept), then the exit and its answer; blocks keep 16 bytes.
    assert_eq!(r.messages.len(), 3 + 64 * 2 + 2);
    assert_eq!(r.messages[3].hex.split(' ').count(), BLOCK_HEX_BYTES);
    assert_eq!(r.messages[3].len, 258);
    assert_eq!(r.messages.last().unwrap().hex, "77");
}

#[test]
fn dg_056_counter_wraps_after_0xff_without_a_flag() {
    let mut w = Wire::new();
    // 300 blocks: 01..FF, 00, 01..2C.
    let counters: Vec<u8> = (1..=300u32).map(|i| (i % 256) as u8).collect();
    download(&mut w, &counters, 8, true);
    let t = w.rows()[0].transfer.clone().unwrap();
    assert_eq!(t.state, "complete");
    assert_eq!(t.blocks, 300);
    assert_eq!(t.wraps, 1);
    assert_eq!((t.repeats, t.skips), (0, 0));
    assert!(t.counter_issues.is_empty());
    assert_eq!(t.last_counter, Some(0x2C));
    assert_eq!(t.size_matches, Some(true));
}

#[test]
fn dg_056_skipped_and_repeated_blocks_are_flagged() {
    let mut w = Wire::new();
    // Block 3 is lost (skip 02 → 04), block 05 is sent twice.
    download(&mut w, &[1, 2, 4, 5, 5, 6], 100, true);
    let t = w.rows()[0].transfer.clone().unwrap();
    assert_eq!((t.blocks, t.skips, t.repeats), (6, 1, 1));
    assert_eq!(t.counter_issues.len(), 2);
    let i = t.counter_issues[0];
    assert_eq!((i.block, i.kind, i.expected, i.seen), (3, "skip", 3, 4));
    let i = t.counter_issues[1];
    assert_eq!((i.block, i.kind, i.expected, i.seen), (5, "repeat", 6, 5));
    // The repeat is not counted twice: 5 × 100 of 600 announced.
    assert_eq!(t.bytes, 500);
    assert_eq!(t.size_matches, Some(false));
}

#[test]
fn dg_056_pending_flood_on_a_transfer_row_is_bounded() {
    // An ECU answering 0x78 to a block forever: the row lists a bounded
    // number of messages and counts the rest.
    let mut w = Wire::new();
    download(&mut w, &[1], 8, false);
    w.send(100, true, &diag(0x0e80, 0x1001, &[0x36, 0x02, 0xaa]));
    for i in 0..(TRANSFER_MAX_MESSAGES + TRANSFER_MAX_EXTRA + 100) as u64 {
        w.send(101 + i, false, &diag(0x1001, 0x0e80, &[0x7f, 0x36, 0x78]));
    }
    let r = w.rows()[0].clone();
    assert_eq!(r.messages.len(), TRANSFER_MAX_MESSAGES + TRANSFER_MAX_EXTRA);
    assert!(r.transfer.unwrap().messages_not_listed >= 100);
}

#[test]
fn dg_056_transfer_aborted_by_an_nrc() {
    let mut w = Wire::new();
    download(&mut w, &[1, 2], 64, false);
    w.send(100, true, &diag(0x0e80, 0x1001, &[0x36, 0x03, 0xaa]));
    w.send(101, false, &diag(0x1001, 0x0e80, &[0x7f, 0x36, 0x78]));
    w.send(150, false, &diag(0x1001, 0x0e80, &[0x7f, 0x36, 0x72]));
    let r = w.rows()[0].clone();
    let t = r.transfer.unwrap();
    assert_eq!(t.state, "aborted");
    assert_eq!(t.abort_sid, Some(0x36));
    assert_eq!(r.outcome, Some(Outcome::Negative));
    assert_eq!(r.nrc, Some(0x72));
    assert_eq!(r.pendings, 1);
    assert!(!r.open);
    // A later 0x36 is a request row of its own again.
    w.send(200, true, &diag(0x0e80, 0x1001, &[0x36, 0x04]));
    assert_eq!(w.rows().len(), 2);
    // A refused RequestDownload never starts a transfer.
    let mut w = Wire::new();
    w.send(
        0,
        true,
        &diag(0x0e80, 0x1001, &[0x34, 0x00, 0x11, 0x10, 0x20]),
    );
    w.send(1, false, &diag(0x1001, 0x0e80, &[0x7f, 0x34, 0x70]));
    let r = w.rows()[0].clone();
    assert_eq!(r.transfer.unwrap().state, "aborted");
    assert_eq!(r.nrc, Some(0x70));
}

#[test]
fn dg_056_connection_closed_mid_transfer_is_incomplete() {
    let mut w = Wire::new();
    download(&mut w, &[1, 2, 3], 10, false);
    assert!(w.rows()[0].open, "a running transfer stays open");
    assert_eq!(w.rows()[0].transfer.as_ref().unwrap().state, "active");
    w.raw(500, tcp_frame(true, w.seq[0], FIN | ACK, &[]));
    let r = w.rows()[0];
    assert!(!r.open);
    assert_eq!(r.transfer.as_ref().unwrap().state, "incomplete");
    assert_eq!(r.transfer.as_ref().unwrap().size_matches, None);
}

#[test]
fn dg_053_dg_055_dg_056_history_rows_carry_decoded_detail_and_the_transfer() {
    let mut w = Wire::new();
    w.send(
        0,
        true,
        &diag(0x0e80, 0x1a01, &[0x22, 0xf1, 0x90, 0xf1, 0x8c]),
    );
    let mut a = vec![0x62, 0xf1, 0x90];
    a.extend_from_slice(b"WVWZZZ1KZ6W000001");
    a.extend_from_slice(&[0xf1, 0x8c]);
    a.extend_from_slice(b"SN-0042\0");
    w.send(5, false, &diag(0x1a01, 0x0e80, &a));
    w.send(6, true, &diag(0x0e80, 0x1a01, &[0x19, 0x02, 0x09]));
    w.send(
        7,
        false,
        &diag(
            0x1a01,
            0x0e80,
            &[
                0x59, 0x02, 0xff, 0x01, 0x23, 0x45, 0x09, 0x52, 0x10, 0x00, 0x2f, 0xc1, 0x00, 0x87,
                0x04,
            ],
        ),
    );
    let params: HistoryParams = serde_json::from_value(json!({})).unwrap();
    let filter = Filter::new(&params).unwrap();
    let plain = answer(&w.console, &params, &filter, 100, None, None);
    let rows = plain["rows"].as_array().unwrap();
    assert_eq!(
        rows[0]["detail"],
        "VIN = \"WVWZZZ1KZ6W000001\" · ECUSerialNumber = \"SN-0042\""
    );
    let dtcs = rows[1]["detail"].as_str().unwrap();
    assert!(
        dtcs.contains("P0123-45 [0x09 · testFailed, confirmedDTC]"),
        "{dtcs}"
    );
    assert!(dtcs.contains("U0100-87 [0x04 · pendingDTC]"), "{dtcs}");
    // Each message carries its fields.
    let fields = rows[1]["messages"][1]["decoded"]["fields"]
        .as_array()
        .unwrap();
    assert!(fields.iter().any(|f| f["name"] == "DTC 3 status"));
    // With the database the names come from it; the text filter sees them.
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/odx/synthetic-bcm.pdx");
    let db = radeau_diagdb::import_path(&path).unwrap().0;
    let p: HistoryParams = serde_json::from_value(json!({"text": "serialnumber sn-0042"})).unwrap();
    let f = Filter::new(&p).unwrap();
    let named = answer(&w.console, &p, &f, 100, Some(&db), None);
    assert_eq!(named["rows"].as_array().unwrap().len(), 1);
    assert_eq!(
        named["rows"][0]["detail"],
        "VIN = \"WVWZZZ1KZ6W000001\" · SerialNumber = \"SN-0042\""
    );
    // A download is one row with its transfer.
    let mut w = Wire::new();
    let counters: Vec<u8> = (1..=64).collect();
    download(&mut w, &counters, 256, true);
    let out = answer(&w.console, &params, &filter, 100, None, None);
    let rows = out["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["transfer"]["state"], "complete");
    assert_eq!(rows[0]["transfer"]["bytes"], 16_384);
    assert_eq!(rows[0]["transfer"]["blocks"], 64);
    assert_eq!(rows[0]["detail"], "0x00080000, 16384 bytes");
}

// ------------------------------------------- DG-049 link layers and bounds

/// TCP over IPv6 (a 40-byte header built by hand), tester ::1 → entity ::2.
fn tcp6_frame(to_entity: bool, seq: u32, flags: u16, payload: &[u8]) -> Vec<u8> {
    let (sp, dp) = if to_entity {
        (TPORT, 13_400)
    } else {
        (13_400, TPORT)
    };
    let mut seg = Vec::new();
    TcpSegment::build(sp, dp, seq, 1, flags, 65_535, payload, &mut seg);
    let tester: [u8; 16] = std::net::Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 1).octets();
    let entity: [u8; 16] = std::net::Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 2).octets();
    let (s, d) = if to_entity {
        (tester, entity)
    } else {
        (entity, tester)
    };
    let mut ip = vec![0x60, 0, 0, 0];
    ip.extend_from_slice(&(seg.len() as u16).to_be_bytes());
    ip.extend_from_slice(&[6, 64]);
    ip.extend_from_slice(&s);
    ip.extend_from_slice(&d);
    ip.extend_from_slice(&seg);
    let mut eth = Vec::new();
    EthernetFrame::build([2; 6], [4; 6], 0x86dd, &ip, &mut eth);
    eth
}

/// The same IPv4 frame with an 802.1Q tag (VLAN 10, PCP 3) after the MACs.
fn vlan(frame: Vec<u8>) -> Vec<u8> {
    let mut out = frame[..12].to_vec();
    out.extend_from_slice(&[0x81, 0x00, 0x60, 0x0a]);
    out.extend_from_slice(&frame[12..]);
    out
}

#[test]
fn dg_049_ipv6_and_vlan_tagged_tcp_and_udp() {
    let mut c = Console::default();
    let req = diag(0x0e80, 0x1001, &[0x22, 0xf1, 0x90]);
    let resp = diag(0x1001, 0x0e80, &[0x62, 0xf1, 0x90, 0x41]);
    // IPv6: handshake, request, ack + response.
    c.push_frame(0, 0, &tcp6_frame(true, 99, SYN, &[]));
    c.push_frame(1, 0, &tcp6_frame(false, 499, SYN | ACK, &[]));
    c.push_frame(2, MS, &tcp6_frame(true, 100, ACK | PSH, &req));
    let mut both = diag_ack(0x1001, 0x0e80);
    both.extend_from_slice(&resp);
    c.push_frame(3, 4 * MS, &tcp6_frame(false, 500, ACK | PSH, &both));
    // VLAN-tagged IPv4 TCP on a second connection (another tester port is
    // not needed: the address pair differs from the IPv6 one).
    c.push_frame(4, 5 * MS, &vlan(tcp_frame(true, 999, SYN, &[])));
    c.push_frame(5, 5 * MS, &vlan(tcp_frame(false, 8999, SYN | ACK, &[])));
    let req2 = diag(0x0e80, 0x1001, &[0x3e, 0x00]);
    c.push_frame(6, 6 * MS, &vlan(tcp_frame(true, 1000, ACK | PSH, &req2)));
    let resp2 = diag(0x1001, 0x0e80, &[0x7e, 0x00]);
    c.push_frame(7, 8 * MS, &vlan(tcp_frame(false, 9000, ACK | PSH, &resp2)));
    // VLAN-tagged UDP 13400: a vehicle identification request is an event row.
    c.push_frame(8, 9 * MS, &vlan(udp_frame(true, &doip(0x0001, &[]))));
    let rows: Vec<&Row> = c.rows().iter().filter(|r| r.kind == "request").collect();
    assert_eq!(rows.len(), 2, "{rows:#?}");
    assert_eq!(rows[0].request_hex, "22 F1 90");
    assert_eq!(rows[0].outcome, Some(Outcome::Positive));
    assert_eq!(rows[0].latency_ms, Some(3.0));
    assert!(rows[0].conn.contains("fd00::1"), "{}", rows[0].conn);
    assert_eq!(rows[1].request_hex, "3E 00");
    assert_eq!(rows[1].outcome, Some(Outcome::Positive));
    assert!(
        c.rows().iter().any(|r| r.kind == "event"
            && r.transport == "udp"
            && r.messages.iter().any(|m| m.kind == "vehicleIdRequest")),
        "{:#?}",
        c.rows()
    );
    assert_eq!(c.counters.stream.messages, 6, "{:?}", c.counters);
    assert_eq!(c.counters.stream.gaps, 0);
}

#[test]
fn dg_049_least_recently_used_connection_is_evicted_past_256() {
    let mut c = Console::default();
    let frame = |port: u16, seq: u32, flags: u16, payload: &[u8]| {
        let mut seg = Vec::new();
        TcpSegment::build(port, 13_400, seq, 1, flags, 65_535, payload, &mut seg);
        let mut ip = Vec::new();
        Ipv4Packet::build(TESTER, ENTITY, 6, 1, 64, 0, &seg, &mut ip);
        let mut eth = Vec::new();
        EthernetFrame::build([2; 6], [4; 6], 0x0800, &ip, &mut eth);
        eth
    };
    let mut idx = 0;
    // 256 connections, each with half a request held.
    let req = diag(0x0e80, 0x1001, &[0x22, 0xf1, 0x90]);
    for i in 0..MAX_CONNS as u16 {
        c.push_frame(idx, idx * MS, &frame(40_000 + i, 100, ACK | PSH, &req[..6]));
        idx += 1;
    }
    // Connection 0 is used again: connection 1 is now the oldest.
    c.push_frame(idx, idx * MS, &frame(40_000, 106, ACK | PSH, &req[6..]));
    idx += 1;
    assert_eq!(c.counters.evicted_conns, 0);
    // The 257th evicts exactly one: the least recently used (port 40001).
    c.push_frame(idx, idx * MS, &frame(50_000, 100, ACK | PSH, &req));
    idx += 1;
    assert_eq!(c.counters.evicted_conns, 1);
    // Connection 0 kept its state; connection 1 lost its half request, so
    // its second half alone is not a request.
    c.push_frame(idx, idx * MS, &frame(40_001, 106, ACK | PSH, &req[6..]));
    let rows: Vec<&Row> = c.rows().iter().filter(|r| r.kind == "request").collect();
    let ports: Vec<bool> = rows.iter().map(|r| r.conn.contains(":40000 ")).collect();
    assert_eq!(
        rows.len(),
        2,
        "{:?}",
        rows.iter().map(|r| &r.conn).collect::<Vec<_>>()
    );
    assert!(ports[0], "the re-used connection completed its request");
    assert!(rows[1].conn.contains(":50000 "));
}

#[test]
fn dg_049_data_ahead_of_a_hole_is_held_up_to_64_kib_then_the_hole_is_skipped() {
    let mut w = Wire::new();
    // 10 bytes the capture never saw, then back-to-back requests ahead of it.
    let hole = 10u32;
    let start = w.seq[0] + hole;
    let req = diag(0x0e80, 0x1001, &[0x3e, 0x00]);
    let mut chunk = Vec::new();
    while chunk.len() + req.len() <= 1400 {
        chunk.extend_from_slice(&req);
    }
    let mut seq = start;
    let mut sent = 0usize;
    let mut idx = 0u64;
    // Within the window: held, nothing parsed, no gap yet.
    while sent + chunk.len() <= WINDOW {
        w.raw(1 + idx, tcp_frame(true, seq, ACK | PSH, &chunk));
        seq += chunk.len() as u32;
        sent += chunk.len();
        idx += 1;
    }
    assert!(w.rows().is_empty());
    assert_eq!(w.console.counters.stream.gaps, 0);
    // One more segment overflows the 64 KiB window: the hole is given up,
    // counted, and everything held parses from the next valid header.
    w.raw(1 + idx, tcp_frame(true, seq, ACK | PSH, &chunk));
    sent += chunk.len();
    assert_eq!(w.console.counters.stream.gaps, 1);
    assert_eq!(w.rows().len(), sent / req.len());
}

#[test]
fn cn_001_follower_reads_no_frame_of_another_bus() {
    // CN-001: the same DoIP bytes, on Ethernet and tagged as CAN.
    let rows = |bus: crate::frame::Bus| {
        let capture = crate::capture::CaptureState::default();
        let mut endpoints = crate::endpoints::EndpointTable::default();
        let request = doip(0x8001, &diag(0x0E80, 0x1001, &[0x22, 0xF1, 0x90]));
        let wire = tcp_frame(true, 1, PSH | ACK, &request);
        let frame = crate::classify::classify_bus(
            bus,
            &wire,
            wire.len() as u32,
            0,
            0.001,
            crate::codes::DIR_RX,
            &mut endpoints,
        );
        capture.retain_frame_for_test(frame, wire);
        let state = DoipConsoleState::default();
        let diagdb = crate::diagdb::DiagDbState::default();
        while state.follow_ring(&capture, &diagdb) {}
        state.ring_rows_for_test()
    };
    assert_eq!(rows(crate::frame::Bus::ETHERNET), 1);
    assert_eq!(
        rows(crate::frame::Bus {
            kind: crate::frame::BusKind::Can,
            channel: 0
        }),
        0
    );
}
