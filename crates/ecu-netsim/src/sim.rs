//! The simulation loops: accelerated (pcap export, tests) and wall-clock
//! (monitor link).

use crate::can_bus::message_names;
use crate::{
    can_bus::{CanBus, CHANNELS},
    classic_traffic,
    control::{self, Call, RpcError},
    diagnostic,
    faults::SwitchFaults,
    frames::{arp_frame, event, next_id, node_mac, router_solicitation, runt_frame},
    gptp_clock::{self, GM},
    monitor::{accept, fanout, fanout_can, handshake, Client, Record, INJECT_PORT},
    scenario::Scenario,
    sd_lifecycle::{self, Fault, NODE_NAMES},
    someip_transport, standard_traffic,
    topology::{NODES, PORT_NAMES, SERVICE_NAMES},
    udp_emit::UdpEmitter,
};
use radeau_catalog::Catalog;
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{self, BufWriter},
    net::TcpListener,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

// NS-004: wall-clock runtime uses scheduled event deadlines and a millisecond pacing loop.

/// The fusion ECU in `NODES`.
const FUSION: usize = 4;
/// The dynamics ECU in `NODES`: the CAN gateway.
const DYNAMICS: usize = 3;

pub(crate) const PCAP_EPOCH_NS: u64 = 1_767_225_600_000_000_000;

pub(crate) fn write_pcap(
    path: &PathBuf,
    duration_seconds: u64,
    scenario: &Scenario,
    catalog: &Catalog,
) -> io::Result<u64> {
    let file = File::create(path)?;
    let mut writer = radeau_pcap::PcapWriter::new(BufWriter::new(file))?;
    let frames = generate(duration_seconds, scenario, catalog, |record| {
        writer.write_record(PCAP_EPOCH_NS.saturating_add(record.time), &record.frame)
    })?;
    writer.flush()?;
    Ok(frames)
}

/// The built-in scenario with `seed` and `faults`, accelerated.
#[cfg(test)]
pub(crate) fn generate_accelerated<F>(
    duration_seconds: u64,
    seed: u64,
    catalog: &Catalog,
    faults: &[Fault],
    emit: F,
) -> io::Result<u64>
where
    F: FnMut(Record) -> io::Result<()>,
{
    generate(
        duration_seconds,
        &Scenario::with(seed, faults.to_vec()),
        catalog,
        emit,
    )
}

