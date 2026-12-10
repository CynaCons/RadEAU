//! Minimal wall-clock-paced sensor-fusion simulator for RadEAU's monitor link.
//!
//! SOME/IP-SD runs the full server/client lifecycle (`sd_lifecycle`): events
//! of a service flow only after a subscriber's SubscribeAck. Pseudo-data
//! derives from the supplied seed; monitor clients use bounded, independent
//! writer queues.

mod diagnostic;
mod gptp_clock;
mod sd_lifecycle;
mod someip_transport;
mod standard_traffic;

use radeau_catalog::{BaseType, Catalog, Signal};
use radeau_proto::{
    arp::{self, ArpPacket},
    ethernet::{EthernetFrame, VlanTag},
    icmp::IcmpPacket,
    ipv4::{self, Ipv4Packet},
    ipv6::Ipv6Packet,
    someip,
    udp::UdpDatagram,
};
use std::{
    fs::File,
    io::{self, BufWriter, Write},
    net::{Ipv4Addr, TcpListener, UdpSocket},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

// NS-003: monitor clients have bounded writer queues; overflow is reported as a gap record.
const QUEUE: usize = 4096;
const PCAP_EPOCH_NS: u64 = 1_767_225_600_000_000_000;
// NS-001: generated traffic uses serialized Ethernet II / IPv4 / UDP builders with checksums.
// NS-004: wall-clock runtime uses scheduled event deadlines and a millisecond pacing loop.
const USAGE: &str = "usage: ecu-netsim [--monitor-port 5560] [--udp-target IP] [--seed N] [--write-pcap PATH --duration SECONDS] [--fault VERB:NODE@SECONDS]...\n\n--udp-target sends SOME/IP, SD, and DoIP discovery UDP payloads to IP in addition to the monitor link. The frame's UDP destination port is preserved. Raw-Ethernet traffic and DoIP TCP traffic remain monitor-only.\n--fault schedules a fault (repeatable): VERB is stop_offer, pause_node, reboot_node or clock_step (+500 us on the node's clock; not fusion, the gPTP grandmaster), NODE is camera, radar, lidar, dynamics or fusion, SECONDS counts from the start.";
const HANDSHAKE: &str = "{\"link\":\"ecu-netsim-monitor\",\"version\":1,\"scenario\":\"sensor-fusion\",\"ports\":[{\"id\":1,\"name\":\"camera\",\"ip\":\"10.42.0.11\"},{\"id\":2,\"name\":\"radar\",\"ip\":\"10.42.0.12\"},{\"id\":3,\"name\":\"lidar\",\"ip\":\"10.42.0.13\"},{\"id\":4,\"name\":\"dynamics\",\"ip\":\"10.42.0.14\"},{\"id\":5,\"name\":\"fusion\",\"ip\":\"10.42.0.20\"},{\"id\":6,\"name\":\"tester\",\"ip\":\"10.42.0.99\"}]}\n";

#[derive(Clone)]
struct Record {
    // PT-007: virtual switch timestamp in ns, serialized on the monitor link and pcap export.
    time: u64,
    port: u16,
    frame: Vec<u8>,
}
struct Client {
    tx: mpsc::SyncSender<Vec<u8>>,
    dropped: u32,
    first: u64,
}
#[derive(Clone, Copy)]
struct Node {
    port: u16,
    ip: [u8; 4],
    service: u16,
    cycle: u64,
    size: usize,
}
const NODES: [Node; 5] = [
    Node {
        port: 1,
        ip: [10, 42, 0, 11],
        service: 0x1101,
        cycle: 33,
        size: 128,
    },
    Node {
        port: 2,
        ip: [10, 42, 0, 12],
        service: 0x1102,
        cycle: 50,
        size: 96,
    },
    Node {
        port: 3,
        ip: [10, 42, 0, 13],
        service: 0x1103,
        cycle: 100,
        size: 160,
    },
    Node {
        port: 4,
        ip: [10, 42, 0, 14],
        service: 0x1104,
        cycle: 10,
        size: 48,
    },
    Node {
        port: 5,
        ip: [10, 42, 0, 20],
        service: 0x1201,
        cycle: 50,
        size: 144,
    },
];

struct Args {
    port: u16,
    udp_target: Option<Ipv4Addr>,
    seed: u64,
    write_pcap: Option<PathBuf>,
    duration_seconds: Option<u64>,
    faults: Vec<sd_lifecycle::Fault>,
}

fn main() {
    let args = match args() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2)
        }
    };
    let catalog =
        match radeau_catalog::from_arxml(include_str!("../../../catalog/sensor-fusion.arxml")) {
            Ok((catalog, _)) => catalog,
            Err(error) => {
                eprintln!("catalog load failed: {error}");
                std::process::exit(1)
            }
        };
    if let Some(path) = args.write_pcap {
        let duration = args.duration_seconds.expect("validated by args");
        match write_pcap(&path, duration, args.seed, &catalog, &args.faults) {
            Ok(frames) => {
                println!("wrote {frames} frames to {}", path.display());
                return;
            }
            Err(error) => {
                eprintln!("failed to write pcap: {error}");
                std::process::exit(1)
            }
        }
    }
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, args.port)) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("failed to bind monitor link: {e}");
            std::process::exit(1)
        }
    };
    let actual = listener.local_addr().map(|a| a.port()).unwrap_or(args.port);
    println!("monitor link listening on 127.0.0.1:{actual}");
    let udp = match args.udp_target.map(UdpEmitter::new).transpose() {
        Ok(udp) => udp,
        Err(error) => {
            eprintln!("failed to initialize UDP emission: {error}");
            std::process::exit(1)
        }
    };
    run(
        listener,
        args.seed,
        Arc::new(AtomicBool::new(true)),
        &catalog,
        udp,
        args.faults,
    );
}

