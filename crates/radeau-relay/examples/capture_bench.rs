//! Bench for reduced remote capture (CP-032), driven by
//! `scripts/relay-capture-bench.sh` inside Linux network namespaces.
//!
//! `capture_bench send <dst-ip> <mbit/s> <seconds>`: sends a vehicle-like mix
//! at the given total rate — a camera stream (UDP 50000, 1,400-byte payloads,
//! half the rate), a point-cloud SOME/IP event (UDP 30501, 1,200-byte payloads,
//! 40 %), and small SOME/IP control events (UDP 30490..30499, 80-byte
//! payloads, the rest) — and prints how many packets of each it sent.
//!
//! `capture_bench follow <relay> <interface> <seconds> [rule ...]`: captures
//! through the relay for the given time and prints what arrived, the link rate,
//! and the relay's counters as JSON.

#![allow(clippy::cast_precision_loss, clippy::cast_sign_loss)]

use std::net::UdpSocket;
use std::time::{Duration, Instant};

use radeau_relay::capture::{CaptureClient, CaptureEvent, CaptureRequest};

fn someip(service: u16, payload: usize, counter: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(16 + payload);
    p.extend_from_slice(&service.to_be_bytes());
    p.extend_from_slice(&0x8001u16.to_be_bytes());
    p.extend_from_slice(&((8 + payload) as u32).to_be_bytes());
    p.extend_from_slice(&[0, 1, 0, 1, 1, 1, 2, 0]);
    p.extend_from_slice(&counter.to_be_bytes());
    p.resize(16 + payload, 0x5A);
    p
}

fn send(dst: &str, mbit: f64, seconds: f64) {
    let sock = UdpSocket::bind("0.0.0.0:0").unwrap();
    // (port, payload bytes, share of the rate)
    let camera = vec![0xC4; 1400];
    let streams: [(u16, usize, f64); 3] = [
        (50000, 1400, 0.50),
        (30501, 16 + 1200, 0.40),
        (30490, 16 + 80, 0.10),
    ];
    // On-wire size: Ethernet 14 + IPv4 20 + UDP 8 + payload (+ 4 FCS not counted).
    let pps: Vec<f64> = streams
        .iter()
        .map(|(_, len, share)| mbit * 1e6 * share / (((42 + len) * 8) as f64))
        .collect();
    let start = Instant::now();
    let mut sent = [0u64; 3];
    let end = Duration::from_secs_f64(seconds);
    let mut counter = 0u32;
    loop {
        let t = start.elapsed();
        if t >= end {
            break;
        }
        let mut idle = true;
        for (i, (port, len, _)) in streams.iter().enumerate() {
            let due = (t.as_secs_f64() * pps[i]) as u64;
            while sent[i] < due {
                counter = counter.wrapping_add(1);
                let payload = match i {
                    0 => camera.clone(),
                    1 => someip(0x0101, len - 16, counter),
                    _ => someip(0x0200 + (counter % 10) as u16, len - 16, counter),
                };
                let port = if i == 2 {
                    port + (counter % 10) as u16
                } else {
                    *port
                };
                let _ = sock.send_to(&payload, (dst, port));
                sent[i] += 1;
                idle = false;
            }
        }
        if idle {
            std::thread::sleep(Duration::from_micros(50));
        }
    }
    let wire: u64 = sent
        .iter()
        .zip(streams.iter())
        .map(|(n, (_, len, _))| n * (42 + *len as u64))
        .sum();
    println!(
        "{{\"seconds\":{:.2},\"camera\":{},\"pointCloud\":{},\"control\":{},\"packets\":{},\"mbitPerS\":{:.1}}}",
        start.elapsed().as_secs_f64(),
        sent[0],
        sent[1],
        sent[2],
        sent.iter().sum::<u64>(),
        wire as f64 * 8.0 / start.elapsed().as_secs_f64() / 1e6
    );
}

fn follow(relay: &str, interface: &str, seconds: f64, rules: Vec<String>) {
    let request = CaptureRequest {
        interface: interface.into(),
        filter: Some("udp".into()),
        rules,
    };
    let mut client = CaptureClient::start(relay, "capture_bench", &request, Duration::from_secs(3))
        .unwrap_or_else(|e| panic!("{e}"));
    let start = Instant::now();
    let (mut packets, mut wire_bytes, mut captured_bytes, mut cut) = (0u64, 0u64, 0u64, 0u64);
    let mut by_port = std::collections::BTreeMap::<u16, u64>::new();
    while start.elapsed().as_secs_f64() < seconds {
        match client.next_event() {
            CaptureEvent::Packet { orig_len, data, .. } => {
                packets += 1;
                wire_bytes += u64::from(orig_len);
                captured_bytes += data.len() as u64;
                if (data.len() as u32) < orig_len {
                    cut += 1;
                }
                if let Some(p) = data.get(36..38) {
                    let port = u16::from_be_bytes([p[0], p[1]]);
                    *by_port
                        .entry(if (30490..30500).contains(&port) {
                            30490
                        } else {
                            port
                        })
                        .or_default() += 1;
                }
            }
            CaptureEvent::Idle => {}
            CaptureEvent::Ended(e) => {
                eprintln!("ended: {e}");
                break;
            }
        }
    }
    client.stop(Duration::from_secs(3));
    let c = client.counters().cloned().unwrap_or_default();
    println!(
        "{{\"received\":{packets},\"cut\":{cut},\"wireBytes\":{wire_bytes},\"capturedBytes\":{captured_bytes},\"byPort\":{},\"relay\":{}}}",
        serde_json::to_string(&by_port).unwrap(),
        serde_json::to_string(&c).unwrap()
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("send") => send(&args[1], args[2].parse().unwrap(), args[3].parse().unwrap()),
        Some("follow") => follow(
            &args[1],
            &args[2],
            args[3].parse().unwrap(),
            args[4..].to_vec(),
        ),
        _ => eprintln!(
            "usage: capture_bench send <dst> <mbit/s> <s> | follow <relay> <iface> <s> [rule ...]"
        ),
    }
}
