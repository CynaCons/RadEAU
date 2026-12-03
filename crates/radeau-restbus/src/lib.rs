//! Rest-bus simulation for RadEAU (docs/SRS_restbus.md).
//!
//! A rest-bus config names sender nodes and the PDUs they send cyclically —
//! SOME/IP events, SOME/IP-SD offers, AUTOSAR UdpNm, SoAd PDU containers with
//! optional SecOC, plain UDP and raw Ethernet. [`Engine`] compiles each message
//! into a complete wire frame once and patches only the dynamic fields per send;
//! the caller owns the clock and the transmit path.

pub mod config;
pub mod engine;
pub mod hints;
pub mod secoc;

pub use config::{parse, validate, Problem, RestbusConfig};
pub use engine::{Engine, MessageStatus};
pub use hints::{parse_pdu_container, DecodeHints, SecocScope, SecocSplit};

/// RB-010: the example rest-bus shipped with the app: a zone controller and a gateway
/// with SOME/IP events, SD offers, NM and a SecOC-protected PDU container.
pub const EXAMPLE_CONFIG: &str = include_str!("../../../fixtures/restbus/example.json");

#[cfg(test)]
mod tests {
    #![allow(
        clippy::float_cmp,
        clippy::items_after_statements,
        clippy::cast_precision_loss
    )]
    use super::*;
    use radeau_proto::ethernet::EthernetFrame;
    use radeau_proto::ipv4::Ipv4Packet;
    use radeau_proto::udp::UdpDatagram;
    use radeau_proto::{internet_checksum, someip};

    const MS: u64 = 1_000_000;

    fn cfg(messages: &str) -> RestbusConfig {
        parse(&format!(
            r#"{{"version":1,"nodes":[
                {{"name":"A","mac":"02:00:00:00:00:01","ip":"10.0.0.1"}},
                {{"name":"V","mac":"02:00:00:00:00:02","ip":"10.0.0.2","vlan":{{"id":10,"pcp":3}}}}],
              "messages":[{messages}]}}"#
        ))
        .unwrap()
    }

    fn collect(engine: &mut Engine, until_ns: u64, step_ns: u64) -> Vec<(u64, Vec<u8>)> {
        let mut out = Vec::new();
        let mut t = 0;
        while t <= until_ns {
            engine.poll(t, |f| {
                out.push((t, f.to_vec()));
                Ok(())
            });
            t += step_ns;
        }
        out
    }

    #[test]
    fn example_config_is_valid_rb_010() {
        // RB-010
        let config = parse(EXAMPLE_CONFIG).unwrap();
        assert!(validate(&config).is_empty(), "{:?}", validate(&config));
        let engine = Engine::new(&config).unwrap();
        assert!(engine.len() >= 6);
    }

    #[test]
    fn frames_are_valid_ethernet_ipv4_udp_rb_003() {
        // RB-003: every send is a complete frame with correct checksums.
        let config = cfg(
            r#"{"name":"e","node":"V","cycleMs":10,"dst":{"ip":"239.1.2.3","port":30490},"srcPort":30501,
                "type":"someipEvent","serviceId":"0x1234","eventId":"0x8001","payload":"00 00 AA BB",
                "counters":[{"offset":0,"bits":8}]}"#,
        );
        let mut engine = Engine::new(&config).unwrap();
        engine.start(0);
        let frames = collect(&mut engine, 30 * MS, MS);
        assert_eq!(frames.len(), 4);
        for (n, (_, f)) in frames.iter().enumerate() {
            let eth = EthernetFrame::parse(f).unwrap();
            assert_eq!(eth.dst, [0x01, 0x00, 0x5E, 0x01, 0x02, 0x03]);
            assert_eq!(eth.vlan.unwrap().vid, 10);
            let ip = Ipv4Packet::parse(eth.payload).unwrap();
            assert_eq!(internet_checksum(&[&eth.payload[..20]]), 0, "ip checksum");
            assert_eq!(ip.identification, n as u16);
            let udp = UdpDatagram::parse(ip.payload).unwrap();
            assert_eq!((udp.src_port, udp.dst_port), (30501, 30490));
            let mut pseudo = [0u8; 12];
            pseudo[0..4].copy_from_slice(&ip.src);
            pseudo[4..8].copy_from_slice(&ip.dst);
            pseudo[9] = 17;
            pseudo[10..12].copy_from_slice(&(ip.payload.len() as u16).to_be_bytes());
            assert_eq!(internet_checksum(&[&pseudo, ip.payload]), 0, "udp checksum");
            let (h, body) = someip::parse(udp.payload).unwrap();
            assert_eq!((h.service_id, h.method_id), (0x1234, 0x8001));
            assert_eq!(h.message_type, someip::MSG_NOTIFICATION);
            assert_eq!(h.session_id, n as u16 + 1, "session increments from 1");
            assert_eq!(body, &[n as u8, 0, 0xAA, 0xBB], "alive counter");
        }
    }

    #[test]
    fn schedule_is_drift_free_with_offsets_rb_003() {
        // RB-003
        let config = cfg(
            r#"{"name":"a","node":"A","cycleMs":10,"offsetMs":3,"dst":{"ip":"239.0.0.1","port":1},"type":"udp","payload":"01"},
               {"name":"b","node":"A","cycleMs":2.5,"dst":{"ip":"239.0.0.1","port":2},"type":"udp","payload":"02"},
               {"name":"c","node":"A","cycleMs":0,"dst":{"ip":"239.0.0.1","port":3},"type":"udp","payload":"03"}"#,
        );
        let mut engine = Engine::new(&config).unwrap();
        engine.start(0);
        let mut times_a = Vec::new();
        let mut times_b = 0;
        let mut t = 0;
        while t <= 1_000 * MS {
            engine.poll(t, |f| {
                match f[f.len() - 1] {
                    1 => times_a.push(t),
                    2 => times_b += 1,
                    _ => panic!("on-demand message sent cyclically"),
                }
                Ok(())
            });
            t += 100_000; // 0.1 ms poll grid
        }
        assert_eq!(times_a.first(), Some(&(3 * MS)));
        assert_eq!(times_a.len(), 100);
        assert!(times_a.windows(2).all(|w| w[1] - w[0] == 10 * MS));
        assert_eq!(times_b, 401);
        let status = engine.status();
        assert_eq!(status[0].late_max_us, 0.0);
    }

    #[test]
    fn late_runner_skips_and_counts_missed_periods_rb_007() {
        // RB-007
        let config = cfg(
            r#"{"name":"a","node":"A","cycleMs":1,"dst":{"ip":"239.0.0.1","port":1},"type":"udp","payload":"01"}"#,
        );
        let mut engine = Engine::new(&config).unwrap();
        engine.start(0);
        let mut sent = 0;
        engine.poll(0, |_| {
            sent += 1;
            Ok(())
        });
        // Stall 10.5 ms: exactly one late send, ten slots skipped and counted.
        engine.poll(10 * MS + MS / 2, |_| {
            sent += 1;
            Ok(())
        });
        assert_eq!(sent, 2);
        let s = &engine.status()[0];
        assert_eq!(s.missed, 9);
        assert!((s.late_max_us - 9_500.0).abs() < 1e-6);
        assert_eq!(engine.next_due(), Some(11 * MS));
    }

    #[test]
    fn counters_wrap_and_nibbles_are_independent_rb_004() {
        // RB-004
        let config = cfg(
            r#"{"name":"a","node":"A","cycleMs":1,"dst":{"ip":"239.0.0.1","port":1},"type":"udp","payload":"F0 00 00",
                "counters":[{"offset":0,"bits":4,"max":14},{"offset":0,"bits":4,"highNibble":true,"start":2,"step":3},
                            {"offset":1,"bits":16,"start":"0xFFFE"}]}"#,
        );
        let mut engine = Engine::new(&config).unwrap();
        engine.start(0);
        let frames = collect(&mut engine, 15 * MS, MS);
        let tail = |n: usize| frames[n].1[frames[n].1.len() - 3..].to_vec();
        assert_eq!(tail(0), vec![0x20, 0xFF, 0xFE]);
        assert_eq!(tail(1), vec![0x51, 0xFF, 0xFF]);
        assert_eq!(tail(2), vec![0x82, 0x00, 0x00]);
        assert_eq!(tail(14)[0] & 0x0F, 14);
        assert_eq!(tail(15)[0] & 0x0F, 0, "low nibble wraps after max 14");
        assert_eq!(tail(6)[0] >> 4, (2 + 3 * 6) % 16);
    }

    #[test]
    fn sd_offer_and_nm_layout_rb_005() {
        // RB-005
        let config = cfg(
            r#"{"name":"sd","node":"A","cycleMs":1000,"dst":{"ip":"224.244.224.245","port":30490},
                "type":"someipSdOffer","services":[{"serviceId":"0x1234","instanceId":1,"port":30501},
                                                    {"serviceId":"0x2000","instanceId":2,"port":30502,"tcp":true}]},
               {"name":"nm","node":"A","cycleMs":100,"dst":{"ip":"239.0.0.255","port":30600},
                "type":"udpNm","nodeId":"0x11","controlBitVector":"0x10","userData":"00 00 00 00"}"#,
        );
        let mut engine = Engine::new(&config).unwrap();
        engine.start(0);
        let mut sd = Vec::new();
        let mut nm = Vec::new();
        engine.poll(0, |f| {
            if f.len() > 60 {
                sd.push(f.to_vec());
            } else {
                nm.push(f.to_vec());
            }
            Ok(())
        });
        let app = &sd[0][42..];
        let (h, body) = someip::parse(app).unwrap();
        assert_eq!(
            (h.service_id, h.method_id, h.session_id),
            (0xFFFF, 0x8100, 1)
        );
        let msg = radeau_proto::sd::parse(body).unwrap();
        assert_eq!(msg.flags, 0xC0, "reboot + unicast before the first wrap");
        assert_eq!(msg.entries.len(), 2);
        assert_eq!(msg.entries[1].service_id, 0x2000);
        assert_eq!(msg.entries[0].ttl, 3);
        // Second entry references option 1: IPv4 endpoint, TCP, port 30502, sender IP.
        let options = &body[8 + 32 + 4..];
        assert_eq!(
            &options[12..24],
            &[0, 9, 4, 0, 10, 0, 0, 1, 0, 6, 0x77, 0x26]
        );
        assert_eq!(&nm[0][42..], &[0x11, 0x10, 0, 0, 0, 0]);
    }

    #[test]
    fn live_edits_apply_without_restart_rb_009() {
        // RB-009
        let config = cfg(
            r#"{"name":"a","node":"A","cycleMs":10,"dst":{"ip":"239.0.0.1","port":1},"type":"udp","payload":"00 01",
                "counters":[{"offset":0,"bits":8}]},
               {"name":"b","node":"A","cycleMs":0,"dst":{"ip":"239.0.0.1","port":2},"type":"udp","payload":"BB"}"#,
        );
        let mut engine = Engine::new(&config).unwrap();
        engine.start(0);
        let mut last = Vec::new();
        let mut count = 0;
        fn run(engine: &mut Engine, t: u64, last: &mut Vec<u8>, count: &mut usize) {
            engine.poll(t, |f| {
                *last = f.to_vec();
                *count += 1;
                Ok(())
            });
        }
        run(&mut engine, 0, &mut last, &mut count);
        run(&mut engine, 10 * MS, &mut last, &mut count);
        engine.set_payload(&config, 0, None, "00 02 03").unwrap();
        run(&mut engine, 20 * MS, &mut last, &mut count);
        assert_eq!(
            &last[last.len() - 3..],
            &[2, 2, 3],
            "counter state carried, payload replaced"
        );
        engine.set_cycle(0, 5.0, 20 * MS).unwrap();
        run(&mut engine, 25 * MS, &mut last, &mut count);
        assert_eq!(count, 4);
        engine.set_enabled(0, false, 25 * MS);
        run(&mut engine, 100 * MS, &mut last, &mut count);
        assert_eq!(count, 4, "disabled message stays quiet");
        engine.trigger(1, 100 * MS);
        run(&mut engine, 100 * MS, &mut last, &mut count);
        assert_eq!(*last.last().unwrap(), 0xBB);
        assert_eq!(count, 5);
        engine.set_enabled(0, true, 200 * MS);
        run(&mut engine, 200 * MS, &mut last, &mut count);
        assert_eq!(count, 6);
        assert!(engine.set_cycle(0, 0.01, 0).is_err());
        assert!(engine.set_payload(&config, 0, Some(0), "00").is_err());
    }

    #[test]
    fn send_errors_are_counted_not_fatal_rb_008() {
        // RB-008
        let config = cfg(
            r#"{"name":"a","node":"A","cycleMs":1,"dst":{"ip":"239.0.0.1","port":1},"type":"udp","payload":"01"}"#,
        );
        let mut engine = Engine::new(&config).unwrap();
        engine.start(0);
        engine.poll(0, |_| Err("link down".into()));
        engine.poll(MS, |_| Ok(()));
        let s = &engine.status()[0];
        assert_eq!((s.sent, s.errors), (1, 1));
        assert_eq!(s.last_error.as_deref(), Some("link down"));
    }

    #[test]
    fn high_volume_schedule_is_cheap_rb_011() {
        // RB-011: 2,000 messages at 1-10 ms is ~600k frames/s of schedule work.
        let mut messages = Vec::new();
        for i in 0..2_000 {
            messages.push(format!(
                r#"{{"name":"m{i}","node":"A","cycleMs":{},"dst":{{"ip":"239.0.0.1","port":{}}},"type":"udp",
                    "payload":"{}","counters":[{{"offset":0,"bits":8}}]}}"#,
                1 + i % 10,
                1000 + i,
                "00".repeat(32)
            ));
        }
        let config = cfg(&messages.join(","));
        let mut engine = Engine::new(&config).unwrap();
        engine.start(0);
        let started = std::time::Instant::now();
        let mut frames = 0u64;
        let mut bytes = 0u64;
        let mut t = 0;
        while t < 1_000 * MS {
            frames += engine.poll(t, |f| {
                bytes += f.len() as u64;
                Ok(())
            }) as u64;
            t += 100_000;
        }
        let elapsed = started.elapsed();
        assert!(frames > 500_000, "{frames}");
        assert!(bytes > frames * 70);
        // Loose bound that holds even for unoptimized test builds on CI.
        assert!(
            elapsed.as_secs_f64() < 20.0,
            "{elapsed:?} for {frames} frames"
        );
        eprintln!(
            "high_volume: {frames} frames in {elapsed:?} ({:.0} frames/s of engine work)",
            frames as f64 / elapsed.as_secs_f64()
        );
    }
}