fn args() -> Result<Args, String> {
    let mut port = 5560;
    let mut udp_target = None;
    let mut seed = 1;
    let mut write_pcap = None;
    let mut duration_seconds = None;
    let mut faults = Vec::new();
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        if flag == "--help" || flag == "-h" {
            println!("{USAGE}");
            std::process::exit(0)
        }
        if flag == "--version" || flag == "-V" {
            println!(
                "ecu-netsim {} (codec: {})",
                env!("CARGO_PKG_VERSION"),
                radeau_proto::CRATE_NAME
            );
            std::process::exit(0)
        }
        let value = it
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--monitor-port" => {
                port = value
                    .parse()
                    .map_err(|_| format!("invalid monitor port: {value}"))?
            }
            "--udp-target" => {
                udp_target = Some(
                    value
                        .parse()
                        .map_err(|_| format!("invalid UDP target IPv4 address: {value}"))?,
                )
            }
            "--seed" => {
                seed = value
                    .parse()
                    .map_err(|_| format!("invalid seed: {value}"))?
            }
            "--write-pcap" => write_pcap = Some(PathBuf::from(value)),
            "--fault" => faults.push(sd_lifecycle::parse_fault(&value)?),
            "--duration" => {
                duration_seconds = Some(
                    value
                        .parse()
                        .map_err(|_| format!("invalid duration in seconds: {value}"))?,
                )
            }
            _ => return Err(format!("unknown argument: {flag}; {USAGE}")),
        }
    }
    if write_pcap.is_some() != duration_seconds.is_some() {
        return Err("--write-pcap and --duration must be supplied together".into());
    }
    Ok(Args {
        port,
        udp_target,
        seed,
        write_pcap,
        duration_seconds,
        faults,
    })
}

