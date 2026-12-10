//! Command-line arguments: monitor port, scenario file (NS-006), control
//! channel (NS-005), UDP emission, seed, pcap export and scripted faults.

use crate::{control::ControlConfig, sd_lifecycle};
use std::{net::Ipv4Addr, path::PathBuf};

pub(crate) const USAGE: &str = "usage: ecu-netsim [--scenario PATH] [--monitor-port 5560] [--control-port 5561|off] [--control-bind IP --control-token TOKEN --control-allow IP[,IP...]] [--udp-target IP] [--seed N] [--write-pcap PATH --duration SECONDS] [--fault VERB:NODE@SECONDS]... [--profile default|classic]\n\n--scenario loads a scenario file (YAML, version 1; the default is the built-in fixtures/scenarios/sensor-fusion.yaml): seed, event cycles and a fault timeline. --seed overrides its seed; --fault adds to its faults.\n--control-port serves the JSON-RPC control channel (scenario_status, nodes_list, services_list and the fault verbs stop_offer, resume_offer, drop_events, delay_events, clock_step, clock_drift, reboot_node, pause_node, resume_node, link_flap) on 127.0.0.1; a non-loopback --control-bind needs --control-token (16+ characters) and --control-allow.\n--udp-target sends SOME/IP, SD, and DoIP discovery UDP payloads to IP in addition to the monitor link. The frame's UDP destination port is preserved. Raw-Ethernet traffic and DoIP TCP traffic remain monitor-only.\n--fault schedules a fault (repeatable): VERB is stop_offer, resume_offer, pause_node, resume_node, reboot_node or clock_step (+500 us on the node's clock; not fusion, the gPTP grandmaster), NODE is camera, radar, lidar, dynamics or fusion, SECONDS counts from the start.\n--profile classic adds a classic gateway ECU (10.42.0.40, behind the dynamics port) sending the four events of fixtures/arxml/classic-gateway-system.arxml (SP-036).";

pub(crate) struct Args {
    pub(crate) port: u16,
    pub(crate) udp_target: Option<Ipv4Addr>,
    /// `--seed`: overrides the scenario's seed.
    pub(crate) seed: Option<u64>,
    pub(crate) scenario: Option<PathBuf>,
    /// `None` with `--control-port off`.
    pub(crate) control: Option<ControlConfig>,
    pub(crate) write_pcap: Option<PathBuf>,
    pub(crate) duration_seconds: Option<u64>,
    pub(crate) faults: Vec<sd_lifecycle::Fault>,
    /// SP-036: `--profile classic`.
    pub(crate) classic: bool,
}

pub(crate) fn args() -> Result<Args, String> {
    let mut port = 5560;
    let mut udp_target = None;
    let mut seed = None;
    let mut scenario = None;
    let mut control = Some(ControlConfig::default());
    let mut control_bind = None;
    let mut control_token = None;
    let mut control_allow = Vec::new();
    let mut write_pcap = None;
    let mut duration_seconds = None;
    let mut faults = Vec::new();
    let mut classic = false;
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
                seed = Some(
                    value
                        .parse()
                        .map_err(|_| format!("invalid seed: {value}"))?,
                )
            }
            "--scenario" => scenario = Some(PathBuf::from(value)),
            "--control-port" => {
                control = if value == "off" {
                    None
                } else {
                    Some(ControlConfig {
                        port: value
                            .parse()
                            .map_err(|_| format!("invalid control port: {value}"))?,
                        ..ControlConfig::default()
                    })
                }
            }
            "--control-bind" => {
                control_bind = Some(
                    value
                        .parse()
                        .map_err(|_| format!("invalid control bind address: {value}"))?,
                )
            }
            "--control-token" => control_token = Some(value),
            "--control-allow" => {
                for ip in value.split(',') {
                    control_allow.push(
                        ip.trim()
                            .parse()
                            .map_err(|_| format!("invalid --control-allow address: {ip}"))?,
                    );
                }
            }
            "--profile" => {
                classic = match value.as_str() {
                    "default" => false,
                    "classic" => true,
                    _ => return Err(format!("unknown profile {value} (default or classic)")),
                }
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
    if let Some(control) = &mut control {
        if let Some(bind) = control_bind {
            control.bind = bind;
        }
        control.token = control_token;
        control.allow = control_allow;
        control.validate()?;
    }
    Ok(Args {
        port,
        udp_target,
        seed,
        scenario,
        control,
        write_pcap,
        duration_seconds,
        faults,
        classic,
    })
}