pub(crate) fn generate<F>(
    duration_seconds: u64,
    scenario: &Scenario,
    catalog: &Catalog,
    mut emit: F,
) -> io::Result<u64>
where
    F: FnMut(Record) -> io::Result<()>,
{
    let seed = scenario.seed;
    let faults = &scenario.faults;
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
    let mut classic = classic_traffic::ClassicTraffic::new(scenario.classic);
    let mut transport = someip_transport::SomeIpTransport::new(seed);
    let mut lifecycle = sd_lifecycle::SdLifecycle::new(seed, faults.to_vec());
    let mut ptp = gptp_clock::GptpDomain::new(seed, faults);
    let mut plane = SwitchFaults::new(faults);
    let duration_ns = duration_ms.saturating_mul(1_000_000);
    // NS-005: every frame crosses the switch, where the switch faults act.
    let mut send = |plane: &mut SwitchFaults, record: Record| -> io::Result<()> {
        for held in plane.release(record.time) {
            emit(held)?;
            frames += 1;
        }
        if let Some(record) = plane.pass(record) {
            emit(record)?;
            frames += 1;
        }
        Ok(())
    };

    // All periods are integral milliseconds. Events at exactly the requested
    // duration are included, matching a clock advanced to that instant.
    for time_ms in 0..=duration_ms {
        let time = time_ms.saturating_mul(1_000_000);
        plane.tick(time_ms);
        for scheduled in diagnostic.frames_at(time_ms, &mut ident) {
            send(
                &mut plane,
                Record {
                    time,
                    port: scheduled.port,
                    frame: scheduled.frame,
                },
            )?;
        }
        for scheduled in standard.frames_at(time_ms, &mut ident) {
            send(
                &mut plane,
                Record {
                    time,
                    port: scheduled.port,
                    frame: scheduled.frame,
                },
            )?;
        }
        for scheduled in classic.frames_at(time_ms, &mut ident) {
            send(
                &mut plane,
                Record {
                    time,
                    port: scheduled.port,
                    frame: scheduled.frame,
                },
            )?;
        }
        // SD-002/SD-003/SD-007: discovery first, so an Ack precedes the
        // events of the same millisecond.
        for scheduled in lifecycle.frames_at(time_ms, &mut ident) {
            send(
                &mut plane,
                Record {
                    time,
                    port: scheduled.port,
                    frame: scheduled.frame,
                },
            )?;
        }
        let allowed = |node: usize| lifecycle.events_allowed(node, time_ms);
        for scheduled in transport.frames_at(time_ms, &mut ident, catalog, allowed) {
            send(
                &mut plane,
                Record {
                    time,
                    port: scheduled.port,
                    frame: scheduled.frame,
                },
            )?;
        }
        for (i, node) in NODES.iter().enumerate() {
            if time_ms % scenario.cycles[i] == 0 && lifecycle.events_allowed(i, time_ms) {
                let session = sessions[i];
                let stamp = ptp.sample_stamp_ns(i, time);
                let fused =
                    (i == FUSION).then(|| plane.inputs.fuse(time, &scenario.cycles, catalog));
                send(
                    &mut plane,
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
                            fused.as_ref(),
                            &[],
                        ),
                    },
                )?;
                sessions[i] = next_id(session);
            }
        }
        if time_ms % 1000 == 0 && lifecycle.events_allowed(4, time_ms) {
            let session = sessions[4];
            let fused = plane.inputs.fuse(time, &scenario.cycles, catalog);
            send(
                &mut plane,
                Record {
                    time,
                    port: 5,
                    frame: event(
                        NODES[4],
                        0x8002,
                        session,
                        &mut rng,
                        &mut ident,
                        catalog,
                        None,
                        Some(&fused),
                        &[],
                    ),
                },
            )?;
            sessions[4] = next_id(session);
        }
        if time_ms != 0 && time_ms % 2000 == 0 {
            let asker = NODES[arp_node];
            send(
                &mut plane,
                Record {
                    time,
                    port: asker.port,
                    frame: arp_frame(asker, NODES[4], false),
                },
            )?;
            send(
                &mut plane,
                Record {
                    time,
                    port: 5,
                    frame: arp_frame(NODES[4], asker, true),
                },
            )?;
            arp_node = (arp_node + 1) % 4;
        }
        if time_ms != 0 && time_ms % 5000 == 0 {
            send(
                &mut plane,
                Record {
                    time,
                    port: 5,
                    frame: router_solicitation(),
                },
            )?;
        }
        if time_ms != 0 && time_ms % 10_000 == 0 {
            send(
                &mut plane,
                Record {
                    time,
                    port: 4,
                    frame: runt_frame(),
                },
            )?;
        }
        // PT-002/PT-005/PT-006: the gPTP domain last, so its sub-millisecond
        // stamps keep the stream monotonic.
        ptp.tick(time_ms);
        let limit = (time + 999_999).min(duration_ns);
        for timed in ptp.due(limit) {
            send(
                &mut plane,
                Record {
                    time: timed.time,
                    port: timed.port,
                    frame: timed.frame,
                },
            )?;
        }
    }
    Ok(frames)
}

/// NS-005: one frame through the switch (and its faults) to the monitor
/// clients and the UDP emitter; held events due by then go first.
pub(crate) fn emit(
    clients: &mut [Client],
    udp: &mut Option<UdpEmitter>,
    plane: &mut SwitchFaults,
    record: Record,
) {
    let released = plane.release(record.time);
    for record in released.into_iter().chain(plane.pass(record)) {
        fanout(clients, record.clone());
        // AU-034: injected frames stay on the virtual switch, never a socket.
        if let Some(udp) = udp.as_mut().filter(|_| record.port != INJECT_PORT) {
            udp.send_record(&record);
        }
    }
}

