//! HL-003 / HL-006: the binary's contract as a runner sees it: one ready line
//! on stdout, JSON logs on stderr, exit codes, one instance per port, and a
//! clean stop within 2 s of SIGTERM.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn bin() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_radeau-headless"));
    let dir = std::env::temp_dir().join(format!("radeau-headless-test-{}", std::process::id()));
    cmd.env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env_remove("RADEAU_AUTOMATION_TOKEN");
    cmd
}

fn start(args: &[&str]) -> (Child, serde_json::Value) {
    let mut child = bin()
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn radeau-headless");
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    let ready: serde_json::Value = serde_json::from_str(&line).expect("ready line is JSON");
    (child, ready)
}

fn rpc(port: u16, method: &str) -> serde_json::Value {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    writeln!(
        stream,
        "{}",
        serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": method })
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

fn wait(child: &mut Child, limit: Duration) -> Option<i32> {
    let start = Instant::now();
    while start.elapsed() < limit {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

#[test]
fn hl_003_ready_line_then_same_protocol_and_app_shutdown_exits_0() {
    let (mut child, ready) = start(&["--port", "0"]);
    assert_eq!(ready["ready"], true);
    assert_eq!(ready["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(ready["pid"], child.id());
    let port = ready["port"].as_u64().unwrap() as u16;
    assert!(port > 0);

    let status = rpc(port, "capture_status");
    assert_eq!(status["result"]["running"], false);
    let ui = rpc(port, "ui_stats");
    assert_eq!(ui["error"]["code"], -32004);

    // HL-003: a second instance on the same port exits 4.
    let second = bin().args(["--port", &port.to_string()]).output().unwrap();
    assert_eq!(second.status.code(), Some(4));
    assert!(second.stdout.is_empty(), "no ready line from the loser");

    assert_eq!(rpc(port, "app_shutdown")["result"]["shuttingDown"], true);
    assert_eq!(wait(&mut child, Duration::from_secs(2)), Some(0));
    // HL-004: logs are JSON lines on stderr.
    let mut stderr = String::new();
    std::io::Read::read_to_string(child.stderr.as_mut().unwrap(), &mut stderr).unwrap();
    assert!(!stderr.is_empty());
    for line in stderr.lines() {
        serde_json::from_str::<serde_json::Value>(line).expect("stderr line is JSON");
    }
}

#[test]
fn hl_003_bad_arguments_exit_2_and_missing_source_exits_3() {
    let bad = bin().args(["--port", "nope"]).output().unwrap();
    assert_eq!(bad.status.code(), Some(2));
    let source = bin()
        .args(["--port", "0", "--live", "radeau-no-such-if0"])
        .output()
        .unwrap();
    assert_eq!(source.status.code(), Some(3));
    let last = String::from_utf8_lossy(&source.stderr);
    let last: serde_json::Value = serde_json::from_str(last.lines().last().unwrap()).unwrap();
    assert_eq!(last["exitCode"], 3);
}

#[cfg(unix)]
#[test]
fn hl_006_sigterm_stops_a_running_capture_within_2_s() {
    let dir = std::env::temp_dir().join(format!("radeau-hl006-{}", std::process::id()));
    let evidence = dir.join("evidence.pcapng");
    let (mut child, ready) = start(&[
        "--port",
        "0",
        "--capture",
        r#"{"kind":"virtual"}"#,
        "--record",
        evidence.to_str().unwrap(),
    ]);
    let port = ready["port"].as_u64().unwrap() as u16;
    assert_eq!(rpc(port, "capture_status")["result"]["running"], true);
    assert_eq!(rpc(port, "recording_status")["result"]["active"], true);
    let sent = Instant::now();
    // SAFETY: plain kill(2) on our own child.
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    assert_eq!(wait(&mut child, Duration::from_secs(2)), Some(0));
    assert!(sent.elapsed() < Duration::from_secs(2));
    // The recording was closed: a complete pcapng header is on disk.
    let bytes = std::fs::read(&evidence).unwrap();
    assert_eq!(&bytes[..4], &[0x0A, 0x0D, 0x0D, 0x0A]);
    let _ = std::fs::remove_dir_all(dir);
}