fn write_pcap(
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

fn generate_accelerated<F>(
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

struct UdpEmitter {
    target: Ipv4Addr,
    sockets: Vec<UdpSocket>,
    doip_socket: UdpSocket,
    would_block: u64,
    other_error_reported: bool,
}

impl UdpEmitter {
    fn new(target: Ipv4Addr) -> io::Result<Self> {
        let mut sockets = Vec::with_capacity(NODES.len());
        for node in NODES {
            let preferred = source_port(node);
            let socket = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, preferred)) {
                Ok(socket) => socket,
                Err(error) => {
                    eprintln!(
                        "ECU {} could not bind UDP source port {preferred} ({error}); using an ephemeral port",
                        node.port
                    );
                    UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?
                }
            };
            socket.set_nonblocking(true)?;
            sockets.push(socket);
        }
        let doip_socket = bind_udp_source(diagnostic::DOIP_PORT, "DoIP entity")?;
        Ok(Self {
            target,
            sockets,
            doip_socket,
            would_block: 0,
            other_error_reported: false,
        })
    }

    fn send_record(&mut self, record: &Record) {
        let Some((source_port, destination_port, payload)) = udp_ports_and_payload(&record.frame)
        else {
            return;
        };
        if source_port == diagnostic::DOIP_PORT {
            self.send_doip_datagram(destination_port, payload);
            return;
        }
        let Some(index) = record.port.checked_sub(1).map(usize::from) else {
            return;
        };
        self.send_datagram(index, destination_port, payload);
    }

    fn send_datagram(&mut self, ecu_index: usize, destination_port: u16, payload: &[u8]) {
        let Some(socket) = self.sockets.get(ecu_index) else {
            return;
        };
        match socket.send_to(payload, (self.target, destination_port)) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.would_block = self.would_block.saturating_add(1);
            }
            Err(error) if !self.other_error_reported => {
                eprintln!("UDP emission failed: {error}; further send errors are suppressed");
                self.other_error_reported = true;
            }
            Err(_) => {}
        }
    }

    fn send_doip_datagram(&mut self, destination_port: u16, payload: &[u8]) {
        match self
            .doip_socket
            .send_to(payload, (self.target, destination_port))
        {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.would_block = self.would_block.saturating_add(1);
            }
            Err(error) if !self.other_error_reported => {
                eprintln!("UDP emission failed: {error}; further send errors are suppressed");
                self.other_error_reported = true;
            }
            Err(_) => {}
        }
    }
}

fn bind_udp_source(preferred: u16, label: &str) -> io::Result<UdpSocket> {
    let socket = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, preferred)) {
        Ok(socket) => socket,
        Err(error) => {
            eprintln!(
                "{label} could not bind UDP source port {preferred} ({error}); using an ephemeral port"
            );
            UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?
        }
    };
    socket.set_nonblocking(true)?;
    Ok(socket)
}

fn source_port(node: Node) -> u16 {
    if node.port == 3 {
        30501
    } else {
        30490
    }
}

#[cfg(test)]
fn udp_destination_and_payload(frame: &[u8]) -> Option<(u16, &[u8])> {
    udp_ports_and_payload(frame).map(|(_, destination, payload)| (destination, payload))
}

fn udp_ports_and_payload(frame: &[u8]) -> Option<(u16, u16, &[u8])> {
    let ethernet = EthernetFrame::parse(frame).ok()?;
    if ethernet.ethertype != radeau_proto::ethernet::ETHERTYPE_IPV4 {
        return None;
    }
    let ip = Ipv4Packet::parse(ethernet.payload).ok()?;
    if ip.protocol != ipv4::PROTOCOL_UDP {
        return None;
    }
    let udp = UdpDatagram::parse(ip.payload).ok()?;
    Some((udp.src_port, udp.dst_port, udp.payload))
}

fn emit(clients: &mut [Client], udp: &mut Option<UdpEmitter>, record: Record) {
    fanout(clients, record.clone());
    if let Some(udp) = udp {
        udp.send_record(&record);
    }
}

