//! Minimal wall-clock-paced sensor-fusion simulator for RadEAU's monitor link.
//!
//! SOME/IP-SD runs the full server/client lifecycle (`sd_lifecycle`): events
//! of a service flow only after a subscriber's SubscribeAck. Pseudo-data
//! derives from the supplied seed; monitor clients use bounded, independent
//! writer queues.

mod classic_traffic;
mod cli;
mod control;
mod diagnostic;
mod faults;
mod frames;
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
    sync::{atomic::AtomicBool, mpsc, Arc},
};
use udp_emit::UdpEmitter;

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
                let (tx, rx) = mpsc::channel();
                control::start(listener, config.clone(), tx);
                Some(rx)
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

// NS-005 control channel and fault verbs, NS-006 scenario file.
#[cfg(test)]
#[path = "tests/control.rs"]
mod control_tests;
