//! Minimal wall-clock-paced sensor-fusion simulator for RadEAU's monitor link.
//!
//! A library so the desktop app can run it in-process for the one-click demo
//! (DM-001, [`spawn_embedded`]); the `ecu-netsim` binary calls [`cli_main`].
//!
//! SOME/IP-SD runs the full server/client lifecycle (`sd_lifecycle`): events
//! of a service flow only after a subscriber's SubscribeAck. Pseudo-data
//! derives from the supplied seed; monitor clients use bounded, independent
//! writer queues.

mod can_bus;
/// The schedule of the simulated CAN buses, for tests that check against it.
pub use can_bus::CanBus;

mod classic_traffic;
mod cli;
mod control;
mod diagnostic;
mod faults;
mod frames;
mod fusion;
mod gptp_clock;
mod monitor;
mod scenario;
mod sd_lifecycle;
mod sim;
mod someip_transport;
mod standard_traffic;
mod topology;
mod udp_emit;

// Crate-root paths the protocol modules use (`crate::NODES`, `crate::ip_frame`, ...).
pub(crate) use frames::{encode_signal, ip_frame, ip_frame_to, next_id, node_mac, waveform};
#[cfg(test)]
pub(crate) use monitor::Record;
#[cfg(test)]
pub(crate) use sim::generate_accelerated;
pub(crate) use topology::{Node, NODES};

use cli::args;
use scenario::Scenario;
use sim::{run, write_pcap};
use std::{
    net::{Ipv4Addr, SocketAddr, TcpListener},
    sync::{atomic::AtomicBool, Arc},
};
use udp_emit::UdpEmitter;

/// The `ecu-netsim` command line (NS-001..NS-006).
pub fn cli_main() {
    let args = match args() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2)
        }
    };
    let catalog = match builtin_catalog() {
        Ok(catalog) => catalog,
        Err(error) => {
            eprintln!("catalog load failed: {error}");
            std::process::exit(1)
        }
    };
    // NS-006: the scenario file (the built-in one by default), then the
    // command line's seed and faults on top.
    let mut scenario = match &args.scenario {
        Some(path) => match Scenario::load(path) {
            Ok(scenario) => scenario,
            Err(error) => {
                eprintln!("invalid scenario: {error}");
                std::process::exit(2)
            }
        },
        None => Scenario::builtin(),
    };
    if let Some(seed) = args.seed {
        scenario.seed = seed;
    }
    scenario.faults.extend(args.faults.iter().copied());
    scenario.classic = args.classic;
    if let Some(path) = args.write_pcap {
        let duration = args.duration_seconds.expect("validated by args");
        match write_pcap(&path, duration, &scenario, &catalog) {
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
    // NS-005: the control channel.
    // NS-005: the control channel. A port already in use (a second
    // simulator) leaves the simulator running without one.
    let control = args.control.as_ref().and_then(|config| {
        match TcpListener::bind(SocketAddr::new(config.bind, config.port)) {
            Ok(listener) => {
                let bound = listener
                    .local_addr()
                    .map(|a| a.to_string())
                    .unwrap_or_default();
                println!("control channel listening on {bound}");
                Some(control::start(listener, config.clone()))
            }
            Err(e) => {
                eprintln!(
                    "control channel unavailable on {}:{} ({e}); running without it (choose one with --control-port)",
                    config.bind, config.port
                );
                None
            }
        }
    });
    println!(
        "scenario {} (version {}, seed {}, {} scheduled faults)",
        scenario.name,
        scenario.version,
        scenario.seed,
        scenario.faults.len()
    );
    run(
        listener,
        &scenario,
        Arc::new(AtomicBool::new(true)),
        &catalog,
        udp,
        control,
    );
}

/// The sensor-fusion ARXML the simulator's payloads follow (the same file
/// RadEAU embeds as its default catalog).
pub const BUILTIN_ARXML: &str = include_str!("../../../catalog/sensor-fusion.arxml");

fn builtin_catalog() -> Result<radeau_catalog::Catalog, String> {
    radeau_catalog::from_arxml(BUILTIN_ARXML)
        .map(|(catalog, _)| catalog)
        .map_err(|e| e.to_string())
}

/// DM-001: a simulator running inside another process (RadEAU's demo).
pub struct Embedded {
    /// The monitor link RadEAU's "Simulator link" source connects to.
    pub monitor: SocketAddr,
    /// The NS-005 control channel, when its port could be bound.
    pub control: Option<SocketAddr>,
    running: Arc<AtomicBool>,
}

impl Embedded {
    /// Ends the simulation loop (the control listener stays bound until exit).
    pub fn stop(&self) {
        self.running
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }
}

/// DM-001: starts the built-in scenario on a background thread. The monitor
/// link listens on 127.0.0.1:`monitor_port`, or on a free port when that one
/// is taken; the control channel likewise on `control_port` (none if neither
/// can be bound). Loopback only, no UDP emission.
pub fn spawn_embedded(monitor_port: u16, control_port: u16) -> std::io::Result<Embedded> {
    let catalog = builtin_catalog().map_err(std::io::Error::other)?;
    let bind = |port: u16| {
        TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .or_else(|_| TcpListener::bind((Ipv4Addr::LOCALHOST, 0)))
    };
    let listener = bind(monitor_port)?;
    let monitor = listener.local_addr()?;
    let (control, link) = match bind(control_port) {
        Ok(control_listener) => {
            let addr = control_listener.local_addr().ok();
            let config = control::ControlConfig {
                port: addr.map(|a| a.port()).unwrap_or(control_port),
                ..control::ControlConfig::default()
            };
            (addr, Some(control::start(control_listener, config)))
        }
        Err(_) => (None, None),
    };
    let running = Arc::new(AtomicBool::new(true));
    let flag = running.clone();
    std::thread::Builder::new()
        .name("ecu-netsim".into())
        .spawn(move || run(listener, &Scenario::builtin(), flag, &catalog, None, link))?;
    Ok(Embedded {
        monitor,
        control,
        running,
    })
}

// NS-001..NS-004, SP-003..SP-008, PT-001/PT-004 simulator tests.
#[cfg(test)]
#[path = "tests/sim.rs"]
mod tests;

// SP-036 classic traffic profile tests.
#[cfg(test)]
#[path = "tests/classic.rs"]
mod classic_tests;

// SD-002..SD-007 lifecycle tests (kept last: code after a test attribute counts as test code).
#[cfg(test)]
#[path = "tests/sd_lifecycle.rs"]
mod sd_tests;

// PT-002, PT-003, PT-006, NV-003 gPTP tests.
#[cfg(test)]
#[path = "tests/gptp.rs"]
mod gptp_tests;

// CN-040 CAN buses.
#[cfg(test)]
#[path = "tests/can.rs"]
mod can_tests;

// NS-005 control channel and fault verbs, NS-006 scenario file.
#[cfg(test)]
#[path = "tests/control.rs"]
mod control_tests;
