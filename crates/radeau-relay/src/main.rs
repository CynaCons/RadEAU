//! `radeau-relay`: runs a RadEAU rest-bus on this host and puts its frames on
//! this host's network, and captures this host's network for RadEAU
//! (docs/relay.md, SRS_restbus.md RB-030..RB-038, SRS_capture.md CP-030..CP-032).

use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::process::ExitCode;

use radeau_relay::net::{Output, Policy, UdpOptions};
use radeau_relay::server::Relay;
use radeau_relay::wire::DEFAULT_PORT;

const USAGE: &str = "\
radeau-relay — run a RadEAU rest-bus on this host's network, and capture it for RadEAU

USAGE:
    radeau-relay [OPTIONS]

MODES (pick one):
    --udp                 Send IPv4/UDP PDUs through ordinary UDP sockets (default).
                          Needs no privilege. Source IP is this host's; VLAN tags
                          and source MACs from the config are not reproduced.
    --raw <INTERFACE>     Inject whole frames (MACs, VLAN tag, IPs as configured)
                          through libpcap. Needs cap_net_raw on Linux:
                            sudo setcap cap_net_raw+ep $(command -v radeau-relay)
                          Npcap on Windows, or /dev/bpf access on macOS
                          (Wireshark's ChmodBPF, or run with sudo).

OPTIONS:
    --listen <ADDR>       TCP address RadEAU connects to [default: 127.0.0.1:47800].
                          Reach it from the PC through an SSH tunnel:
                            ssh -N -L 47800:127.0.0.1:47800 user@relay-host
    --allow-remote-clients
                          Permit a non-loopback --listen address. The stream is
                          not authenticated: anyone who reaches the port can send
                          on your lab network.
    --bind <IPV4>         UDP mode: local address to send from (also picks the
                          multicast interface) [default: 0.0.0.0].
    --allow-multicast     Permit configs that send to multicast destinations.
    --allow-broadcast     Permit configs that send to broadcast destinations.
    --no-capture          Refuse remote capture. Otherwise RadEAU can capture
                          on any interface of this host the relay may open
                          (needs cap_net_raw,cap_net_admin on Linux:
                            sudo setcap cap_net_raw,cap_net_admin+ep $(command -v radeau-relay)
                          ; /dev/bpf access on macOS), with rules that drop or cut streams before they
                          are sent (see docs/relay.md).
    --list-interfaces     List interfaces usable with --raw or capture and exit.
    -h, --help            Show this help.
    -V, --version         Show the version.
";

struct Args {
    listen: SocketAddr,
    allow_remote_clients: bool,
    raw: Option<String>,
    bind: Ipv4Addr,
    policy: Policy,
    capture: bool,
}

fn parse_args(cli: impl IntoIterator<Item = String>) -> Result<Option<Args>, String> {
    let mut args = Args {
        listen: SocketAddr::from((Ipv4Addr::LOCALHOST, DEFAULT_PORT)),
        allow_remote_clients: false,
        raw: None,
        bind: Ipv4Addr::UNSPECIFIED,
        policy: Policy::default(),
        capture: true,
    };
    let mut it = cli.into_iter();
    let mut udp = false;
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("radeau-relay {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--list-interfaces" => {
                match radeau_livecap::list_devices() {
                    Ok(devices) => {
                        for d in devices {
                            let desc = d.description.unwrap_or_default();
                            println!("{}\t{}", d.id, desc);
                        }
                    }
                    Err(e) => return Err(format!("cannot list interfaces: {e}")),
                }
                return Ok(None);
            }
            "--listen" => {
                let v = value("--listen")?;
                args.listen = v.parse().map_err(|e| format!("--listen {v}: {e}"))?;
            }
            "--allow-remote-clients" => args.allow_remote_clients = true,
            "--udp" => udp = true,
            "--raw" => args.raw = Some(value("--raw")?),
            "--bind" => {
                let v = value("--bind")?;
                args.bind = v.parse().map_err(|e| format!("--bind {v}: {e}"))?;
            }
            "--allow-multicast" => args.policy.allow_multicast = true,
            "--allow-broadcast" => args.policy.allow_broadcast = true,
            "--no-capture" => args.capture = false,
            other => return Err(format!("unknown option '{other}' (see --help)")),
        }
    }
    if udp && args.raw.is_some() {
        return Err("--udp and --raw exclude each other".into());
    }
    // RB-038: loopback only unless the operator explicitly opts out.
    if !args.listen.ip().is_loopback() && !args.allow_remote_clients {
        return Err(format!(
            "refusing to listen on {}: not a loopback address. Use an SSH tunnel, or pass --allow-remote-clients",
            args.listen
        ));
    }
    Ok(Some(args))
}

