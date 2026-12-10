//! The simulation loops: accelerated (pcap export, tests) and wall-clock
//! (monitor link).

use crate::{
    diagnostic,
    frames::{arp_frame, event, next_id, router_solicitation, runt_frame},
    gptp_clock,
    monitor::{accept, fanout, Client, Record},
    sd_lifecycle, someip_transport, standard_traffic,
    topology::NODES,
    udp_emit::UdpEmitter,
};
use radeau_catalog::Catalog;
use std::{
    fs::File,
    io::{self, BufWriter},
    net::TcpListener,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

// NS-004: wall-clock runtime uses scheduled event deadlines and a millisecond pacing loop.

pub(crate) const PCAP_EPOCH_NS: u64 = 1_767_225_600_000_000_000;

pub(crate) fn write_pcap(
    path: &PathBuf,
    duration_seconds: u64,
    seed: u64,
    catalog: &Catalog,
    faults: &[sd_lifecycle::Fault],
) -> io::Result<u64> {
    let file = File::create(path)?;
    let mut writer = radeau_pcap::PcapWriter::new(BufWriter::new(file))?;
    let frames = generate_accelerated(duration_seconds, seed, catalog, faults, |record| {
        writer.write_record(PCAP_EPOCH_NS.saturating_add(record.time), &record.frame)
    })?;
    writer.flush()?;
    Ok(frames)
}

pub(crate) fn generate_accelerated<F>(
    duration_seconds: u64,
    seed: u64,
    catalog: &Catalog,
    faults: &[sd_lifecycle::Fault],
    mut emit: F,
) -> io::Result<u64>
where
    F: FnMut(Record) -> io::Result<()>,
{
    // NS-002: accelerated mode advances a virtual millisecond clock and seeded state only.
    let duration_ms = duration_seconds
        .checked_mul(1000)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "duration is too large"))?;
    // SP-003: per-ECU SOME/IP session streams share next_id wrap semantics.
    let mut sessions = [1u16; 5];
    let mut rng = seed;
    let mut ident = 1u16;
    let mut arp_node = 0usize;
    let mut frames = 0u64;
    let mut diagnostic = diagnostic::DiagnosticSession::default();
    let mut standard = standard_traffic::StandardTraffic::default();
    let mut transport = someip_transport::SomeIpTransport::new(seed);
    let mut lifecycle = sd_lifecycle::SdLifecycle::new(seed, faults.to_vec());
    let mut ptp = gptp_clock::GptpDomain::new(seed, faults);
    let duration_ns = duration_ms.saturating_mul(1_000_000);
    let mut send = |record: Record| -> io::Result<()> {
        emit(record)?;
        frames += 1;
        Ok(())
    };

    // All periods are integral milliseconds. Events at exactly the requested
    // duration are included, matching a clock advanced to that instant.
    for time_ms in 0..=duration_ms {
        let time = time_ms.saturating_mul(1_000_000);
        for scheduled in diagnostic.frames_at(time_ms, &mut ident) {
            send(Record {
                time,
                port: scheduled.port,
                frame: scheduled.frame,
            })?;
        }
        for scheduled in standard.frames_at(time_ms, &mut ident) {
            send(Record {
                time,
                port: scheduled.port,
                frame: scheduled.frame,
            })?;
        }
        // SD-002/SD-003/SD-007: discovery first, so an Ack precedes the
        // events of the same millisecond.
        for scheduled in lifecycle.frames_at(time_ms, &mut ident) {
            send(Record {
                time,
                port: scheduled.port,
                frame: scheduled.frame,
            })?;
        }
        let allowed = |node: usize| lifecycle.events_allowed(node, time_ms);
        for scheduled in transport.frames_at(time_ms, &mut ident, catalog, allowed) {
            send(Record {
                time,
                port: scheduled.port,
                frame: scheduled.frame,
            })?;
        }
        for (i, node) in NODES.iter().enumerate() {
            if time_ms % node.cycle == 0 && lifecycle.events_allowed(i, time_ms) {
                let session = sessions[i];
                let stamp = ptp.sample_stamp_ns(i, time);
                send(Record {
                    time,
                    port: node.port,
                    frame: event(
                        *node,
                        0x8001,
                        session,
                        &mut rng,
                        &mut ident,
                        catalog,
                        Some(stamp),
                    ),
                })?;
                sessions[i] = next_id(session);
            }
        }
        if time_ms % 1000 == 0 && lifecycle.events_allowed(4, time_ms) {
            let session = sessions[4];
            send(Record {
                time,
                port: 5,
                frame: event(
                    NODES[4], 0x8002, session, &mut rng, &mut ident, catalog, None,
                ),
            })?;
            sessions[4] = next_id(session);
        }
        if time_ms != 0 && time_ms % 2000 == 0 {
            let asker = NODES[arp_node];
            send(Record {
                time,
                port: asker.port,
                frame: arp_frame(asker, NODES[4], false),
            })?;
            send(Record {
                time,
                port: 5,
                frame: arp_frame(NODES[4], asker, true),
            })?;
            arp_node = (arp_node + 1) % 4;
        }
        if time_ms != 0 && time_ms % 5000 == 0 {
            send(Record {
                time,
                port: 5,
                frame: router_solicitation(),
            })?;
        }
        if time_ms != 0 && time_ms % 10_000 == 0 {
            send(Record {
                time,
                port: 4,
                frame: runt_frame(),
            })?;
        }
        // PT-002/PT-005/PT-006: the gPTP domain last, so its sub-millisecond
        // stamps keep the stream monotonic.
        ptp.tick(time_ms);
        let limit = (time + 999_999).min(duration_ns);
        for timed in ptp.due(limit) {
            send(Record {
                time: timed.time,
                port: timed.port,
                frame: timed.frame,
            })?;
        }
    }
    Ok(frames)
}