pub(crate) fn run(
    listener: TcpListener,
    scenario: &Scenario,
    running: Arc<AtomicBool>,
    catalog: &Catalog,
    mut udp: Option<UdpEmitter>,
    control: Option<control::ControlLink>,
) {
    let seed = scenario.seed;
    let faults = scenario.faults.clone();
    let mut plane = SwitchFaults::new(
        &faults
            .iter()
            .copied()
            .filter(|f| !f.kind.is_can())
            .collect::<Vec<_>>(),
    );
    let mut applied: Vec<Value> = Vec::new();
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    // NS-007: monitor clients learn where the control channel is.
    let handshake = handshake(control.as_ref().and_then(|c| c.announce));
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
    let mut classic = classic_traffic::ClassicTraffic::new(scenario.classic);
    let mut transport = someip_transport::SomeIpTransport::new(seed);
    let mut ptp = gptp_clock::GptpDomain::new(seed, &faults);
    let mut lifecycle = sd_lifecycle::SdLifecycle::new(seed, faults.clone());
    // CN-040: the CAN buses run on the monitor link only (a pcap export
    // stays one Ethernet interface).
    let mut bus = CanBus::new(&faults);
    let mut diagnostic_ms = 0u64;
    // AU-034: frames injected by monitor clients (RadEAU's node plane).
    let (inject_tx, inject_rx) = mpsc::sync_channel::<Vec<u8>>(crate::monitor::QUEUE);
    while running.load(Ordering::Relaxed) {
        accept(&listener, &mut clients, &inject_tx, &handshake);
        while let Ok(frame) = inject_rx.try_recv() {
            emit(
                &mut clients,
                &mut udp,
                &mut plane,
                Record {
                    time: ns(start),
                    port: INJECT_PORT,
                    frame,
                },
            );
        }
        // NS-005: control-channel calls, faults applied at the next millisecond.
        if let Some(control) = &control {
            while let Ok(request) = control.calls.try_recv() {
                let mut sim = Live {
                    scenario,
                    ms: diagnostic_ms,
                    lifecycle: &mut lifecycle,
                    ptp: &mut ptp,
                    plane: &mut plane,
                    bus: &mut bus,
                    applied: &mut applied,
                };
                let _ = request.reply.send(sim.answer(request.call));
            }
        }
        let now = Instant::now();
        let elapsed_ms = start.elapsed().as_millis().min(u64::MAX as u128) as u64;
        while diagnostic_ms <= elapsed_ms {
            plane.tick(diagnostic_ms);
            for scheduled in diagnostic.frames_at(diagnostic_ms, &mut ident) {
                emit(
                    &mut clients,
                    &mut udp,
                    &mut plane,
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
                    &mut plane,
                    Record {
                        time: diagnostic_ms.saturating_mul(1_000_000),
                        port: scheduled.port,
                        frame: scheduled.frame,
                    },
                );
            }
            for scheduled in classic.frames_at(diagnostic_ms, &mut ident) {
                emit(
                    &mut clients,
                    &mut udp,
                    &mut plane,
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
                    &mut plane,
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
                    &mut plane,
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
                    &mut plane,
                    Record {
                        time: timed.time,
                        port: timed.port,
                        frame: timed.frame,
                    },
                );
            }
            for (channel, frame) in bus.frames_at(diagnostic_ms) {
                fanout_can(
                    &mut clients,
                    diagnostic_ms.saturating_mul(1_000_000),
                    channel,
                    &frame,
                );
            }
            diagnostic_ms = diagnostic_ms.saturating_add(1);
        }
        let now_ms = diagnostic_ms.saturating_sub(1);
        for (i, node) in NODES.iter().enumerate() {
            if now >= next[i] && !lifecycle.events_allowed(i, now_ms) {
                // SD-003: no subscriber holds an Ack, the cycle passes silently.
                next[i] += Duration::from_millis(scenario.cycles[i]);
            } else if now >= next[i] {
                let session = sessions[i];
                let time = ns(start);
                let stamp = ptp.sample_stamp_ns(i, time);
                let fused =
                    (i == FUSION).then(|| plane.inputs.fuse(time, &scenario.cycles, catalog));
                emit(
                    &mut clients,
                    &mut udp,
                    &mut plane,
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
                            fused.as_ref(),
                            if i == DYNAMICS { bus.gateway() } else { &[] },
                        ),
                    },
                );
                sessions[i] = next_id(sessions[i]);
                next[i] += Duration::from_millis(scenario.cycles[i]);
            }
        }
        if now >= fusion_stats_at && !lifecycle.events_allowed(4, now_ms) {
            fusion_stats_at += Duration::from_secs(1);
        } else if now >= fusion_stats_at {
            let session = sessions[4];
            let time = ns(start);
            let fused = plane.inputs.fuse(time, &scenario.cycles, catalog);
            emit(
                &mut clients,
                &mut udp,
                &mut plane,
                Record {
                    time,
                    port: 5,
                    frame: event(
                        NODES[4],
                        0x8002,
                        session,
                        &mut rng,
                        &mut ident,
                        catalog,
                        None,
                        Some(&fused),
                        &[],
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
                &mut plane,
                Record {
                    time: ns(start),
                    port: asker.port,
                    frame: arp_frame(asker, NODES[4], false),
                },
            );
            emit(
                &mut clients,
                &mut udp,
                &mut plane,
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
                &mut plane,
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
                &mut plane,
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

/// NS-005: the live simulation as the control channel sees it.
struct Live<'a> {
    scenario: &'a Scenario,
    /// The next simulated millisecond: where a fault lands.
    ms: u64,
    lifecycle: &'a mut sd_lifecycle::SdLifecycle,
    ptp: &'a mut gptp_clock::GptpDomain,
    plane: &'a mut SwitchFaults,
    bus: &'a mut CanBus,
    applied: &'a mut Vec<Value>,
}

/// Faults kept in `scenario_status`.
const APPLIED_KEPT: usize = 64;

fn target(fault: &Fault) -> Value {
    match fault.kind {
        sd_lifecycle::FaultKind::StopOffer
        | sd_lifecycle::FaultKind::ResumeOffer
        | sd_lifecycle::FaultKind::DropEvents { .. }
        | sd_lifecycle::FaultKind::DelayEvents { .. } => json!({
            "service": format!("0x{:04x}", NODES[fault.node].service),
            "serviceName": SERVICE_NAMES[fault.node],
        }),
        sd_lifecycle::FaultKind::LinkFlap { .. } => json!({
            "port": fault.node + 1,
            "portName": PORT_NAMES[fault.node],
        }),
        sd_lifecycle::FaultKind::CanMissing { .. }
        | sd_lifecycle::FaultKind::CanStuck { .. }
        | sd_lifecycle::FaultKind::CanCycle { .. } => {
            json!({ "message": message_names()[fault.node] })
        }
        sd_lifecycle::FaultKind::CanErrorBurst { .. } => {
            json!({ "channel": fault.node.min(CHANNELS - 1) })
        }
        _ => json!({ "node": NODE_NAMES[fault.node] }),
    }
}

fn fault_json(fault: &Fault) -> Value {
    let mut v = target(fault);
    v["verb"] = json!(fault.kind.verb());
    v["atMs"] = json!(fault.at_ms);
    match fault.kind {
        sd_lifecycle::FaultKind::DropEvents { count } => v["count"] = json!(count),
        sd_lifecycle::FaultKind::DelayEvents {
            delay_ms,
            duration_ms,
        } => {
            v["ms"] = json!(delay_ms);
            v["durationMs"] = json!(duration_ms);
        }
        sd_lifecycle::FaultKind::ClockStep { ns } => v["us"] = json!(ns as f64 / 1000.0),
        sd_lifecycle::FaultKind::ClockDrift { ppb } => v["ppm"] = json!(ppb as f64 / 1000.0),
        sd_lifecycle::FaultKind::LinkFlap { ms } => v["ms"] = json!(ms),
        sd_lifecycle::FaultKind::CanMissing { duration_ms }
        | sd_lifecycle::FaultKind::CanStuck { duration_ms } => v["durationMs"] = json!(duration_ms),
        sd_lifecycle::FaultKind::CanCycle {
            cycle_ms,
            duration_ms,
        } => {
            v["ms"] = json!(cycle_ms);
            v["durationMs"] = json!(duration_ms);
        }
        sd_lifecycle::FaultKind::CanErrorBurst { count } => v["count"] = json!(count),
        _ => {}
    }
    v
}

impl Live<'_> {
    fn answer(&mut self, call: Call) -> Result<Value, RpcError> {
        let now = self.ms.saturating_sub(1);
        match call {
            Call::Fault { kind, node } => {
                let fault = Fault {
                    kind,
                    node,
                    at_ms: self.ms,
                };
                if kind.is_can() {
                    self.bus.inject(fault);
                } else {
                    self.lifecycle.inject(fault);
                    self.ptp.inject(fault);
                    self.plane.inject(fault);
                }
                let v = fault_json(&fault);
                self.applied.push(v.clone());
                if self.applied.len() > APPLIED_KEPT {
                    self.applied.remove(0);
                }
                Ok(v)
            }
            Call::Status => {
                let c = self.plane.counters;
                Ok(json!({
                    "scenario": self.scenario.name,
                    "version": self.scenario.version,
                    "seed": self.scenario.seed,
                    "mode": "realtime",
                    "running": true,
                    "timeMs": now,
                    "nodes": NODES.len(),
                    "faultsApplied": self.applied,
                    "faultsScheduled": self.plane.pending().iter().chain(self.bus.pending()).map(fault_json).collect::<Vec<_>>(),
                    "counters": {
                        "eventsDropped": c.events_dropped,
                        "eventsDelayed": c.events_delayed,
                        "framesLostLinkFlap": c.lost_link_flap,
                        "framesLostPaused": c.lost_paused,
                    },
                }))
            }
            Call::NodesList => {
                let t = now.saturating_mul(1_000_000);
                let nodes: Vec<Value> = (0..NODES.len())
                    .map(|i| {
                        let node = NODES[i];
                        let sd = self.lifecycle.state(i, now);
                        let (offset, silent) = self.ptp.node_clock(i, t);
                        let mac = node_mac(node)
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect::<Vec<_>>()
                            .join(":");
                        json!({
                            "name": NODE_NAMES[i],
                            "port": node.port,
                            "ip": std::net::Ipv4Addr::from(node.ip).to_string(),
                            "mac": mac,
                            "service": format!("0x{:04x}", node.service),
                            "serviceName": SERVICE_NAMES[i],
                            "state": if self.plane.paused(i) || sd.paused { "paused" } else { "running" },
                            "gptp": if i == GM { "grandmaster" } else if silent { "silent" } else { "slave" },
                            "clockOffsetNs": offset.round(),
                        })
                    })
                    .collect();
                Ok(json!({ "nodes": nodes }))
            }
            Call::ServicesList => {
                let t = now.saturating_mul(1_000_000);
                let services: Vec<Value> = (0..NODES.len())
                    .map(|i| {
                        let sd = self.lifecycle.state(i, now);
                        let (drop_left, delay_ms) = self.plane.service_faults(i, t);
                        json!({
                            "service": format!("0x{:04x}", NODES[i].service),
                            "name": SERVICE_NAMES[i],
                            "node": NODE_NAMES[i],
                            "instance": 1,
                            "offering": sd.offering && !sd.paused,
                            "eventsFlowing": sd.events_flowing,
                            "cycleMs": self.scenario.cycles[i],
                            "subscribers": sd.subscribers.iter().map(|(client, eventgroup)| json!({
                                "client": NODE_NAMES[*client],
                                "eventgroup": eventgroup,
                            })).collect::<Vec<_>>(),
                            "dropEventsLeft": drop_left,
                            "delayMs": delay_ms,
                        })
                    })
                    .collect();
                Ok(json!({ "services": services }))
            }
        }
    }
}
