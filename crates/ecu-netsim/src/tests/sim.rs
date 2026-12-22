use super::*;
use crate::{
    frames::{arp_frame, event, icmpv6_checksum, router_solicitation, runt_frame},
    monitor::{fanout, record_bytes, Client, HANDSHAKE},
    sim::{run, PCAP_EPOCH_NS},
    udp_emit::udp_destination_and_payload,
};
use radeau_catalog::Catalog;
use radeau_proto::gptp;
use radeau_proto::{
    arp::{self, ArpPacket},
    ethernet::EthernetFrame,
    icmp::IcmpPacket,
    ipv4::{self, Ipv4Packet},
    ipv6::Ipv6Packet,
    someip,
    udp::UdpDatagram,
};
use std::{
    io::{BufRead, BufReader, Read},
    net::TcpStream,
};
use std::{
    net::{TcpListener, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::Duration,
};

fn accelerated_pcap(duration_seconds: u64, seed: u64, catalog: &Catalog) -> Vec<u8> {
    let mut writer = radeau_pcap::PcapWriter::new(Vec::new()).unwrap();
    generate_accelerated(duration_seconds, seed, catalog, &[], |record| {
        writer.write_record(PCAP_EPOCH_NS + record.time, &record.frame)
    })
    .unwrap();
    writer.into_inner()
}

#[test]
fn session_id_wrap_skips_zero_sp_003() {
    // SP-003
    assert_eq!(next_id(1), 2);
    assert_eq!(next_id(u16::MAX - 1), u16::MAX);
    assert_eq!(next_id(u16::MAX), 1);
}

#[test]
fn accelerated_capture_is_deterministic_and_covers_all_traffic() {
    // NS-001 NS-002
    let catalog =
        radeau_catalog::from_arxml(include_str!("../../../../catalog/sensor-fusion.arxml"))
            .map(|(catalog, _)| catalog)
            .expect("checked-in extract");
    assert_eq!(
        accelerated_pcap(10, 7, &catalog),
        accelerated_pcap(10, 7, &catalog)
    );

    let mut records = Vec::new();
    let count = generate_accelerated(10, 7, &catalog, &[], |record| {
        records.push(record);
        Ok(())
    })
    .unwrap();
    // 10 s at seed 7 with the periodic discovery exchanges (RS/RA every
    // 5 s land at 0, 5 and 10 s; NS/NA + mDNS at 0.1 s; DHCP at 0.2 s).
    // SP-033/SP-034/SP-020 demo traffic: 3 handshake segments, 50 TP
    // events of 5 segments, 101 TCP flushes (234 frames with their
    // ACKs) and one type/method-id mismatch. SD-007/SD-003: the 55
    // fixed offers became 195 lifecycle SD messages (offers, finds,
    // subscribes, acks) and 17 events fall before their first Ack.
    // PT-006: 31 gPTP frames a second (Pdelay both ways on 5 links,
    // Announce) and the Follow_Up of the Sync at 10 s falls past the end.
    assert_eq!(
        count,
        12_116 - 9_000 + 3 + 250 + 234 + 1 - 55 + 195 - 17 + 310 - 1
    );
    assert_eq!(records.len() as u64, count);
    assert!(records.windows(2).all(|pair| pair[0].time <= pair[1].time));
    assert_eq!(records.first().unwrap().time, 0);
    assert_eq!(records.last().unwrap().time, 10_000_000_000);

    let mut ports = [false; 6];
    let mut saw_arp = false;
    let mut saw_vlan_lidar = false;
    let mut saw_icmpv6 = false;
    let mut saw_runt = false;
    let mut avtp = 0;
    let mut lldp = 0;
    let mut ndp = [0; 4];
    let mut dhcp6 = 0;
    let mut mdns = 0;
    let mut dhcp4 = 0;
    let mut ntp = 0;
    let mut ptp_sync = 0;
    let mut ptp_announce = 0;
    let mut http = 0;
    let mut tls = 0;
    let (mut tp_segments, mut mismatches, mut someip_tcp) = (0, 0, 0);
    for record in records {
        ports[usize::from(record.port - 1)] = true;
        if record.frame.len() < 14 {
            saw_runt = record.port == 4 && record.frame == runt_frame();
            continue;
        }
        let ethernet = EthernetFrame::parse(&record.frame).unwrap();
        saw_arp |= ethernet.ethertype == radeau_proto::ethernet::ETHERTYPE_ARP;
        saw_vlan_lidar |=
            record.port == 3 && ethernet.vlan.map(|tag| (tag.vid, tag.pcp)) == Some((10, 5));
        saw_icmpv6 |= ethernet.ethertype == radeau_proto::ethernet::ETHERTYPE_IPV6;
        match ethernet.ethertype {
            radeau_proto::avtp::ETHERTYPE => {
                radeau_proto::avtp::parse(ethernet.payload).unwrap();
                avtp += 1;
            }
            radeau_proto::lldp::ETHERTYPE => {
                radeau_proto::lldp::parse(ethernet.payload).unwrap();
                lldp += 1;
            }
            radeau_proto::ethernet::ETHERTYPE_IPV6 => {
                let ip = Ipv6Packet::parse(ethernet.payload).unwrap();
                match ip.next_header {
                    58 => {
                        assert!(radeau_proto::icmpv6::checksum_ok(
                            &ip.src, &ip.dst, ip.payload
                        ));
                        match ip.payload[0] {
                            kind @ 133..=136 => ndp[usize::from(kind - 133)] += 1,
                            other => panic!("unexpected ICMPv6 type {other}"),
                        }
                    }
                    17 => {
                        let udp = UdpDatagram::parse(ip.payload).unwrap();
                        assert_eq!((udp.src_port, udp.dst_port), (546, 547));
                        dhcp6 += 1;
                    }
                    other => panic!("unexpected IPv6 next header {other}"),
                }
            }
            radeau_proto::ethernet::ETHERTYPE_IPV4 => {
                let ip = Ipv4Packet::parse(ethernet.payload).unwrap();
                match ip.protocol {
                    ipv4::PROTOCOL_UDP => {
                        let udp = UdpDatagram::parse(ip.payload).unwrap();
                        match (udp.src_port, udp.dst_port) {
                            (5353, 5353) => mdns += 1,
                            (67, 68) | (68, 67) => dhcp4 += 1,
                            (123, 49123) | (49123, 123) => ntp += 1,
                            (319, 319) => ptp_sync += 1,
                            (320, 320) => ptp_announce += 1,
                            _ => {
                                if let Ok((h, _)) = someip::parse(udp.payload) {
                                    tp_segments += usize::from(someip::is_tp(h.message_type));
                                    mismatches += usize::from(someip::type_mismatch(&h));
                                }
                            }
                        }
                    }
                    ipv4::PROTOCOL_TCP => {
                        let tcp = radeau_proto::tcp::TcpSegment::parse(ip.payload).unwrap();
                        match (tcp.src_port, tcp.dst_port) {
                            (80, _) | (_, 80) => http += 1,
                            (443, _) | (_, 443) => tls += 1,
                            (30510, _) | (_, 30510) => someip_tcp += 1,
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    assert!(ports.into_iter().all(|seen| seen));
    assert!(saw_arp && saw_vlan_lidar && saw_icmpv6 && saw_runt);
    assert_eq!(avtp, 1_001);
    assert_eq!(lldp, 1);
    // RS: the legacy 5 s cadence (5, 10 s) plus the discovery exchange
    // every 5 s (0, 5, 10 s); RA answers at 0.05 and 5.05 s (10.05 s is
    // past the window); NS/NA once at 0.1 s (15 s period).
    assert_eq!(ndp, [5, 2, 1, 1]);
    assert_eq!(dhcp6, 1);
    assert_eq!(mdns, 2);
    assert_eq!(dhcp4, 4);
    assert_eq!(ntp, 2);
    assert_eq!(ptp_sync, 11);
    assert_eq!(ptp_announce, 6);
    assert_eq!(http, 5);
    assert_eq!(tls, 5);
    // SP-033, SP-034, SP-020
    assert_eq!((tp_segments, mismatches, someip_tcp), (250, 1, 237));
}

#[test]
fn accelerated_capture_uses_epoch_plus_switch_time() {
    // PT-007
    let catalog =
        radeau_catalog::from_arxml(include_str!("../../../../catalog/sensor-fusion.arxml"))
            .map(|(catalog, _)| catalog)
            .expect("checked-in extract");
    let bytes = accelerated_pcap(0, 7, &catalog);
    let mut reader = radeau_pcap::PcapReader::new();
    reader.push(&bytes);
    reader.finish();
    let timestamps = (0..13)
        .map(|_| reader.next_record().unwrap().unwrap().ts_ns)
        .collect::<Vec<_>>();
    assert!(timestamps
        .into_iter()
        .all(|timestamp| timestamp == PCAP_EPOCH_NS));
}

#[test]
fn accelerated_gptp_and_switch_timestamps_match_shipped_cadence_pt_001_pt_004() {
    // PT-005 PT-007 (the SD cadence moved to sd_tests, SD-006/SD-007;
    // Pdelay and Announce cadence: tests/gptp.rs, PT-006)
    let catalog =
        radeau_catalog::from_arxml(include_str!("../../../../catalog/sensor-fusion.arxml"))
            .map(|(catalog, _)| catalog)
            .expect("checked-in extract");
    let mut records = Vec::new();
    generate_accelerated(1, 7, &catalog, &[], |record| {
        records.push(record);
        Ok(())
    })
    .unwrap();

    let mut sync_times = Vec::new();
    let mut follow_up_times = Vec::new();
    for record in &records {
        let encoded = record_bytes(record);
        assert_eq!(&encoded[4..12], &record.time.to_be_bytes());
        if record.frame.len() < 14 {
            continue;
        }
        let ethernet = EthernetFrame::parse(&record.frame).unwrap();
        if ethernet.ethertype == gptp::ETHERTYPE_GPTP {
            match gptp::parse(ethernet.payload).unwrap().msg_type {
                gptp::MSG_SYNC => sync_times.push(record.time),
                gptp::MSG_FOLLOW_UP => follow_up_times.push(record.time),
                gptp::MSG_PDELAY_REQ
                | gptp::MSG_PDELAY_RESP
                | gptp::MSG_PDELAY_RESP_FOLLOW_UP
                | gptp::MSG_ANNOUNCE => {}
                other => panic!("unexpected gPTP message type {other}"),
            }
        }
    }
    assert_eq!(
        sync_times,
        (0..=8).map(|tick| tick * 125_000_000).collect::<Vec<_>>()
    );
    // The Follow_Up leaves 50 µs after its Sync; the one of the Sync at
    // exactly 1 s falls past the export's end.
    assert_eq!(
        follow_up_times,
        sync_times[..8]
            .iter()
            .map(|t| t + 50_000)
            .collect::<Vec<_>>()
    );
}

#[test]
fn monitor_handshake_and_serialized_records() {
    // NS-001
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let running = Arc::new(AtomicBool::new(true));
    let stop = Arc::clone(&running);
    let worker = thread::spawn(move || {
        let catalog =
            radeau_catalog::from_arxml(include_str!("../../../../catalog/sensor-fusion.arxml"))
                .map(|(catalog, _)| catalog)
                .expect("checked-in extract");
        run(
            listener,
            &crate::scenario::Scenario::with(7, Vec::new()),
            stop,
            &catalog,
            None,
            None,
        )
    });
    let stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line, HANDSHAKE);
    let mut saw_event = false;
    let mut saw_offer = false;
    let mut saw_sync = false;
    let mut saw_follow_up = false;
    for _ in 0..256 {
        let mut len = [0; 4];
        reader.read_exact(&mut len).unwrap();
        let mut body = vec![0; u32::from_be_bytes(len) as usize];
        reader.read_exact(&mut body).unwrap();
        assert!(body.len() >= 13);
        // CN-001: version 2 names the bus; CAN frames have their own test.
        if body[11] == 1 {
            continue;
        }
        assert!((1..=6).contains(&u16::from_be_bytes([body[8], body[9]])));
        assert_eq!(body[10..13], [0, 0, 0]);

        if body[13..].len() < 14 {
            assert_eq!(&body[13..], runt_frame());
            continue;
        }
        let ethernet = EthernetFrame::parse(&body[13..]).unwrap();
        match ethernet.ethertype {
            radeau_proto::ethernet::ETHERTYPE_IPV4 => {
                let ip = Ipv4Packet::parse(ethernet.payload).unwrap();
                assert_eq!(
                    radeau_proto::internet_checksum(&[&ethernet.payload[..20]]),
                    0
                );
                if ip.protocol == ipv4::PROTOCOL_TCP {
                    let length = (ip.payload.len() as u16).to_be_bytes();
                    let pseudo = [
                        ip.src[0],
                        ip.src[1],
                        ip.src[2],
                        ip.src[3],
                        ip.dst[0],
                        ip.dst[1],
                        ip.dst[2],
                        ip.dst[3],
                        0,
                        ipv4::PROTOCOL_TCP,
                        length[0],
                        length[1],
                    ];
                    assert_eq!(radeau_proto::internet_checksum(&[&pseudo, ip.payload]), 0);
                    radeau_proto::tcp::TcpSegment::parse(ip.payload).unwrap();
                    continue;
                }
                assert_eq!(ip.protocol, ipv4::PROTOCOL_UDP);
                let pseudo = [
                    ip.src[0],
                    ip.src[1],
                    ip.src[2],
                    ip.src[3],
                    ip.dst[0],
                    ip.dst[1],
                    ip.dst[2],
                    ip.dst[3],
                    0,
                    ipv4::PROTOCOL_UDP,
                    ip.payload[4],
                    ip.payload[5],
                ];
                assert_eq!(radeau_proto::internet_checksum(&[&pseudo, ip.payload]), 0);
                let udp = UdpDatagram::parse(ip.payload).unwrap();
                if udp.src_port == diagnostic::DOIP_PORT || udp.dst_port == diagnostic::DOIP_PORT {
                    assert_eq!((udp.src_port, udp.dst_port), (13_400, 13_400));
                    assert_eq!(&udp.payload[..4], &[0x02, 0xfd, 0x00, 0x04]);
                    continue;
                }
                if matches!(
                    (udp.src_port, udp.dst_port),
                    (5353, 5353)
                        | (67, 68)
                        | (68, 67)
                        | (123, 49123)
                        | (49123, 123)
                        | (319, 319)
                        | (320, 320)
                ) {
                    continue;
                }
                let (someip, payload) = someip::parse(udp.payload).unwrap();
                if someip.service_id == someip::SD_SERVICE_ID {
                    assert_eq!((udp.src_port, udp.dst_port), (30490, 30490));
                    assert_eq!(someip.method_id, someip::SD_METHOD_ID);
                    assert_eq!(radeau_proto::sd::parse(payload).unwrap().entries[0].ttl, 3);
                    saw_offer = true;
                } else {
                    let expected = if someip.service_id == 0x1103 {
                        30501
                    } else {
                        30490
                    };
                    assert_eq!((udp.src_port, udp.dst_port), (expected, expected));
                    assert_eq!(someip.message_type, someip::MSG_NOTIFICATION);
                    assert_ne!(someip.method_id & 0x8000, 0);
                    saw_event = true;
                }
            }
            radeau_proto::ethernet::ETHERTYPE_IPV6 => {
                let ip = Ipv6Packet::parse(ethernet.payload).unwrap();
                match ip.next_header {
                    58 => assert!(radeau_proto::icmpv6::checksum_ok(
                        &ip.src, &ip.dst, ip.payload
                    )),
                    17 => {
                        let udp = UdpDatagram::parse(ip.payload).unwrap();
                        assert_eq!((udp.src_port, udp.dst_port), (546, 547));
                    }
                    other => panic!("unexpected IPv6 next header {other}"),
                }
            }
            gptp::ETHERTYPE_GPTP => match gptp::parse(ethernet.payload).unwrap().msg_type {
                gptp::MSG_SYNC => saw_sync = true,
                gptp::MSG_FOLLOW_UP => saw_follow_up = true,
                gptp::MSG_PDELAY_REQ
                | gptp::MSG_PDELAY_RESP
                | gptp::MSG_PDELAY_RESP_FOLLOW_UP
                | gptp::MSG_ANNOUNCE => {}
                other => panic!("unexpected gPTP message type {other}"),
            },
            radeau_proto::avtp::ETHERTYPE => {
                radeau_proto::avtp::parse(ethernet.payload).unwrap();
            }
            radeau_proto::lldp::ETHERTYPE => {
                radeau_proto::lldp::parse(ethernet.payload).unwrap();
            }
            radeau_proto::ethernet::ETHERTYPE_ARP => {
                ArpPacket::parse(ethernet.payload).unwrap();
            }
            other => panic!("unexpected EtherType {other:#06x}"),
        }
        if saw_event && saw_offer && saw_sync && saw_follow_up {
            break;
        }
    }
    assert!(saw_event && saw_offer && saw_sync && saw_follow_up);
    running.store(false, Ordering::Relaxed);
    worker.join().unwrap();
}

#[test]
fn monitor_queue_overflow_emits_gap_record_ns_003() {
    // NS-003
    let (tx, rx) = mpsc::sync_channel(1);
    tx.try_send(vec![0xaa]).unwrap();
    let mut clients = [Client {
        tx,
        dropped: 0,
        first: 0,
    }];
    let first = Record {
        time: 10,
        port: 1,
        frame: vec![0, 1, 2, 3],
    };
    fanout(&mut clients, first.clone());
    assert_eq!(clients[0].dropped, 1);
    assert_eq!(clients[0].first, first.time);

    assert_eq!(rx.recv().unwrap(), vec![0xaa]);
    fanout(
        &mut clients,
        Record {
            time: 25,
            port: 1,
            frame: vec![4, 5, 6, 7],
        },
    );
    let gap = rx.recv().unwrap();
    assert_eq!(&gap[..4], &23u32.to_be_bytes());
    assert_eq!(&gap[4..12], &first.time.to_be_bytes());
    assert_eq!(&gap[12..14], &0xffffu16.to_be_bytes());
    assert_eq!(gap[14], 0xff);
    assert_eq!(&gap[15..19], &1u32.to_be_bytes());
    assert_eq!(&gap[19..27], &15u64.to_be_bytes());
}

#[test]
fn event_payload_is_catalog_decodable_and_zero_tailed_sp_004_sp_005() {
    // SP-021 SP-005
    let catalog =
        radeau_catalog::from_arxml(include_str!("../../../../catalog/sensor-fusion.arxml"))
            .map(|(catalog, _)| catalog)
            .expect("checked-in extract");
    let mut noise = 7;
    let mut ident = 1;
    let wire = event(
        NODES[1],
        0x8001,
        10,
        &mut noise,
        &mut ident,
        &catalog,
        None,
        None,
        &[],
    );
    let ethernet = EthernetFrame::parse(&wire).expect("ethernet");
    let ip = Ipv4Packet::parse(ethernet.payload).expect("ipv4");
    let udp = UdpDatagram::parse(ip.payload).expect("udp");
    let (_, payload) = someip::parse(udp.payload).expect("someip");
    let event = catalog.event(0x1102, 0x8001).expect("radar event");
    let decoded = radeau_catalog::decode(&event.signals, payload);
    assert_eq!(decoded.len(), event.signals.len());
    assert!(decoded.iter().all(|signal| signal.scaled.is_finite()));
    let used = event
        .signals
        .iter()
        .map(|s| s.byte_offset + s.byte_len)
        .max()
        .unwrap_or(0);
    assert!(payload[used..].iter().all(|byte| *byte == 0));
}

#[test]
fn udp_destination_mapping_preserves_someip_payload_sp_008() {
    // SP-008
    let catalog =
        radeau_catalog::from_arxml(include_str!("../../../../catalog/sensor-fusion.arxml"))
            .map(|(catalog, _)| catalog)
            .expect("checked-in extract");
    let mut noise = 7;
    let mut ident = 1;

    let camera = event(
        NODES[0],
        0x8001,
        1,
        &mut noise,
        &mut ident,
        &catalog,
        None,
        None,
        &[],
    );
    let (port, payload) = udp_destination_and_payload(&camera).expect("camera UDP");
    assert_eq!(port, 30490);
    assert_eq!(someip::parse(payload).unwrap().0.service_id, 0x1101);

    let lidar = event(
        NODES[2],
        0x8001,
        1,
        &mut noise,
        &mut ident,
        &catalog,
        None,
        None,
        &[],
    );
    let (port, payload) = udp_destination_and_payload(&lidar).expect("VLAN lidar UDP");
    assert_eq!(port, 30501);
    assert_eq!(someip::parse(payload).unwrap().0.service_id, 0x1103);

    let mut lifecycle = sd_lifecycle::SdLifecycle::new(7, Vec::new());
    let lidar_offer = (0..200)
        .flat_map(|ms| lifecycle.frames_at(ms, &mut ident))
        .find(|scheduled| scheduled.port == 3)
        .expect("lidar SD offer")
        .frame;
    let (port, payload) = udp_destination_and_payload(&lidar_offer).expect("lidar SD UDP");
    assert_eq!(port, 30490);
    assert_eq!(
        someip::parse(payload).unwrap().0.service_id,
        someip::SD_SERVICE_ID
    );
    let mut domain = gptp_clock::GptpDomain::new(7, &[]);
    domain.tick(0);
    let sync = domain.due(u64::MAX).remove(0).frame;
    assert!(udp_destination_and_payload(&sync).is_none());
}

#[test]
fn udp_emitter_sends_payload_to_loopback_socket() {
    let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    receiver
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let destination_port = receiver.local_addr().unwrap().port();
    let mut emitter = UdpEmitter::new(Ipv4Addr::LOCALHOST).unwrap();
    let expected = b"SOME/IP payload bytes";
    emitter.send_datagram(0, destination_port, expected);

    let mut received = [0; 64];
    let (length, _) = receiver.recv_from(&mut received).unwrap();
    assert_eq!(&received[..length], expected);
    assert_eq!(emitter.would_block, 0);
}

#[test]
fn background_frames_and_lidar_wire_policy() {
    let request = arp_frame(NODES[2], NODES[4], false);
    let eth = EthernetFrame::parse(&request).unwrap();
    assert_eq!(eth.vlan.map(|v| (v.vid, v.pcp)), Some((10, 5)));
    assert_eq!(
        ArpPacket::parse(eth.payload).unwrap().opcode,
        arp::OPCODE_REQUEST
    );
    let reply = arp_frame(NODES[4], NODES[2], true);
    assert_eq!(
        ArpPacket::parse(EthernetFrame::parse(&reply).unwrap().payload)
            .unwrap()
            .opcode,
        arp::OPCODE_REPLY
    );
    let rs = router_solicitation();
    let eth = EthernetFrame::parse(&rs).unwrap();
    let ip = Ipv6Packet::parse(eth.payload).unwrap();
    assert_eq!(
        ip.src,
        [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0x52, 0x41, 0xff, 0xfe, 0x44, 0, 5]
    );
    assert_eq!(ip.next_header, 58);
    assert_eq!(IcmpPacket::parse(ip.payload).unwrap().icmp_type, 133);
    let mut pseudo = Vec::new();
    pseudo.extend_from_slice(&ip.src);
    pseudo.extend_from_slice(&ip.dst);
    pseudo.extend_from_slice(&(ip.payload.len() as u32).to_be_bytes());
    pseudo.extend_from_slice(&[0, 0, 0, 58]);
    assert_eq!(radeau_proto::internet_checksum(&[&pseudo, ip.payload]), 0);
    assert_eq!(
        runt_frame(),
        vec![0x02, 0x52, 0x41, 0x44, 0, 5, 0x02, 0x52, 0x41, 0x44]
    );
}

#[test]
fn icmpv6_checksum_matches_fixed_vector() {
    let src = [
        0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0x52, 0x41, 0xff, 0xfe, 0x44, 0, 5,
    ];
    let dst = [0xff, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
    let message = [133, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(icmpv6_checksum(src, dst, &message), 0x3c9c);
}

#[test]
fn au_034_inject_records_enter_the_switch_on_port_7_for_every_monitor_client() {
    // AU-034: RadEAU's node plane injects on the monitor connection; the
    // frame enters the switch on port 7 and reaches every monitor client.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let running = Arc::new(AtomicBool::new(true));
    let stop = Arc::clone(&running);
    let worker = thread::spawn(move || {
        let catalog =
            radeau_catalog::from_arxml(include_str!("../../../../catalog/sensor-fusion.arxml"))
                .map(|(catalog, _)| catalog)
                .expect("checked-in extract");
        run(
            listener,
            &crate::scenario::Scenario::with(7, Vec::new()),
            stop,
            &catalog,
            None,
            None,
        )
    });
    let connect = || {
        let stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, HANDSHAKE);
        reader
    };
    let mut injector = connect();
    let mut observer = connect();
    let mut frame = vec![0xff; 6];
    frame.extend_from_slice(&[0x02, 0, 0, 0, 0, 0x0a, 0x88, 0xb5]);
    frame.extend_from_slice(b"radeau-node-plane-inject");
    let mut record = Vec::new();
    record.extend_from_slice(&(11 + frame.len() as u32).to_be_bytes());
    record.extend_from_slice(&0u64.to_be_bytes());
    record.extend_from_slice(&0u16.to_be_bytes());
    record.push(0);
    record.extend_from_slice(&frame);
    std::io::Write::write_all(injector.get_mut(), &record).unwrap();
    let seen = |reader: &mut BufReader<TcpStream>| {
        for _ in 0..20_000 {
            let mut len = [0; 4];
            reader.read_exact(&mut len).unwrap();
            let mut body = vec![0; u32::from_be_bytes(len) as usize];
            reader.read_exact(&mut body).unwrap();
            if body.get(13..) == Some(&frame[..]) {
                return u16::from_be_bytes([body[8], body[9]]);
            }
        }
        panic!("injected frame never came back");
    };
    assert_eq!(seen(&mut observer), crate::monitor::INJECT_PORT);
    assert_eq!(seen(&mut injector), crate::monitor::INJECT_PORT);
    running.store(false, Ordering::Relaxed);
    worker.join().unwrap();
}

#[test]
fn au_034_inject_parser_skips_gap_and_control_records_and_rejects_bad_lengths() {
    let mut buf = Vec::new();
    // gap record
    buf.extend_from_slice(&23u32.to_be_bytes());
    buf.extend_from_slice(&[0; 8]);
    buf.extend_from_slice(&0xffffu16.to_be_bytes());
    buf.push(0xff);
    buf.extend_from_slice(&[0; 12]);
    assert_eq!(crate::monitor::next_inject(&mut buf), Some(Ok(None)));
    assert!(buf.is_empty());
    buf.extend_from_slice(&(11 + 20u32).to_be_bytes());
    buf.extend_from_slice(&[0; 8]);
    buf.extend_from_slice(&0u16.to_be_bytes());
    buf.push(0);
    assert_eq!(crate::monitor::next_inject(&mut buf), None);
    buf.extend_from_slice(&[7; 20]);
    assert_eq!(
        crate::monitor::next_inject(&mut buf),
        Some(Ok(Some(vec![7; 20])))
    );
    buf.extend_from_slice(&(1u32 << 20).to_be_bytes());
    assert_eq!(crate::monitor::next_inject(&mut buf), Some(Err(())));
}
