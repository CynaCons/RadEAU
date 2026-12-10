//! Minimal wall-clock-paced sensor-fusion simulator for RadEAU's monitor link.
//!
//! SOME/IP-SD runs the full server/client lifecycle (`sd_lifecycle`): events
//! of a service flow only after a subscriber's SubscribeAck. Pseudo-data
//! derives from the supplied seed; monitor clients use bounded, independent
//! writer queues.

mod cli;
mod diagnostic;
mod frames;
mod gptp_clock;
mod monitor;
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
use sim::{run, write_pcap};
use std::{
    net::{Ipv4Addr, TcpListener},
    sync::{atomic::AtomicBool, Arc},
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

// NS-001..NS-004, SP-003..SP-008, PT-001/PT-004 simulator tests.
#[cfg(test)]
#[path = "tests/sim.rs"]
mod tests;

// SD-002..SD-007 lifecycle tests (kept last: code after a test attribute counts as test code).
#[cfg(test)]
#[path = "tests/sd_lifecycle.rs"]
mod sd_tests;

// PT-002, PT-003, PT-006, NV-003 gPTP tests.
#[cfg(test)]
#[path = "tests/gptp.rs"]
mod gptp_tests;
