//! doip-ecu-sim: a scripted DoIP entity for testing RadEAU's DoIP tester.
//!
//! Usage: doip-ecu-sim [--config sim.json] [--listen 127.0.0.1:13400]
//!                     [--control 127.0.0.1:13401] [--quiet]
//!
//! Every message in and out is printed as one JSON line on stdout (unless
//! --quiet). The control port takes JSON lines such as {"cmd":"log","after":0},
//! {"cmd":"reset","ecu":"0x1001","spec":{"downMs":3000,"tcp":"drop"}},
//! {"cmd":"closeAll","how":"rst"}, {"cmd":"halfOpen"}, {"cmd":"aliveCheck"},
//! {"cmd":"routingCodes","codes":[3,3]} and {"cmd":"ecus","ecus":[...]}.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::Arc;

use doip_ecu_sim::{Sim, SimConfig};

fn main() {
    let mut args = std::env::args().skip(1);
    let mut cfg = SimConfig::default();
    let mut control = None;
    let mut print = true;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => {
                let path = args.next().expect("--config needs a path");
                let text = std::fs::read_to_string(&path).expect("read config");
                cfg = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path}: {e}"));
            }
            "--listen" => {
                cfg.listen = args
                    .next()
                    .expect("--listen needs ip:port")
                    .parse()
                    .expect("ip:port");
            }
            "--control" => control = Some(args.next().expect("--control needs ip:port")),
            "--quiet" => print = false,
            "--help" | "-h" => {
                println!("doip-ecu-sim [--config sim.json] [--listen ip:port] [--control ip:port] [--quiet]");
                return;
            }
            other => panic!("unknown argument {other}"),
        }
    }
    let sim = Arc::new(Sim::start(cfg, print).expect("start simulator"));
    eprintln!("doip-ecu-sim listening on {}", sim.addr());
    let Some(control) = control else {
        loop {
            std::thread::park();
        }
    };
    let listener = TcpListener::bind(&control).expect("bind control port");
    eprintln!("doip-ecu-sim control on {control}");
    for stream in listener.incoming().flatten() {
        let sim = Arc::clone(&sim);
        std::thread::spawn(move || {
            let Ok(mut writer) = stream.try_clone() else {
                return;
            };
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else {
                    return;
                };
                let reply = match serde_json::from_str(&line) {
                    Ok(cmd) => sim.control(&cmd),
                    Err(e) => serde_json::json!({ "error": e.to_string() }),
                };
                if writeln!(writer, "{reply}").is_err() {
                    return;
                }
            }
        });
    }
}
