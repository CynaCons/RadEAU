//! Rest-bus simulation for RadEAU (docs/SRS_restbus.md).
//!
//! A rest-bus config names sender nodes and the PDUs they send cyclically —
//! SOME/IP events, SOME/IP-SD offers, AUTOSAR UdpNm, SoAd PDU containers with
//! optional SecOC, plain UDP and raw Ethernet. [`Engine`] compiles each message
//! into a complete wire frame once and patches only the dynamic fields per send;
//! the caller owns the clock and the transmit path.

pub mod catalog_bind;
pub mod config;
pub mod e2e;
pub mod engine;
pub mod hints;
pub mod secoc;
pub mod signals;
pub use radeau_proto::timing;

pub use config::{parse, validate, Problem, RestbusConfig};
pub use engine::{Engine, MessageSignals, MessageStatus, SignalInput};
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
    use crate::engine::SignalInput;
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

    // ------------------------------------------------------------ catalog signals

    fn bound_cfg(extra: &str) -> RestbusConfig {
        cfg(&format!(
            r#"{{"name":"ev","node":"A","cycleMs":10,"dst":{{"ip":"239.1.2.3","port":30501}},
                "type":"someipEvent","serviceId":"0x1234","eventId":"0x8001","interfaceVersion":3,
                "payloadLength":12,
                "signals":[
                  {{"name":"E2E_CRC","byteOffset":0,"byteLen":2}},
                  {{"name":"E2E_Length","byteOffset":2,"byteLen":2}},
                  {{"name":"E2E_Counter","byteOffset":4,"byteLen":1}},
                  {{"name":"Speed","byteOffset":5,"byteLen":2,"factor":0.01,"unit":"m/s","value":12.5}},
                  {{"name":"Temp","byteOffset":7,"byteLen":2,"encoding":"signed","byteOrder":"little","value":-40}},
                  {{"name":"Gear","byteOffset":9,"byteLen":1,"valueTable":{{"0":"Park","3":"Drive"}},"value":0}},
                  {{"name":"Flags","byteOffset":10,"byteLen":1,"bitPosition":4,"bitLength":2,"value":2}}]
                {extra}}}"#
        ))
    }

    fn app_of(frame: &[u8]) -> &[u8] {
        let eth = EthernetFrame::parse(frame).unwrap();
        let ip = Ipv4Packet::parse(eth.payload).unwrap();
        UdpDatagram::parse(ip.payload).unwrap().payload
    }

    #[test]
    fn someip_payload_encoded_from_signals_rb_018() {
        // RB-018: named values → payload with layout and byte order; header from config.
        let config = bound_cfg("");
        assert!(validate(&config).is_empty(), "{:?}", validate(&config));
        let mut engine = Engine::new(&config).unwrap();
        engine.start(0);
        let frames = collect(&mut engine, 0, MS);
        let (h, body) = someip::parse(app_of(&frames[0].1)).unwrap();
        assert_eq!(
            (h.service_id, h.method_id, h.interface_version),
            (0x1234, 0x8001, 3)
        );
        assert_eq!(
            body,
            &[0, 0, 0, 0, 0, 0x04, 0xE2, 0xD8, 0xFF, 0x00, 0x20, 0x00],
            "1250 BE | -40 LE | Park | 2 << 4 | zero pad to payloadLength"
        );
        assert_eq!(
            engine.status()[0].payload,
            "00 00 00 00 00 04 E2 D8 FF 00 20 00"
        );
    }

    #[test]
    fn unbound_messages_keep_raw_hex_rb_018() {
        // RB-018
        let config = cfg(
            r#"{"name":"u","node":"A","cycleMs":10,"dst":{"ip":"239.1.2.3","port":1},"type":"udp","payload":"DE AD BE EF"}"#,
        );
        let mut engine = Engine::new(&config).unwrap();
        engine.start(0);
        let frames = collect(&mut engine, 0, MS);
        assert_eq!(app_of(&frames[0].1), &[0xDE, 0xAD, 0xBE, 0xEF]);
        assert!(engine.signals(0)[0].signals.is_empty());
    }

    #[test]
    fn e2e_profile6_over_someip_header_and_payload_rb_019() {
        // RB-019: CRC over request ID..return code, length, counter, data, Data ID.
        let config = bound_cfg(r#","e2e":{"profile":"P06","dataId":"0x1234","headerOffset":0}"#);
        assert!(validate(&config).is_empty(), "{:?}", validate(&config));
        let mut engine = Engine::new(&config).unwrap();
        engine.start(0);
        let frames = collect(&mut engine, 2_600 * MS, 10 * MS);
        assert_eq!(frames.len(), 261);
        for (n, (_, f)) in frames.iter().enumerate() {
            let app = app_of(f);
            let data = &app[8..];
            let check = e2e::p06_check(data, 8, 0x1234).unwrap();
            assert!(check.crc_ok, "frame {n}");
            assert!(check.length_ok);
            assert_eq!(
                u16::from_be_bytes([data[10], data[11]]),
                20,
                "8 header + 12 payload"
            );
            assert_eq!(check.counter, (n % 256) as u8, "counter wraps 0xFF → 0x00");
        }
        // Hand-computed reference: the CRC input order is exactly
        // request ID .. return code | length | counter | data | Data ID.
        let app = app_of(&frames[0].1);
        let mut input = app[8..16].to_vec();
        input.extend_from_slice(&app[18..]);
        input.extend_from_slice(&[0x12, 0x34]);
        let crc = e2e::crc16_ccitt_false(0xFFFF, &input);
        assert_eq!(&app[16..18], &crc.to_be_bytes());
        // Wrong Data ID or a flipped payload bit fail.
        assert!(!e2e::p06_check(&app[8..], 8, 0x1235).unwrap().crc_ok);
    }

    #[test]
    fn set_signal_applies_next_send_and_carries_e2e_state_rb_020() {
        // RB-020
        let config = bound_cfg(r#","e2e":{"profile":"P06","dataId":"0x0042","headerOffset":0}"#);
        let mut engine = Engine::new(&config).unwrap();
        engine.start(0);
        let mut last = Vec::new();
        for t in 0..3 {
            engine.poll(t * 10 * MS, |f| {
                last = f.to_vec();
                Ok(())
            });
        }
        engine
            .set_signal(&config, 0, None, "Speed", &SignalInput::Number(3.0))
            .unwrap();
        engine
            .set_signal(
                &config,
                0,
                None,
                "Gear",
                &SignalInput::Label("Drive".into()),
            )
            .unwrap();
        engine.poll(30 * MS, |f| {
            last = f.to_vec();
            Ok(())
        });
        let (h, body) = someip::parse(app_of(&last)).unwrap();
        assert_eq!(h.session_id, 4, "session carried");
        assert_eq!(body[4], 3, "E2E counter carried");
        assert_eq!(&body[5..7], &[0x01, 0x2C], "3.0 / 0.01 = 300");
        assert_eq!(body[9], 3, "Drive");
        assert!(e2e::p06_check(&app_of(&last)[8..], 8, 0x42).unwrap().crc_ok);
        let view = &engine.signals(0)[0];
        let gear = view.signals.iter().find(|s| s.name == "Gear").unwrap();
        assert_eq!(gear.label.as_deref(), Some("Drive"));
        assert_eq!(view.signals[0].source, "e2e");
        // Out of range, unknown labels and E2E-owned signals are refused.
        let err = engine
            .set_signal(&config, 0, None, "Speed", &SignalInput::Number(1000.0))
            .unwrap_err();
        assert!(err.contains("0..=655.35 m/s"), "{err}");
        assert!(engine
            .set_signal(
                &config,
                0,
                None,
                "Gear",
                &SignalInput::Label("Reverse".into())
            )
            .is_err());
        assert!(engine
            .set_signal(&config, 0, None, "E2E_Counter", &SignalInput::Number(1.0))
            .is_err());
        assert_eq!(engine.status()[0].sent, 4);
    }

    #[test]
    fn container_pdu_signals_and_e2e_rb_019() {
        // RB-019: classic PDU in a SoAd container, E2E over the PDU itself.
        let config = cfg(
            r#"{"name":"c","node":"A","cycleMs":10,"dst":{"ip":"239.0.0.1","port":42000},"type":"pduContainer",
                "pdus":[{"id":"0x10","name":"Brake","payloadLength":8,
                         "signals":[{"name":"Pressure","byteOffset":5,"byteLen":2,"factor":0.1,"value":10}],
                         "e2e":{"profile":"P06","dataId":7}}]}"#,
        );
        assert!(validate(&config).is_empty(), "{:?}", validate(&config));
        let mut engine = Engine::new(&config).unwrap();
        engine.start(0);
        let frames = collect(&mut engine, 10 * MS, 10 * MS);
        let pdus = parse_pdu_container(app_of(&frames[1].1)).unwrap();
        let data = pdus[0].data;
        assert_eq!(&data[5..7], &[0, 100]);
        let check = e2e::p06_check(data, 0, 7).unwrap();
        assert!(check.crc_ok && check.length_ok);
        assert_eq!(check.counter, 1);
        engine
            .set_signal(&config, 0, None, "Pressure", &SignalInput::Number(2.5))
            .unwrap();
        assert_eq!(engine.signals(0)[0].signals[0].value, 2.5);
    }

    #[test]
    fn e2e_and_signal_problems_have_paths_rb_002() {
        // RB-002, RB-019
        let bad = bound_cfg(r#","e2e":{"profile":"P04","dataId":1}"#);
        let paths: Vec<String> = validate(&bad).into_iter().map(|p| p.path).collect();
        assert!(
            paths.contains(&"messages[0].e2e.profile".to_string()),
            "{paths:?}"
        );
        let overlap = cfg(
            r#"{"name":"u","node":"A","cycleMs":10,"dst":{"ip":"239.1.2.3","port":1},"type":"udp","payloadLength":6,
                "signals":[{"name":"X","byteOffset":3,"byteLen":2},{"name":"X","byteOffset":5,"byteLen":2}],
                "e2e":{"profile":"P06","dataId":"0x10000"}}"#,
        );
        let paths: Vec<String> = validate(&overlap).into_iter().map(|p| p.path).collect();
        for expected in [
            "messages[0].signals[0].byteOffset",
            "messages[0].signals[1].name",
            "messages[0].signals[1].byteOffset",
            "messages[0].e2e.dataId",
        ] {
            assert!(
                paths.contains(&expected.to_string()),
                "missing {expected} in {paths:?}"
            );
        }
    }

    #[test]
    fn udp_nm_layouts_and_named_signals_rb_021() {
        // RB-021: CBV at byte 0 with no node id; PNC bits as named signals.
        let config = cfg(
            r#"{"name":"nm","node":"A","cycleMs":100,"dst":{"ip":"239.0.0.255","port":30600},"type":"udpNm",
                "nidPosition":"off","cbvPosition":"byte0","controlBitVector":"0x40","userData":"00 00 00",
                "pnc":{"offset":1,"length":2,"names":{"9":"PNC_Chassis"}}},
               {"name":"nm2","node":"A","cycleMs":100,"dst":{"ip":"239.0.0.255","port":30601},"type":"udpNm",
                "nodeId":"0x21","nidPosition":"byte1","cbvPosition":"byte0","userData":"AA"}"#,
        );
        assert!(validate(&config).is_empty(), "{:?}", validate(&config));
        let mut engine = Engine::new(&config).unwrap();
        engine.start(0);
        let frames = collect(&mut engine, 0, MS);
        assert_eq!(app_of(&frames[0].1), &[0x40, 0, 0, 0]);
        assert_eq!(app_of(&frames[1].1), &[0x00, 0x21, 0xAA]);
        let names: Vec<String> = engine.signals(0)[0]
            .signals
            .iter()
            .map(|s| s.name.clone())
            .collect();
        assert_eq!(names[0], "ControlBitVector");
        assert!(!names.contains(&"NodeId".to_string()));
        assert_eq!(names.len(), 1 + 16);
        assert!(
            names.contains(&"PNC_Chassis".to_string()) && names.contains(&"PNC_15".to_string())
        );
        engine
            .set_signal(&config, 0, None, "PNC_Chassis", &SignalInput::Number(1.0))
            .unwrap();
        engine
            .set_signal(
                &config,
                0,
                None,
                "ControlBitVector",
                &SignalInput::Number(f64::from(0x41)),
            )
            .unwrap();
        engine
            .set_signal(
                &config,
                1,
                None,
                "NodeId",
                &SignalInput::Number(f64::from(0x22)),
            )
            .unwrap();
        engine.trigger(0, MS);
        engine.trigger(1, MS);
        let frames = collect(&mut engine, MS, MS);
        assert_eq!(
            app_of(&frames[0].1),
            &[0x41, 0, 0x02, 0],
            "PNC 9 = byte 2 bit 1"
        );
        assert_eq!(app_of(&frames[1].1), &[0x00, 0x22, 0xAA]);
        // Decode hints follow the layout (SP-023).
        let hints = DecodeHints::from_config(&config);
        assert_eq!(
            hints.nm_layout(30600, 30600),
            config::NmLayout {
                nid: None,
                cbv: Some(0)
            }
        );
        assert_eq!(
            hints.nm_layout(1, 30601),
            config::NmLayout {
                nid: Some(1),
                cbv: Some(0)
            }
        );
        assert_eq!(
            hints.nm_layout(1, 9),
            config::NmLayout {
                nid: Some(0),
                cbv: Some(1)
            }
        );
        // Shared byte and missing node id are refused.
        let bad = cfg(
            r#"{"name":"nm","node":"A","cycleMs":100,"dst":{"ip":"239.0.0.255","port":1},"type":"udpNm",
                "nidPosition":"byte1","cbvPosition":"byte1"}"#,
        );
        let paths: Vec<String> = validate(&bad).into_iter().map(|p| p.path).collect();
        assert!(
            paths.contains(&"messages[0].cbvPosition".to_string()),
            "{paths:?}"
        );
        assert!(
            paths.contains(&"messages[0].nodeId".to_string()),
            "{paths:?}"
        );
    }

    #[test]
    fn catalog_event_binds_and_adds_at_runtime_rb_022() {
        // RB-022: a catalog event becomes a sending, signal-bound SOME/IP event.
        let xml = include_str!("../../../catalog/sensor-fusion.arxml");
        let (catalog, _) = radeau_catalog::from_arxml(xml).unwrap();
        let json = serde_json::to_value(&catalog).unwrap();
        let service = &json["services"][0];
        let event = service["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["signals"].as_array().is_some_and(|s| !s.is_empty()))
            .unwrap();
        let opts = catalog_bind::BindOptions {
            name: None,
            node: "A".into(),
            cycle_ms: 20.0,
            dst: config::Destination {
                mac: None,
                ip: Some("239.9.9.9".into()),
                port: Some(30509),
            },
            src_port: None,
        };
        let (message, _notes) =
            catalog_bind::someip_event_from_catalog(service, event, &opts).unwrap();
        let mut config = cfg(
            r#"{"name":"other","node":"A","cycleMs":10,"dst":{"ip":"239.0.0.1","port":1},"type":"udp","payload":"01"}"#,
        );
        let mut engine = Engine::new(&config).unwrap();
        engine.start(0);
        config.messages.push(message.clone());
        let idx = engine.add(&config, 5 * MS).unwrap();
        assert_eq!(idx, 1);
        // Adding the same name twice is refused with a path.
        let mut dup = config.clone();
        dup.messages.push(message);
        assert!(engine.add(&dup, 5 * MS).is_err());
        let first = &engine.signals(1)[0];
        let sig = first
            .signals
            .iter()
            .find(|s| s.source == "signal")
            .unwrap()
            .clone();
        let target = f64::midpoint(sig.min, sig.max);
        engine
            .set_signal(&config, 1, None, &sig.name, &SignalInput::Number(target))
            .unwrap();
        let mut bound = Vec::new();
        let mut t = 0;
        while t <= 30 * MS {
            engine.poll(t, |f| {
                if f.len() > 50 {
                    bound.push(f.to_vec());
                }
                Ok(())
            });
            t += MS;
        }
        let first = bound.first().expect("the catalog event was sent");
        let app = app_of(first);
        let (h, body) = someip::parse(app).unwrap();
        let sid = service["serviceId"].as_u64().unwrap() as u16;
        assert_eq!(h.service_id, sid);
        let decoded = radeau_catalog::decode(
            &catalog.services[0]
                .events
                .iter()
                .find(|e| e.event_id == h.method_id)
                .unwrap()
                .signals,
            body,
        );
        let back = decoded.iter().find(|d| d.name == sig.name).unwrap();
        assert!(
            (back.scaled - target).abs() <= sig.step.max(1e-6),
            "trace decode {} vs set {target}",
            back.scaled
        );
    }

    #[test]
    fn catalog_bit_slices_bind_and_per_message_members_are_skipped_sp_022() {
        // SP-022, SP-035: the importer's MSB0 / Intel bit slices bind to
        // rest-bus signals that encode what the catalog decoder reads back;
        // members placed per message and strings are named and skipped.
        let xml = include_str!("../../../fixtures/arxml/adaptive-variable-size.arxml");
        let (catalog, _) = radeau_catalog::from_arxml(xml).unwrap();
        let json = serde_json::to_value(&catalog).unwrap();
        let opts = catalog_bind::BindOptions {
            name: None,
            node: "A".into(),
            cycle_ms: 20.0,
            dst: config::Destination {
                mac: None,
                ip: Some("239.9.9.9".into()),
                port: Some(30509),
            },
            src_port: None,
        };
        let want = [
            ("Mode", 5.0),
            ("Active", 1.0),
            ("Level", 6844.0),
            ("Temp", -1.5),
            ("Count", 200.0),
            ("Spare", 22.0),
            ("Speed", 4660.0),
            ("Odo", 100_000.0),
            ("Gear", 6.0),
            ("Torque", -100.0),
            ("Tail", 127.0),
        ];
        for (si, ei, bytes) in [
            (0, 1, "BD5E7AC8B0"),
            (1, 0, "3412A0860100C6397F"),
            (1, 1, "1234000186A06E707F"),
        ] {
            let service = &json["services"][si];
            let event = &service["events"][ei];
            let (mut message, notes) =
                catalog_bind::someip_event_from_catalog(service, event, &opts).unwrap();
            assert!(notes.is_empty(), "{notes:?}");
            let mut payload = vec![0u8; message.payload_length.unwrap()];
            for sig in &mut message.signals {
                sig.value = want.iter().find(|w| w.0 == sig.name).unwrap().1;
                sig.encode(&mut payload).unwrap();
            }
            let want_bytes: Vec<u8> = (0..bytes.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&bytes[i..i + 2], 16).unwrap())
                .collect();
            assert_eq!(payload, want_bytes, "{}", event["name"]);
            let signals = &catalog.services[si].events[ei].signals;
            for d in radeau_catalog::decode(signals, &payload) {
                let w = want.iter().find(|w| w.0 == d.name).unwrap().1;
                assert_eq!(d.scaled, w, "{}", d.name);
            }
        }
        let tracker = &json["services"][0];
        let (message, notes) =
            catalog_bind::someip_event_from_catalog(tracker, &tracker["events"][0], &opts).unwrap();
        let names: Vec<_> = message.signals.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Seq", "Tracks._ArrayLength"]);
        // Every member behind Tracks (80 of them) in one note, not 80.
        assert_eq!(
            notes,
            [
                "80 members placed per message behind or inside a variable-size member, skipped \
              (Tracks[0].Id, Tracks[0].Pos.X, Tracks[0].Pos.Y, …)"
            ]
        );
    }

    #[test]
    fn profile6_frames_match_the_independent_reference_rb_019() {
        // RB-019, SP-030: the RadarFront.Mode field notifier of the synthetic
        // chassis extract is E2E P06 protected. The frames the rest-bus sends
        // for it must equal, byte for byte, the SOME/IP messages that
        // fixtures/e2e/gen_p06_reference.py built from the profile's
        // specification with Python's own CRC-CCITT.
        let xml = include_str!("../../../fixtures/arxml/adaptive-chassis-extract.arxml");
        let (catalog, _) = radeau_catalog::from_arxml(xml).unwrap();
        let json = serde_json::to_value(&catalog).unwrap();
        let service = json["services"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["serviceId"] == 0x4D10)
            .unwrap();
        let event = service["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["eventId"] == 0x8010)
            .unwrap();
        let opts = catalog_bind::BindOptions {
            name: None,
            node: "A".into(),
            cycle_ms: 10.0,
            dst: config::Destination {
                mac: None,
                ip: Some("239.9.9.9".into()),
                port: Some(30501),
            },
            src_port: None,
        };
        let (message, notes) =
            catalog_bind::someip_event_from_catalog(service, event, &opts).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        let mut config = cfg("");
        config.messages.push(message);
        let mut engine = Engine::new(&config).unwrap();
        engine
            .set_signal(&config, 0, None, "Mode", &SignalInput::Number(2.0))
            .unwrap();
        engine.start(0);
        let mut sent = Vec::new();
        let mut t = 0;
        while t <= 25 * MS {
            engine.poll(t, |f| {
                sent.push(app_of(f).to_vec());
                Ok(())
            });
            t += MS;
        }
        let reference: Vec<Vec<u8>> = include_str!("../../../fixtures/e2e/p06-mode-notifier.hex")
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .map(|l| {
                l.split_whitespace()
                    .map(|b| u8::from_str_radix(b, 16).unwrap())
                    .collect()
            })
            .collect();
        assert_eq!(reference.len(), 3);
        let hex = |b: &[u8]| {
            b.iter()
                .map(|x| format!("{x:02X}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        for (i, want) in reference.iter().enumerate() {
            assert_eq!(hex(&sent[i]), hex(want), "message {i}");
            // And the receiving side agrees: RadEAU's own check and the
            // catalog decode of the same bytes.
            let (h, body) = someip::parse(&sent[i]).unwrap();
            assert_eq!((h.service_id, h.method_id), (0x4D10, 0x8010));
            let check = e2e::p06_check(&sent[i][8..], 8, 0x1D2E).unwrap();
            assert!(check.crc_ok && check.length_ok, "message {i}");
            let signals = &catalog.services[1].events[3].signals;
            let decoded = radeau_catalog::decode(signals, body);
            let get = |n: &str| decoded.iter().find(|d| d.name == n).unwrap();
            assert_eq!(get("E2E_Length").scaled, 14.0);
            assert_eq!(get("E2E_Counter").scaled, i as f64);
            assert_eq!(get("Mode").label.as_deref(), Some("kFarRange"));
        }
    }
}
