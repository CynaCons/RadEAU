//! End-to-end relay sessions over loopback TCP, sending real UDP on loopback
//! (RB-030..RB-037). No privilege needed.

use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use radeau_relay::client::RelayClient;
use radeau_relay::net::{Output, Policy, UdpOptions};
use radeau_relay::server::{Edit, Relay};
use radeau_relay::wire::{self, ErrorCode, Kind};

fn quiet(_: &str) {}

fn relay(policy: Policy) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let relay = Relay::new(
        Output::udp(UdpOptions {
            bind: Ipv4Addr::LOCALHOST,
        }),
        policy,
        "udp from 127.0.0.1".into(),
        quiet,
    );
    std::thread::spawn(move || relay.serve(&listener));
    addr
}

fn receiver() -> (UdpSocket, u16) {
    let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
    rx.set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let port = rx.local_addr().unwrap().port();
    (rx, port)
}

fn config(port: u16, dst_ip: &str) -> String {
    format!(
        r#"{{
  "version": 1, "name": "relay test",
  "nodes": [{{ "name": "N", "mac": "02:00:00:00:00:01", "ip": "10.0.0.1" }}],
  "messages": [
    {{ "name": "Cyclic", "node": "N", "cycleMs": 10, "type": "udp",
       "dst": {{ "ip": "{dst_ip}", "port": {port}, "mac": "02:00:00:00:00:02" }}, "srcPort": 0,
       "payload": "AA 00", "counters": [{{ "offset": 1, "bits": 8 }}] }},
    {{ "name": "OnDemand", "node": "N", "cycleMs": 0, "type": "udp",
       "dst": {{ "ip": "{dst_ip}", "port": {port}, "mac": "02:00:00:00:00:02" }}, "srcPort": 0,
       "payload": "EE" }},
    {{ "name": "RawOne", "node": "N", "cycleMs": 0, "type": "raw", "etherType": "0x88b5",
       "dst": {{ "ip": "0.0.0.0", "port": 0, "mac": "02:00:00:00:00:02" }}, "payload": "01" }}
  ]
}}"#
    )
}

fn drain(rx: &UdpSocket, for_ms: u64) -> Vec<Vec<u8>> {
    let end = Instant::now() + Duration::from_millis(for_ms);
    let mut got = Vec::new();
    let mut buf = [0u8; 2048];
    while Instant::now() < end {
        if let Ok((n, _)) = rx.recv_from(&mut buf) {
            got.push(buf[..n].to_vec());
        }
    }
    got
}

// RB-031, RB-034, RB-037: the relay runs the schedule itself, applies edits live,
// and reports counters back.
#[test]
fn rb031_relay_runs_the_schedule_and_applies_live_edits() {
    let addr = relay(Policy::default());
    let (rx, port) = receiver();
    let client = RelayClient::connect(&addr, "test", Duration::from_secs(2)).unwrap();
    assert_eq!(client.mode(), wire::Mode::Udp);
    let warnings = client.load(&config(port, "127.0.0.1")).unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].starts_with("RawOne: not IPv4/UDP"),
        "{warnings:?}"
    );

    client.start().unwrap();
    let first = drain(&rx, 400);
    // 10 ms cycle for 400 ms: ~40 sends; loose bounds for a loaded CI box.
    assert!((25..=45).contains(&first.len()), "got {}", first.len());
    assert!(first.iter().all(|p| p.len() == 2 && p[0] == 0xAA));
    // The alive counter advances on the relay's clock.
    assert!(first.windows(2).all(|w| w[1][1] == w[0][1].wrapping_add(1)));

    // Payload edit: the counter carries over.
    client
        .edit(&Edit::Update {
            name: "Cyclic".into(),
            enabled: None,
            cycle_ms: None,
            payload: Some("BB 00".into()),
            pdu: None,
        })
        .unwrap();
    let after = drain(&rx, 200);
    let switched = after
        .iter()
        .position(|p| p[0] == 0xBB)
        .expect("edit applied");
    assert!(after[switched..].iter().all(|p| p[0] == 0xBB));

    // One-shot send of an on-demand message.
    client
        .edit(&Edit::Send {
            name: "OnDemand".into(),
        })
        .unwrap();
    let burst = drain(&rx, 100);
    assert_eq!(burst.iter().filter(|p| p.as_slice() == [0xEE]).count(), 1);

    // Disable: the cyclic message stops.
    client
        .edit(&Edit::Update {
            name: "Cyclic".into(),
            enabled: Some(false),
            cycle_ms: None,
            payload: None,
            pdu: None,
        })
        .unwrap();
    drain(&rx, 60);
    assert_eq!(drain(&rx, 150), Vec::<Vec<u8>>::new());

    // Counters come back in Status records, pushed every STATUS_INTERVAL_MS
    // by an ordinary thread: wait for the push that follows the one-shot
    // send (on a loaded macOS runner it can come late) instead of reading
    // whichever status arrived last.
    let deadline = Instant::now() + Duration::from_secs(3);
    let status = loop {
        let status = client.status().expect("status pushed");
        if status.messages.get(1).is_some_and(|m| m.sent >= 1) || Instant::now() >= deadline {
            break status;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.messages.len(), 3);
    assert!(status.messages[0].sent >= 40, "{status:?}");
    assert_eq!(status.messages[1].sent, 1);

    // RB-034: a bad edit is reported back asynchronously.
    client
        .edit(&Edit::Send {
            name: "Nope".into(),
        })
        .unwrap();
    let t = Instant::now();
    while client.errors() == 0 && t.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(client.errors(), 1);
    assert!(client
        .last_error()
        .unwrap()
        .contains("no message named 'Nope'"));

    client.stop().unwrap();
}

