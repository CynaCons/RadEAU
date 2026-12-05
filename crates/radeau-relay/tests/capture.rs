//! Remote capture through an in-process relay on the loopback interface
//! (CP-030..CP-032). Needs libpcap and capture privilege; skips without them.

use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::time::{Duration, Instant};

use radeau_relay::capture::{CaptureClient, CaptureEvent, CaptureRequest};
use radeau_relay::net::{Output, Policy, UdpOptions};
use radeau_relay::server::Relay;

fn quiet(_: &str) {}

fn relay(capture: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let relay = Relay::with_capture(
        Output::udp(UdpOptions {
            bind: Ipv4Addr::LOCALHOST,
        }),
        Policy::default(),
        "udp from 127.0.0.1".into(),
        quiet,
        capture,
    );
    std::thread::spawn(move || relay.serve(&listener));
    addr
}

fn loopback() -> Option<String> {
    let devices = radeau_livecap::list_devices().ok()?;
    devices.into_iter().find(|d| d.loopback).map(|d| d.id)
}

fn someip(payload_len: usize) -> Vec<u8> {
    let mut h = vec![0x12, 0x34, 0x80, 0x01];
    h.extend_from_slice(&((8 + payload_len) as u32).to_be_bytes());
    h.extend_from_slice(&[0, 1, 0, 1, 1, 1, 2, 0]);
    h.extend(std::iter::repeat_n(0xCC, payload_len));
    h
}

// CP-030, CP-031, CP-032: frames arrive with their length on the wire, a
// drop rule leaves its stream out, a headers rule cuts its stream to
// Ethernet + IPv4 + UDP + SOME/IP, and the counters add up with 0 lost.
#[test]
fn cp030_remote_capture_forwards_drops_and_cuts() {
    let Some(lo) = loopback() else {
        eprintln!("capture library or loopback absent; remote capture test skipped");
        return;
    };
    let addr = relay(true);
    let sink = UdpSocket::bind("127.0.0.1:0").unwrap();
    let bulk_port = sink.local_addr().unwrap().port();
    let drop_sink = UdpSocket::bind("127.0.0.1:0").unwrap();
    let drop_port = drop_sink.local_addr().unwrap().port();
    let small_sink = UdpSocket::bind("127.0.0.1:0").unwrap();
    let small_port = small_sink.local_addr().unwrap().port();
    let request = CaptureRequest {
        interface: lo,
        filter: Some(format!(
            "udp and (dst port {bulk_port} or dst port {drop_port} or dst port {small_port})"
        )),
        rules: vec![
            format!("drop udp dport {drop_port}"),
            "headers udp greater 1000".into(),
        ],
    };
    let mut client = match CaptureClient::start(&addr, "test", &request, Duration::from_secs(3)) {
        Ok(c) => c,
        Err(e) if e.contains("Operation not permitted") || e.contains("permission") => {
            eprintln!("no capture privilege; remote capture test skipped: {e}");
            return;
        }
        Err(e) => panic!("{e}"),
    };
    let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
    let n: u32 = 200;
    for _ in 0..n {
        tx.send_to(&someip(1200), ("127.0.0.1", bulk_port)).unwrap();
        tx.send_to(&[7; 1300], ("127.0.0.1", drop_port)).unwrap();
        tx.send_to(&someip(20), ("127.0.0.1", small_port)).unwrap();
    }
    let (mut bulk, mut small, mut dropped) = (0, 0, 0);
    let deadline = Instant::now() + Duration::from_secs(5);
    while (bulk < n || small < n) && Instant::now() < deadline {
        match client.next_event() {
            CaptureEvent::Packet { orig_len, data, .. } => {
                let dport = u16::from_be_bytes([data[36], data[37]]);
                if dport == bulk_port {
                    // Ethernet 14 + IPv4 20 + UDP 8 + SOME/IP 16
                    assert_eq!(data.len(), 58);
                    assert_eq!(orig_len, 14 + 20 + 8 + 16 + 1200);
                    bulk += 1;
                } else if dport == small_port {
                    assert_eq!(data.len() as u32, orig_len);
                    assert_eq!(orig_len, 14 + 20 + 8 + 16 + 20);
                    small += 1;
                } else {
                    dropped += 1;
                }
            }
            CaptureEvent::Idle => {}
            CaptureEvent::Ended(e) => panic!("ended: {e}"),
        }
    }
    assert_eq!((bulk, small, dropped), (n, n, 0));
    client.stop(Duration::from_secs(2));
    let c = client.counters().cloned().expect("final counters");
    assert_eq!(c.captured, 3 * u64::from(n), "{c:?}");
    assert_eq!(c.dropped_by_rule, u64::from(n));
    assert_eq!(c.cut, u64::from(n));
    assert_eq!(c.forwarded, 2 * u64::from(n));
    assert_eq!(c.lost(), 0);
    assert_eq!(c.rules[0].packets, u64::from(n));
    assert_eq!(c.rules[1].packets, u64::from(n));
    assert_eq!(
        c.rules[1].wire_bytes,
        u64::from(n) * (14 + 20 + 8 + 16 + 1200)
    );
}

// CP-030: a relay started with --no-capture, bad rules, a second capture
// client and an unknown interface are all refused with a readable reason.
#[test]
fn cp030_capture_refusals_are_readable() {
    let off = relay(false);
    let req = CaptureRequest {
        interface: "lo".into(),
        filter: None,
        rules: vec![],
    };
    let e = CaptureClient::start(&off, "t", &req, Duration::from_secs(2))
        .err()
        .unwrap();
    assert!(e.contains("--no-capture"), "{e}");

    let on = relay(true);
    let bad = CaptureRequest {
        rules: vec!["send everything".into()],
        ..req.clone()
    };
    let e = CaptureClient::start(&on, "t", &bad, Duration::from_secs(2))
        .err()
        .unwrap();
    assert!(e.contains("rule 1"), "{e}");

    if radeau_livecap::library_version().is_err() {
        return;
    }
    let missing = CaptureRequest {
        interface: "radeau-no-such-interface".into(),
        ..req.clone()
    };
    let e = CaptureClient::start(&on, "t", &missing, Duration::from_secs(2))
        .err()
        .unwrap();
    assert!(e.contains("radeau-no-such-interface"), "{e}");

    let Some(lo) = loopback() else { return };
    let req = CaptureRequest {
        interface: lo,
        filter: Some("ether proto 0x88b6".into()),
        rules: vec![],
    };
    let Ok(first) = CaptureClient::start(&on, "one", &req, Duration::from_secs(2)) else {
        eprintln!("no capture privilege; busy check skipped");
        return;
    };
    let e = CaptureClient::start(&on, "two", &req, Duration::from_secs(2))
        .err()
        .unwrap();
    assert!(e.contains("another client is capturing"), "{e}");
    drop(first);
    std::thread::sleep(Duration::from_millis(300));
    assert!(CaptureClient::start(&on, "three", &req, Duration::from_secs(2)).is_ok());
}