fn run(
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

fn accept(listener: &TcpListener, clients: &mut Vec<Client>) {
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                // The writer owns every potentially blocking operation.  In
                // particular, a peer that does not read its handshake cannot
                // delay either the virtual switch or other monitor clients.
                let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(QUEUE);
                if tx.try_send(HANDSHAKE.as_bytes().to_vec()).is_ok() {
                    thread::spawn(move || {
                        while let Ok(bytes) = rx.recv() {
                            if stream.write_all(&bytes).is_err() {
                                break;
                            }
                        }
                    });
                    clients.push(Client {
                        tx,
                        dropped: 0,
                        first: 0,
                    });
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
            Err(_) => return,
        }
    }
}
fn fanout(clients: &mut [Client], record: Record) {
    for c in clients {
        if c.dropped != 0 {
            match c
                .tx
                .try_send(gap(c.first, c.dropped, record.time.saturating_sub(c.first)))
            {
                Ok(()) => c.dropped = 0,
                Err(mpsc::TrySendError::Full(_)) => {
                    c.dropped = c.dropped.saturating_add(1);
                    continue;
                }
                Err(mpsc::TrySendError::Disconnected(_)) => continue,
            }
        }
        match c.tx.try_send(record_bytes(&record)) {
            Ok(()) => (),
            Err(mpsc::TrySendError::Full(_)) => {
                if c.dropped == 0 {
                    c.first = record.time;
                }
                c.dropped = c.dropped.saturating_add(1)
            }
            Err(mpsc::TrySendError::Disconnected(_)) => (),
        }
    }
}
fn record_bytes(r: &Record) -> Vec<u8> {
    // PT-007: monitor records carry the virtual switch timestamp in ns.
    let mut out = Vec::new();
    out.extend_from_slice(&(11 + r.frame.len() as u32).to_be_bytes());
    out.extend_from_slice(&r.time.to_be_bytes());
    out.extend_from_slice(&r.port.to_be_bytes());
    out.push(0);
    out.extend_from_slice(&r.frame);
    out
}
fn gap(time: u64, dropped: u32, span: u64) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&23u32.to_be_bytes());
    out.extend_from_slice(&time.to_be_bytes());
    out.extend_from_slice(&0xffffu16.to_be_bytes());
    out.push(0xff);
    out.extend_from_slice(&dropped.to_be_bytes());
    out.extend_from_slice(&span.to_be_bytes());
    out
}
fn ns(start: Instant) -> u64 {
    start.elapsed().as_nanos().min(u64::MAX as u128) as u64
}
fn next_id(v: u16) -> u16 {
    // SP-003: simulator SOME/IP session ids wrap 0xFFFF -> 1; zero is skipped.
    if v == u16::MAX {
        1
    } else {
        v + 1
    }
}
fn next_noise(state: &mut u64) -> u8 {
    *state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
    (*state >> 32) as u8
}

/// Encodes only catalog-defined signal bytes; the fixed frame-size tail remains
/// zero except for the PT-003 sample stamp (PTP-corrected node time) in its
/// last 8 bytes when `stamp` is given. The seed only affects bounded latency
/// jitter, never arbitrary bytes.
fn event(
    node: Node,
    method: u16,
    session: u16,
    rng: &mut u64,
    ident: &mut u16,
    catalog: &Catalog,
    stamp: Option<u64>,
) -> Vec<u8> {
    // NS-001: simulator events are fully serialized Ethernet II / IPv4 / UDP frames.
    let mut payload = vec![0u8; node.size];
    if let Some(event) = catalog.event(node.service, method) {
        let phase = session as f64 / 20.0;
        for signal in &event.signals {
            let physical = waveform(signal, phase, rng);
            encode_signal(signal, physical, &mut payload);
        }
    }
    if let Some(stamp) = stamp {
        gptp_clock::write_stamp(&mut payload, stamp);
    }
    let mut message = Vec::new();
    someip::build(
        &someip::SomeIpHeader {
            service_id: node.service,
            method_id: method,
            length: 0,
            client_id: node.port,
            session_id: session,
            protocol_version: 1,
            interface_version: 1,
            message_type: someip::MSG_NOTIFICATION,
            return_code: 0,
        },
        &payload,
        &mut message,
    );
    ip_frame(node, [255; 4], &message, ident)
}

