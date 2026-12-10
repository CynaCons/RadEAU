//! Command-line arguments.

use crate::sd_lifecycle;
use std::{net::Ipv4Addr, path::PathBuf};

pub(crate) const USAGE: &str = "usage: ecu-netsim [--monitor-port 5560] [--udp-target IP] [--seed N] [--write-pcap PATH --duration SECONDS] [--fault VERB:NODE@SECONDS]...\n\n--udp-target sends SOME/IP, SD, and DoIP discovery UDP payloads to IP in addition to the monitor link. The frame's UDP destination port is preserved. Raw-Ethernet traffic and DoIP TCP traffic remain monitor-only.\n--fault schedules a fault (repeatable): VERB is stop_offer, pause_node, reboot_node or clock_step (+500 us on the node's clock; not fusion, the gPTP grandmaster), NODE is camera, radar, lidar, dynamics or fusion, SECONDS counts from the start.";

pub(crate) struct Args {
    pub(crate) port: u16,
    pub(crate) udp_target: Option<Ipv4Addr>,
    pub(crate) seed: u64,
    pub(crate) write_pcap: Option<PathBuf>,
    pub(crate) duration_seconds: Option<u64>,
    pub(crate) faults: Vec<sd_lifecycle::Fault>,
}

pub(crate) fn args() -> Result<Args, String> {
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
