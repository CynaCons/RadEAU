//! radeau-headless (HL-001..HL-006): the RadEAU engine and its JSON-RPC
//! automation port without a window, for bench machines and test runners.
//! Same methods and message format as the desktop app, so radeau-mcp and
//! any runner client work with either.

mod cli;

use std::io::Write;
use std::net::{IpAddr, Ipv4Addr};
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::Duration;

use radeau_engine::automation::{self, AutomationConfig, StartError};
use radeau_engine::{diag, log, recording, settings, Engine, Paths};

const EXIT_BAD_ARGS: u8 = 2;
/// HL-007: also libpcap missing (loaded at run time) or no cap_net_raw.
const EXIT_SOURCE: u8 = 3;
const EXIT_PORT_IN_USE: u8 = 4;
/// HL-006: everything is closed within 2 s of a stop request.
const STOP_DEADLINE: Duration = Duration::from_millis(1_900);

fn main() -> ExitCode {
    // AU-018: jq programs run in a copy of this executable.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == radeau_view::WORKER_FLAG)
    {
        std::process::exit(radeau_view::worker_main());
    }
    // Block SIGINT/SIGTERM before any thread starts, so every thread
    // inherits the mask and only the waiter below receives them.
    #[cfg(unix)]
    signals::block();

    let opts = match cli::parse(std::env::args().skip(1)) {
        Ok(cli::Command::Run(opts)) => opts,
        Ok(cli::Command::Help) => {
            print!("{}", cli::USAGE);
            return ExitCode::SUCCESS;
        }
        Ok(cli::Command::Version) => {
            println!("radeau-headless {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(error) => return fail(EXIT_BAD_ARGS, "bad arguments", &error),
    };
    run(&opts)
}

/// The failure as the last JSON line on stderr: through the log once it
/// runs (so it lands after every earlier line), directly before that.
fn fail(code: u8, msg: &str, error: &str) -> ExitCode {
    let fields = serde_json::json!({ "error": error, "exitCode": code });
    if !log::log_now(log::Level::Error, "headless", msg, fields.clone()) {
        let mut line = fields;
        line["level"] = "error".into();
        line["area"] = "headless".into();
        line["msg"] = msg.into();
        eprintln!("{line}");
    }
    ExitCode::from(code)
}

fn run(opts: &cli::Options) -> ExitCode {
    log::install_panic_hook();
    log::mirror_to_stderr(true);
    let data_dir = opts.data_dir();
    let paths = Paths {
        app_data_dir: data_dir.clone(),
        app_config_dir: opts.config_dir(),
        app_log_dir: data_dir.as_ref().map(|d| d.join("logs")),
        // Recordings default to <data-dir>/recordings, not ~/Documents.
        document_dir: None,
        home_dir: None,
    };
    if let Some(dir) = paths.app_log_dir.clone() {
        log::init(dir);
    }
    diag::log_startup();

    // HL-002: no sink, so nothing is encoded for a window.
    let engine = Engine::new(paths, None);
    engine
        .state::<recording::RecordingState>()
        .init_dir(&engine);
    if let Some(dir) = &opts.recordings_dir {
        if let Err(error) = engine
            .state::<recording::RecordingState>()
            .set_dir(dir.display().to_string())
        {
            return fail(EXIT_BAD_ARGS, "recordings folder unusable", &error);
        }
    }
    // Presets and remembered settings live here; nothing is restored at
    // start, so every run begins from the same state.
    if let Some(dir) = engine.paths().app_config_dir.clone() {
        engine.state::<settings::SettingsState>().init(dir);
    }

    let (stop_tx, stop_rx) = mpsc::channel::<&'static str>();
    let hook_tx = stop_tx.clone();
    engine.set_shutdown_hook(move || {
        let _ = hook_tx.send("app_shutdown");
    });

    let config = AutomationConfig {
        bind: opts.bind.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        port: opts.port,
        token: std::env::var("RADEAU_AUTOMATION_TOKEN")
            .ok()
            .filter(|t| !t.is_empty()),
        allowlist: opts.allow.clone(),
    };
    let bound = match automation::start_with(engine.clone(), config) {
        Ok(bound) => bound,
        Err(StartError::InUse(error)) => {
            return fail(EXIT_PORT_IN_USE, "automation port in use", &error)
        }
        Err(StartError::Config(error)) => {
            return fail(EXIT_BAD_ARGS, "automation bind refused", &error)
        }
        Err(StartError::Io(error)) => {
            return fail(EXIT_BAD_ARGS, "automation port unavailable", &error)
        }
    };
    // AU-033: the node plane on 5562 (RADEAU_NODE_PORT; `off` disables). A
    // port in use is logged, not fatal: the automation port is the contract.
    radeau_engine::nodeplane::start(engine.clone());

    if let Some(path) = &opts.catalog {
        let params = serde_json::json!({ "path": path.display().to_string() });
        if let Err((_, error)) = automation::call(&engine, "catalog_import", Some(params)) {
            return fail(EXIT_BAD_ARGS, "catalog import failed", &error);
        }
    }
    if let Some(source) = &opts.capture {
        if let Some(path) = &opts.record {
            let params = serde_json::json!({ "path": path.display().to_string() });
            if let Err((_, error)) = automation::call(&engine, "recording_start", Some(params)) {
                return fail(EXIT_BAD_ARGS, "recording path refused", &error);
            }
        }
        let params = serde_json::json!({ "source": source });
        match automation::call(&engine, "capture_start", Some(params)) {
            Ok(_) => {}
            // Unknown kinds or fields: the caller's mistake, not the source's.
            Err((-32602, error)) => return fail(EXIT_BAD_ARGS, "bad --capture source", &error),
            Err((_, error)) => {
                engine.stop_all();
                return fail(EXIT_SOURCE, "capture source unavailable", &error);
            }
        }
    }

    #[cfg(unix)]
    signals::wait_in_thread(stop_tx);
    #[cfg(not(unix))]
    drop(stop_tx);

    // HL-003: the one line on stdout; runners wait for it.
    let ready = serde_json::json!({
        "ready": true,
        "port": bound.port(),
        "version": env!("CARGO_PKG_VERSION"),
        "pid": std::process::id(),
    });
    {
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(stdout, "{ready}").and_then(|()| stdout.flush());
    }
    log::log(
        log::Level::Info,
        "headless",
        "ready",
        serde_json::json!({ "addr": bound.to_string() }),
    );

    let reason = stop_rx.recv().unwrap_or("stop channel closed");
    stop(&engine, reason)
}

/// HL-006: stop the rest-bus and the capture, close the recording, exit 0;
/// a watchdog ends the process if that takes longer than the deadline.
fn stop(engine: &Engine, reason: &str) -> ExitCode {
    log::log(
        log::Level::Info,
        "headless",
        "stopping",
        serde_json::json!({ "reason": reason }),
    );
    let _ = std::thread::Builder::new()
        .name("stop-watchdog".into())
        .spawn(|| {
            std::thread::sleep(STOP_DEADLINE);
            log::log_now(
                log::Level::Error,
                "headless",
                "stop took too long; exiting anyway",
                serde_json::Value::Null,
            );
            std::process::exit(0);
        });
    engine.stop_all();
    log::log_now(
        log::Level::Info,
        "headless",
        "stopped",
        serde_json::json!({ "reason": reason }),
    );
    ExitCode::SUCCESS
}

#[cfg(unix)]
mod signals {
    use std::sync::mpsc::Sender;

    fn set() -> libc::sigset_t {
        // SAFETY: sigemptyset/sigaddset only write the local set.
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGINT);
            libc::sigaddset(&mut set, libc::SIGTERM);
            set
        }
    }

    pub fn block() {
        let set = set();
        // SAFETY: called on the main thread before any other thread exists.
        unsafe {
            libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        }
    }

    /// Waits for SIGINT/SIGTERM on a thread of its own (sigwait), so no
    /// code runs in signal-handler context.
    pub fn wait_in_thread(tx: Sender<&'static str>) {
        let _ = std::thread::Builder::new()
            .name("signal-wait".into())
            .spawn(move || {
                let set = set();
                let mut signal: libc::c_int = 0;
                // SAFETY: `set` and `signal` outlive the call.
                let rc = unsafe { libc::sigwait(&set, &mut signal) };
                let reason = match (rc, signal) {
                    (0, libc::SIGINT) => "SIGINT",
                    (0, libc::SIGTERM) => "SIGTERM",
                    _ => "signal",
                };
                let _ = tx.send(reason);
            });
    }
}