fn waveform(signal: &Signal, phase: f64, rng: &mut u64) -> f64 {
    let sine = phase.sin();
    match signal.name.as_str() {
        "SegmentId" | "ShapePoints" => (phase * 20.0).floor().rem_euclid(4096.0),
        "SpeedLimit" => [50.0, 80.0, 100.0, 130.0][(phase / 5.0).floor().rem_euclid(4.0) as usize],
        "Curvature" => 0.002 * sine,
        "Gradient" => 3.0 * phase.cos(),
        "HorizonLength" => 1500.0 + 500.0 * sine,
        n if n.contains("Count") => (8.0 + (phase / 3.0).floor()).rem_euclid(80.0),
        "FrameCounter" => (phase * 20.0).floor().rem_euclid(u16::MAX as f64),
        "PointCount" => 12_000.0 + 2_000.0 * sine,
        "QualityMean" | "MeanIntensity" => 75.0 + 15.0 * sine,
        n if n.contains("Range") => 30.0 + 20.0 * sine,
        n if n.contains("Speed") => {
            if n == "VehicleSpeed" {
                20.0 + 8.0 * sine
            } else {
                -2.0 + 4.0 * sine
            }
        }
        "YawRate" => 0.15 * sine,
        "AccelX" => 1.2 * sine,
        "ExposureTime" => 8.0 + sine,
        "InputLatencyCam" => 20.0 + (next_noise(rng) % 11) as f64 * 0.1,
        "MatchedTracks" => 25.0 + 4.0 * sine,
        "UnmatchedTracks" => 2.0 + (phase.cos() + 1.0),
        _ => 0.0,
    }
}