// RB-035: dropping the connection stops the schedule at once.
#[test]
fn rb035_schedule_stops_when_the_client_goes_away() {
    let addr = relay(Policy::default());
    let (rx, port) = receiver();
    let client = RelayClient::connect(&addr, "test", Duration::from_secs(2)).unwrap();
    client.load(&config(port, "127.0.0.1")).unwrap();
    client.start().unwrap();
    assert_ne!(drain(&rx, 100), Vec::<Vec<u8>>::new());
    drop(client);
    drain(&rx, 100);
    assert!(
        drain(&rx, 200).is_empty(),
        "relay kept sending after disconnect"
    );
    // The relay is free for the next client.
    let again = RelayClient::connect(&addr, "test2", Duration::from_secs(2)).unwrap();
    again.load(&config(port, "127.0.0.1")).unwrap();
}

// RB-035: silence (no ping) also stops it.
#[test]
fn rb035_schedule_stops_when_the_client_falls_silent() {
    let addr = relay(Policy::default());
    let (rx, port) = receiver();
    let mut s = TcpStream::connect(&addr).unwrap();
    let mut reader = s.try_clone().unwrap();
    let cfg = config(port, "127.0.0.1");
    for (i, (kind, body)) in [
        (Kind::Hello, &b"raw"[..]),
        (Kind::Load, cfg.as_bytes()),
        (Kind::Start, &[][..]),
    ]
    .into_iter()
    .enumerate()
    {
        wire::write_record(&mut s, kind, i as u32, body).unwrap();
        let r = wire::read_record(&mut reader).unwrap();
        assert_ne!(r.kind, Kind::Error, "{:?}", wire::parse_error_body(&r.body));
    }
    assert_ne!(drain(&rx, 200), Vec::<Vec<u8>>::new());
    std::thread::sleep(Duration::from_millis(wire::IDLE_TIMEOUT_MS + 300));
    drain(&rx, 50);
    assert!(
        drain(&rx, 200).is_empty(),
        "relay kept sending without pings"
    );
}

// RB-036: multicast and broadcast destinations are refused unless allowed.
#[test]
fn rb036_group_destinations_need_explicit_permission() {
    let strict = relay(Policy::default());
    let client = RelayClient::connect(&strict, "test", Duration::from_secs(2)).unwrap();
    let e = client.load(&config(30_000, "239.1.2.3")).unwrap_err();
    assert!(
        e.contains("multicast destination refused") && e.contains("Cyclic"),
        "{e}"
    );
    let e = client.load(&config(30_000, "255.255.255.255")).unwrap_err();
    assert!(e.contains("broadcast destination refused"), "{e}");
    drop(client);

    let open = relay(Policy {
        allow_multicast: true,
        allow_broadcast: false,
    });
    let client = RelayClient::connect(&open, "test", Duration::from_secs(2)).unwrap();
    client.load(&config(30_000, "239.1.2.3")).unwrap();
}

// RB-030/RB-035: a second client is refused; a corrupt record ends the session.
#[test]
fn rb030_busy_and_corrupt_streams_are_refused() {
    let addr = relay(Policy::default());
    let (_rx, port) = receiver();
    let first = RelayClient::connect(&addr, "one", Duration::from_secs(2)).unwrap();
    first.load(&config(port, "127.0.0.1")).unwrap();
    let second = RelayClient::connect(&addr, "two", Duration::from_secs(2)).unwrap();
    let e = second.load(&config(port, "127.0.0.1")).unwrap_err();
    assert!(
        e.contains("another client holds the relay's rest-bus"),
        "{e}"
    );
    drop(second);
    drop(first);
    std::thread::sleep(Duration::from_millis(100));

    let mut s = TcpStream::connect(&addr).unwrap();
    let mut reader = s.try_clone().unwrap();
    let mut rec = Vec::new();
    wire::write_record(&mut rec, Kind::Hello, 0, b"x").unwrap();
    rec[15] ^= 0xff;
    std::io::Write::write_all(&mut s, &rec).unwrap();
    let r = wire::read_record(&mut reader).unwrap();
    assert_eq!(r.kind, Kind::Error);
    assert_eq!(
        wire::parse_error_body(&r.body).code,
        Some(ErrorCode::BadRecord)
    );
    assert!(matches!(
        wire::read_record(&mut reader),
        Err(wire::ReadError::Closed | wire::ReadError::Io(_))
    ));

    let bad = RelayClient::connect(&addr, "three", Duration::from_secs(2)).unwrap();
    let e = bad.load("{ not json").unwrap_err();
    assert!(e.contains("Config"), "{e}");
    assert!(bad.start().unwrap_err().contains("load a config"));
}

// RB-030: a client speaking another protocol version is refused with a clear error.
#[test]
fn rb030_version_mismatch_is_refused_clearly() {
    let addr = relay(Policy::default());
    let mut s = TcpStream::connect(&addr).unwrap();
    let mut reader = s.try_clone().unwrap();
    let mut rec = Vec::new();
    wire::write_record(&mut rec, Kind::Hello, 0, b"future RadEAU").unwrap();
    rec[2] = wire::VERSION + 1; // the CRC no longer matters: the version is checked first
    std::io::Write::write_all(&mut s, &rec).unwrap();
    let r = wire::read_record(&mut reader).unwrap();
    let e = wire::parse_error_body(&r.body);
    assert_eq!(e.code, Some(ErrorCode::Version));
    assert!(
        e.message
            .contains("protocol version 3 not supported (this side speaks 2)"),
        "{e:?}"
    );
}

#[allow(dead_code)]
fn _assert_send(_: Arc<RelayClient>) {}
