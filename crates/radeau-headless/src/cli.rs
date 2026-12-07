//! Command line of radeau-headless (HL-003).

use std::net::IpAddr;
use std::path::PathBuf;

pub const DEFAULT_PORT: u16 = 5570;
const IDENTIFIER: &str = "com.cynacons.radeau.headless";

pub const USAGE: &str = "\
radeau-headless: RadEAU without a window (engine + JSON-RPC automation port)

USAGE:
    radeau-headless [OPTIONS]

OPTIONS:
    --port <N>             automation port (default 5570; 0 = any free port)
    --bind <IP>            listen address (default 127.0.0.1); any other address
                           needs RADEAU_AUTOMATION_TOKEN (32+ chars) and --allow
    --allow <IP>           client allowed when not bound to loopback (repeatable)
    --capture <JSON>       start a capture at launch, a capture_start source,
                           e.g. '{\"kind\":\"live\",\"interfaceId\":\"eth0\"}'
    --live <IFACE>         shorthand for a live capture on IFACE
    --filter <BPF>         capture filter for --live
    --record <PATH>        record the launch capture to exactly PATH (.pcapng)
    --catalog <PATH>       import an ARXML network description at launch
    --data-dir <DIR>       logs, recordings, view dumps
                           (default $XDG_DATA_HOME/com.cynacons.radeau.headless)
    --config-dir <DIR>     settings and rest-bus presets
                           (default $XDG_CONFIG_HOME/com.cynacons.radeau.headless)
    --recordings-dir <DIR> default folder for recording_start without a path
    -V, --version          print the version and exit
    -h, --help             print this help and exit

When ready it prints one line on stdout:
    {\"ready\":true,\"port\":5570,\"version\":\"...\",\"pid\":1234}
Logs are JSON lines on stderr (and in <data-dir>/logs/radeau.log).

EXIT CODES:
    0  stopped (SIGTERM, SIGINT or app_shutdown)
    2  bad arguments (including a catalog that does not import)
    3  capture source unavailable (including libpcap missing)
    4  automation port in use
";

#[derive(Debug, Default, PartialEq)]
pub struct Options {
    pub port: u16,
    pub bind: Option<IpAddr>,
    pub allow: Vec<IpAddr>,
    pub capture: Option<serde_json::Value>,
    pub record: Option<PathBuf>,
    pub catalog: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub config_dir: Option<PathBuf>,
    pub recordings_dir: Option<PathBuf>,
}

#[derive(Debug, PartialEq)]
pub enum Command {
    Run(Box<Options>),
    Help,
    Version,
}

pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Command, String> {
    let mut opts = Options {
        port: DEFAULT_PORT,
        ..Options::default()
    };
    let mut live: Option<String> = None;
    let mut filter: Option<String> = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            inline
                .clone()
                .or_else(|| args.next())
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match flag.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "--port" => {
                let v = value("--port")?;
                opts.port = v
                    .parse()
                    .map_err(|_| format!("--port: {v:?} is not a port number"))?;
            }
            "--bind" => {
                let v = value("--bind")?;
                opts.bind = Some(
                    v.parse()
                        .map_err(|_| format!("--bind: {v:?} is not an IP address"))?,
                );
            }
            "--allow" => {
                let v = value("--allow")?;
                opts.allow.push(
                    v.parse()
                        .map_err(|_| format!("--allow: {v:?} is not an IP address"))?,
                );
            }
            "--capture" => {
                let v = value("--capture")?;
                let json: serde_json::Value =
                    serde_json::from_str(&v).map_err(|e| format!("--capture: not JSON ({e})"))?;
                if !json.is_object() {
                    return Err("--capture: expected a JSON object with \"kind\"".into());
                }
                opts.capture = Some(json);
            }
            "--live" => live = Some(value("--live")?),
            "--filter" => filter = Some(value("--filter")?),
            "--record" => opts.record = Some(PathBuf::from(value("--record")?)),
            "--catalog" => opts.catalog = Some(PathBuf::from(value("--catalog")?)),
            "--data-dir" => opts.data_dir = Some(PathBuf::from(value("--data-dir")?)),
            "--config-dir" => opts.config_dir = Some(PathBuf::from(value("--config-dir")?)),
            "--recordings-dir" => {
                opts.recordings_dir = Some(PathBuf::from(value("--recordings-dir")?))
            }
            other => return Err(format!("unknown argument {other:?} (see --help)")),
        }
    }
    if let Some(interface) = live {
        if opts.capture.is_some() {
            return Err("use either --capture or --live, not both".into());
        }
        let mut source = serde_json::json!({ "kind": "live", "interfaceId": interface });
        if let Some(filter) = filter {
            source["filter"] = serde_json::Value::String(filter);
        }
        opts.capture = Some(source);
    } else if filter.is_some() {
        return Err("--filter goes with --live".into());
    }
    if opts.record.is_some() && opts.capture.is_none() {
        return Err("--record needs --capture or --live".into());
    }
    Ok(Command::Run(Box::new(opts)))
}

fn xdg(var: &str, fallback: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(fallback)))
}

impl Options {
    pub fn data_dir(&self) -> Option<PathBuf> {
        self.data_dir
            .clone()
            .or_else(|| xdg("XDG_DATA_HOME", ".local/share").map(|d| d.join(IDENTIFIER)))
    }

    pub fn config_dir(&self) -> Option<PathBuf> {
        self.config_dir
            .clone()
            .or_else(|| xdg("XDG_CONFIG_HOME", ".config").map(|d| d.join(IDENTIFIER)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Result<Options, String> {
        match parse(args.iter().map(|a| a.to_string()))? {
            Command::Run(opts) => Ok(*opts),
            other => Err(format!("{other:?}")),
        }
    }

    #[test]
    fn hl_003_defaults_to_port_5570_on_loopback() {
        let opts = run(&[]).unwrap();
        assert_eq!(opts.port, 5570);
        assert_eq!(opts.bind, None);
        assert_eq!(opts.capture, None);
    }

    #[test]
    fn hl_003_live_shorthand_builds_a_capture_source() {
        let opts = run(&[
            "--live",
            "eth1",
            "--filter=udp port 30490",
            "--record",
            "/tmp/a.pcapng",
        ])
        .unwrap();
        assert_eq!(
            opts.capture,
            Some(serde_json::json!({"kind":"live","interfaceId":"eth1","filter":"udp port 30490"}))
        );
        assert_eq!(opts.record, Some(PathBuf::from("/tmp/a.pcapng")));
    }

    #[test]
    fn hl_003_bad_arguments_are_refused() {
        assert!(run(&["--port", "70000"]).is_err());
        assert!(run(&["--port"]).is_err());
        assert!(run(&["--bogus"]).is_err());
        assert!(run(&["--capture", "[1]"]).is_err());
        assert!(run(&["--record", "/tmp/x.pcapng"]).is_err());
        assert!(run(&["--filter", "udp"]).is_err());
        assert!(run(&["--live", "eth0", "--capture", "{\"kind\":\"virtual\"}"]).is_err());
        assert_eq!(parse(["--version".to_string()]).unwrap(), Command::Version);
        assert_eq!(parse(["-h".to_string()]).unwrap(), Command::Help);
    }
}