fn encode_signal(signal: &Signal, physical: f64, payload: &mut [u8]) {
    // Whole-byte fields at a fixed offset only (no bit slices, no members
    // placed per message, no strings).
    if signal.factor == 0.0
        || signal.bits.is_some()
        || !signal.steps.is_empty()
        || signal.byte_len != signal.base.byte_len()
    {
        return;
    }
    let raw = ((physical - signal.offset) / signal.factor).round();
    let end = signal.byte_offset.saturating_add(signal.byte_len);
    let Some(out) = payload.get_mut(signal.byte_offset..end) else {
        return;
    };
    match signal.base {
        BaseType::U8 => out.copy_from_slice(&[(raw.clamp(0.0, u8::MAX as f64)) as u8]),
        BaseType::U16 => {
            out.copy_from_slice(&((raw.clamp(0.0, u16::MAX as f64)) as u16).to_be_bytes())
        }
        BaseType::U32 => {
            out.copy_from_slice(&((raw.clamp(0.0, u32::MAX as f64)) as u32).to_be_bytes())
        }
        BaseType::U64 => out.copy_from_slice(&((raw.max(0.0)) as u64).to_be_bytes()),
        BaseType::I8 => {
            out.copy_from_slice(&[(raw.clamp(i8::MIN as f64, i8::MAX as f64)) as i8 as u8])
        }
        BaseType::S16 => out
            .copy_from_slice(&((raw.clamp(i16::MIN as f64, i16::MAX as f64)) as i16).to_be_bytes()),
        BaseType::I32 => out
            .copy_from_slice(&((raw.clamp(i32::MIN as f64, i32::MAX as f64)) as i32).to_be_bytes()),
        BaseType::I64 => out.copy_from_slice(&(raw as i64).to_be_bytes()),
        BaseType::F32 => out.copy_from_slice(&(raw as f32).to_be_bytes()),
        BaseType::F64 => out.copy_from_slice(&raw.to_be_bytes()),
        BaseType::Bool => out.copy_from_slice(&[u8::from(raw != 0.0)]),
        BaseType::String => {}
    }
}
fn ip_frame(node: Node, dst: [u8; 4], message: &[u8], ident: &mut u16) -> Vec<u8> {
    let dmac = [1, 0, 0x5e, dst[1] & 0x7f, dst[2], dst[3]];
    ip_frame_to(node, dst, dmac, message, ident)
}
/// SD-003: a unicast SD message (Subscribe / Ack) goes to the peer's MAC.
fn ip_frame_to(
    node: Node,
    dst: [u8; 4],
    dmac: [u8; 6],
    message: &[u8],
    ident: &mut u16,
) -> Vec<u8> {
    let mut udp = Vec::new();
    let port = if node.port == 3 && message.get(..2) != Some(&someip::SD_SERVICE_ID.to_be_bytes()) {
        30501
    } else {
        30490
    };
    UdpDatagram::build(node.ip, dst, port, port, message, &mut udp);
    let mut ip = Vec::new();
    Ipv4Packet::build(
        node.ip,
        dst,
        ipv4::PROTOCOL_UDP,
        *ident,
        64,
        0,
        &udp,
        &mut ip,
    );
    *ident = next_id(*ident);
    let mut out = Vec::new();
    let smac = node_mac(node);
    if node.port == 3 {
        EthernetFrame::build_tagged(
            dmac,
            smac,
            VlanTag {
                pcp: 5,
                dei: false,
                vid: 10,
            },
            radeau_proto::ethernet::ETHERTYPE_IPV4,
            &ip,
            &mut out,
        );
    } else {
        EthernetFrame::build(
            dmac,
            smac,
            radeau_proto::ethernet::ETHERTYPE_IPV4,
            &ip,
            &mut out,
        );
    }
    out
}
fn node_mac(node: Node) -> [u8; 6] {
    [2, 0x52, 0x41, 0x44, 0, node.port as u8]
}
fn arp_frame(sender: Node, target: Node, reply: bool) -> Vec<u8> {
    let mut payload = Vec::new();
    ArpPacket::build(
        &ArpPacket {
            hw_type: arp::HTYPE_ETHERNET,
            proto_type: arp::PTYPE_IPV4,
            hw_len: 6,
            proto_len: 4,
            opcode: if reply {
                arp::OPCODE_REPLY
            } else {
                arp::OPCODE_REQUEST
            },
            sender_mac: node_mac(sender),
            sender_ip: sender.ip,
            target_mac: if reply { node_mac(target) } else { [0; 6] },
            target_ip: target.ip,
        },
        &mut payload,
    );
    let dst = if reply { node_mac(target) } else { [0xff; 6] };
    let mut out = Vec::new();
    if sender.port == 3 {
        EthernetFrame::build_tagged(
            dst,
            node_mac(sender),
            VlanTag {
                pcp: 5,
                dei: false,
                vid: 10,
            },
            radeau_proto::ethernet::ETHERTYPE_ARP,
            &payload,
            &mut out,
        )
    } else {
        EthernetFrame::build(
            dst,
            node_mac(sender),
            radeau_proto::ethernet::ETHERTYPE_ARP,
            &payload,
            &mut out,
        )
    }
    out
}
fn router_solicitation() -> Vec<u8> {
    let mac = node_mac(NODES[4]);
    let src = [
        0xfe,
        0x80,
        0,
        0,
        0,
        0,
        0,
        0,
        mac[0] ^ 0x02,
        mac[1],
        mac[2],
        0xff,
        0xfe,
        mac[3],
        mac[4],
        mac[5],
    ];
    let dst = [0xff, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
    let mut icmp = Vec::new();
    IcmpPacket::build(133, 0, 0, [0; 4], &[], &mut icmp);
    let sum = icmpv6_checksum(src, dst, &icmp);
    icmp[2..4].copy_from_slice(&sum.to_be_bytes());
    let mut ip = Vec::new();
    Ipv6Packet::build(src, dst, 58, 255, &icmp, &mut ip);
    let mut out = Vec::new();
    EthernetFrame::build(
        [0x33, 0x33, 0, 0, 0, 2],
        mac,
        radeau_proto::ethernet::ETHERTYPE_IPV6,
        &ip,
        &mut out,
    );
    out
}

fn icmpv6_checksum(src: [u8; 16], dst: [u8; 16], message: &[u8]) -> u16 {
    let length = (message.len() as u32).to_be_bytes();
    let next_header = [0, 0, 0, 58];
    radeau_proto::internet_checksum(&[&src, &dst, &length, &next_header, message])
}

fn runt_frame() -> Vec<u8> {
    let mut header = Vec::new();
    EthernetFrame::build(
        node_mac(NODES[4]),
        node_mac(NODES[3]),
        radeau_proto::ethernet::ETHERTYPE_IPV4,
        &[],
        &mut header,
    );
    header.truncate(10);
    header
}
#[cfg(test)]
mod tests {
    use super::*;
    use radeau_proto::gptp;
    use std::{
        io::{BufRead, BufReader, Read},
        net::TcpStream,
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
            radeau_catalog::from_arxml(include_str!("../../../catalog/sensor-fusion.arxml"))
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
            radeau_catalog::from_arxml(include_str!("../../../catalog/sensor-fusion.arxml"))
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
            radeau_catalog::from_arxml(include_str!("../../../catalog/sensor-fusion.arxml"))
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
                radeau_catalog::from_arxml(include_str!("../../../catalog/sensor-fusion.arxml"))
                    .map(|(catalog, _)| catalog)
                    .expect("checked-in extract");
            run(listener, 7, stop, &catalog, None, Vec::new())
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
            assert!(body.len() >= 11);
            assert!((1..=6).contains(&u16::from_be_bytes([body[8], body[9]])));
            assert_eq!(body[10], 0);

            if body[11..].len() < 14 {
                assert_eq!(&body[11..], runt_frame());
                continue;
            }
            let ethernet = EthernetFrame::parse(&body[11..]).unwrap();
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
                    if udp.src_port == diagnostic::DOIP_PORT
                        || udp.dst_port == diagnostic::DOIP_PORT
                    {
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
            radeau_catalog::from_arxml(include_str!("../../../catalog/sensor-fusion.arxml"))
                .map(|(catalog, _)| catalog)
                .expect("checked-in extract");
        let mut noise = 7;
        let mut ident = 1;
        let wire = event(NODES[1], 0x8001, 10, &mut noise, &mut ident, &catalog, None);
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
            radeau_catalog::from_arxml(include_str!("../../../catalog/sensor-fusion.arxml"))
                .map(|(catalog, _)| catalog)
                .expect("checked-in extract");
        let mut noise = 7;
        let mut ident = 1;

        let camera = event(NODES[0], 0x8001, 1, &mut noise, &mut ident, &catalog, None);
        let (port, payload) = udp_destination_and_payload(&camera).expect("camera UDP");
        assert_eq!(port, 30490);
        assert_eq!(someip::parse(payload).unwrap().0.service_id, 0x1101);

        let lidar = event(NODES[2], 0x8001, 1, &mut noise, &mut ident, &catalog, None);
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
}

// SD-002..SD-007 lifecycle tests (kept last: code after a test attribute counts as test code).
#[cfg(test)]
#[path = "tests/sd_lifecycle.rs"]
mod sd_tests;

// PT-002, PT-003, PT-006, NV-003 gPTP tests.
#[cfg(test)]
#[path = "tests/gptp.rs"]
mod gptp_tests;