pub(crate) fn emit(clients: &mut [Client], udp: &mut Option<UdpEmitter>, record: Record) {
    fanout(clients, record.clone());
    if let Some(udp) = udp {
        udp.send_record(&record);
    }
}

pub(crate) fn run(
    listener: TcpListener,
    seed: u64,
    running: Arc<AtomicBool>,
    catalog: &Catalog,
    mut udp: Option<UdpEmitter>,
    faults: Vec<sd_lifecycle::Fault>,
) {
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    let start = Instant::now();
    let mut clients = Vec::new();
    let mut next = NODES.map(|_| start);
    let mut fusion_stats_at = start;
    let mut arp_at = start + Duration::from_secs(2);
    let mut router_at = start + Duration::from_secs(5);
    let mut runt_at = start + Duration::from_secs(10);
    let mut arp_node = 0usize;
    let mut sessions = [1u16; 5];
    let mut rng = seed;
    let mut ident = 1;
    let mut diagnostic = diagnostic::DiagnosticSession::default();
    let mut standard = standard_traffic::StandardTraffic::default();
    let mut transport = someip_transport::SomeIpTransport::new(seed);
    let mut ptp = gptp_clock::GptpDomain::new(seed, &faults);
    let mut lifecycle = sd_lifecycle::SdLifecycle::new(seed, faults);
    let mut diagnostic_ms = 0u64;
    while running.load(Ordering::Relaxed) {
        accept(&listener, &mut clients);
        let now = Instant::now();
        let elapsed_ms = start.elapsed().as_millis().min(u64::MAX as u128) as u64;
        while diagnostic_ms <= elapsed_ms {
            for scheduled in diagnostic.frames_at(diagnostic_ms, &mut ident) {
                emit(
                    &mut clients,
                    &mut udp,
                    Record {
                        time: diagnostic_ms.saturating_mul(1_000_000),
                        port: scheduled.port,
                        frame: scheduled.frame,
                    },
                );
            }
            for scheduled in standard.frames_at(diagnostic_ms, &mut ident) {
                emit(
                    &mut clients,
                    &mut udp,
                    Record {
                        time: diagnostic_ms.saturating_mul(1_000_000),
                        port: scheduled.port,
                        frame: scheduled.frame,
                    },
                );
            }
            for scheduled in lifecycle.frames_at(diagnostic_ms, &mut ident) {
                emit(
                    &mut clients,
                    &mut udp,
                    Record {
                        time: diagnostic_ms.saturating_mul(1_000_000),
                        port: scheduled.port,
                        frame: scheduled.frame,
                    },
                );
            }
            let allowed = |node: usize| lifecycle.events_allowed(node, diagnostic_ms);
            for scheduled in transport.frames_at(diagnostic_ms, &mut ident, catalog, allowed) {
                emit(
                    &mut clients,
                    &mut udp,
                    Record {
                        time: diagnostic_ms.saturating_mul(1_000_000),
                        port: scheduled.port,
                        frame: scheduled.frame,
                    },
                );
            }
            // PT-002/PT-005/PT-006: the gPTP domain, in reference time.
            ptp.tick(diagnostic_ms);
            for timed in ptp.due(diagnostic_ms.saturating_mul(1_000_000) + 999_999) {
                emit(
                    &mut clients,
                    &mut udp,
                    Record {
                        time: timed.time,
                        port: timed.port,
                        frame: timed.frame,
                    },
                );
            }
            diagnostic_ms = diagnostic_ms.saturating_add(1);
        }
        let now_ms = diagnostic_ms.saturating_sub(1);
        for (i, node) in NODES.iter().enumerate() {
            if now >= next[i] && !lifecycle.events_allowed(i, now_ms) {
                // SD-003: no subscriber holds an Ack, the cycle passes silently.
                next[i] += Duration::from_millis(node.cycle);
            } else if now >= next[i] {
                let session = sessions[i];
                let time = ns(start);
                let stamp = ptp.sample_stamp_ns(i, time);
                emit(
                    &mut clients,
                    &mut udp,
                    Record {
                        time,
                        port: node.port,
                        frame: event(
                            *node,
                            0x8001,
                            session,
                            &mut rng,
                            &mut ident,
                            catalog,
                            Some(stamp),
                        ),
                    },
                );
                sessions[i] = next_id(sessions[i]);
                next[i] += Duration::from_millis(node.cycle);
            }
        }
        if now >= fusion_stats_at && !lifecycle.events_allowed(4, now_ms) {
            fusion_stats_at += Duration::from_secs(1);
        } else if now >= fusion_stats_at {
            let session = sessions[4];
            emit(
                &mut clients,
                &mut udp,
                Record {
                    time: ns(start),
                    port: 5,
                    frame: event(
                        NODES[4], 0x8002, session, &mut rng, &mut ident, catalog, None,
                    ),
                },
            );
            sessions[4] = next_id(sessions[4]);
            fusion_stats_at += Duration::from_secs(1);
        }
        if now >= arp_at {
            let asker = NODES[arp_node];
            emit(
                &mut clients,
                &mut udp,
                Record {
                    time: ns(start),
                    port: asker.port,
                    frame: arp_frame(asker, NODES[4], false),
                },
            );
            emit(
                &mut clients,
                &mut udp,
                Record {
                    time: ns(start),
                    port: 5,
                    frame: arp_frame(NODES[4], asker, true),
                },
            );
            arp_node = (arp_node + 1) % 4;
            arp_at += Duration::from_secs(2);
        }
        if now >= router_at {
            emit(
                &mut clients,
                &mut udp,
                Record {
                    time: ns(start),
                    port: 5,
                    frame: router_solicitation(),
                },
            );
            router_at += Duration::from_secs(5);
        }
        if now >= runt_at {
            emit(
                &mut clients,
                &mut udp,
                Record {
                    time: ns(start),
                    port: 4,
                    frame: runt_frame(),
                },
            );
            runt_at += Duration::from_secs(10);
        }
        // Wall-clock mode is paced by the scheduled event deadlines and a 1 ms sleep.
        thread::sleep(Duration::from_millis(1));
    }
    if let Some(udp) = udp {
        eprintln!(
            "UDP emission dropped {} datagrams because the socket would block",
            udp.would_block
        );
    }
}

pub(crate) fn ns(start: Instant) -> u64 {
    start.elapsed().as_nanos().min(u64::MAX as u128) as u64
}