fn log(line: &str) {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    eprintln!("[{}.{:03}] {line}", t.as_secs(), t.subsec_millis());
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(Some(a)) => a,
        Ok(None) => return ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("radeau-relay: {e}");
            return ExitCode::from(2);
        }
    };
    let (output, description) = match &args.raw {
        Some(interface) => match Output::raw(interface) {
            Ok(o) => (o, format!("raw on {interface}")),
            Err(e) => {
                eprintln!("radeau-relay: {e}");
                return ExitCode::FAILURE;
            }
        },
        None => (
            Output::udp(UdpOptions { bind: args.bind }),
            format!("udp from {}", args.bind),
        ),
    };
    let listener = match TcpListener::bind(args.listen) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("radeau-relay: listen on {}: {e}", args.listen);
            return ExitCode::FAILURE;
        }
    };
    let groups = match (args.policy.allow_multicast, args.policy.allow_broadcast) {
        (false, false) => "multicast and broadcast refused",
        (true, false) => "multicast allowed, broadcast refused",
        (false, true) => "broadcast allowed, multicast refused",
        (true, true) => "multicast and broadcast allowed",
    };
    log(&format!(
        "radeau-relay {} listening on {} — {description}; {groups}; remote capture {}",
        env!("CARGO_PKG_VERSION"),
        args.listen,
        if args.capture { "allowed" } else { "off" }
    ));
    if !args.listen.ip().is_loopback() {
        log("WARNING: listening on a non-loopback address; the stream is not authenticated");
    }
    let relay = Relay::with_capture(output, args.policy, description, log, args.capture);
    match relay.serve(&listener) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("radeau-relay: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Option<Args>, String> {
        parse_args(args.iter().map(ToString::to_string))
    }

    // RB-038: loopback by default; anything else needs an explicit opt-in.
    #[test]
    fn rb038_listens_on_loopback_unless_told_otherwise() {
        let a = parse(&[]).unwrap().unwrap();
        assert_eq!(a.listen, "127.0.0.1:47800".parse().unwrap());
        assert!(a.raw.is_none());
        assert!(!a.policy.allow_multicast && !a.policy.allow_broadcast);
        let e = parse(&["--listen", "0.0.0.0:47800"]).err().unwrap();
        assert!(e.contains("not a loopback address"), "{e}");
        let ok = parse(&["--listen", "10.0.0.5:9", "--allow-remote-clients"])
            .unwrap()
            .unwrap();
        assert_eq!(ok.listen.port(), 9);
        assert!(parse(&["--listen", "[::1]:47800"]).unwrap().is_some());
        assert!(parse(&["--udp", "--raw", "eth0"]).is_err());
        assert!(parse(&["--bogus"]).is_err());
        let p = parse(&["--raw", "eth1", "--allow-multicast"])
            .unwrap()
            .unwrap();
        assert_eq!(p.raw.as_deref(), Some("eth1"));
        assert!(p.policy.allow_multicast && !p.policy.allow_broadcast);
        assert!(p.capture);
        assert!(!parse(&["--no-capture"]).unwrap().unwrap().capture);
    }
}
