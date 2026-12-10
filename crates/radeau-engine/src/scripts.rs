//! Script runner (SRS_automation AU-032, PRD §8.4).
//!
//! `script_run` starts `python3 -u <path> [args]` (`RADEAU_PYTHON` names
//! another interpreter) directly, without a shell, with `RADEAU_PORT` /
//! `RADEAU_HOST` in its environment: a script reaches the app only through
//! the automation port, like any other client. Its stdout and stderr are read
//! line by line; each stream keeps at most [`LINES_PER_SECOND`] lines a
//! second and counts the rest. `script_stop` sends SIGTERM to the script's
//! process group, then SIGKILL after [`STOP_GRACE`], and the waiter reaps
//! the child and records its exit. At most [`MAX_RUNNING`] scripts run at
//! once. Only clients on this machine may call these methods (server.rs).

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Scripts running at once.
pub const MAX_RUNNING: usize = 4;
/// Lines kept per stream per second; the rest are counted as dropped.
pub const LINES_PER_SECOND: u32 = 50;
/// Lines kept per script (the oldest go first).
const KEPT_LINES: usize = 5_000;
/// Text kept per script (the oldest lines go first): 5,000 lines of 8 KiB
/// over 20 kept scripts would otherwise hold 800 MB.
const KEPT_BYTES: usize = 2 * 1024 * 1024;
/// Finished scripts kept for `script_status`.
const KEPT_FINISHED: usize = 16;
/// Longest line kept; a longer one is cut.
const MAX_LINE_BYTES: u64 = 8 * 1024;
/// SIGTERM, then SIGKILL after this.
pub const STOP_GRACE: Duration = Duration::from_secs(2);
const MAX_ARGS: usize = 32;
/// Lines returned by one `script_status` call.
const STATUS_LINES: usize = 1_000;
const STREAMS: [&str; 2] = ["stdout", "stderr"];

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunParams {
    /// Absolute path of the Python script.
    pub path: String,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StopParams {
    pub id: u64,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StatusParams {
    #[serde(default)]
    pub id: Option<u64>,
    /// Only lines numbered above this (from the previous `nextLine - 1`).
    #[serde(default)]
    pub after_line: Option<u64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScriptLine {
    /// Line number, from 1, over both streams.
    pub n: u64,
    pub stream: &'static str,
    /// Ms since the script started.
    pub t_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScriptSummary {
    pub id: u64,
    pub path: String,
    pub name: String,
    pub args: Vec<String>,
    pub interpreter: String,
    pub pid: u32,
    pub running: bool,
    /// A stop was asked for and the script has not ended yet.
    pub stopping: bool,
    /// Ended by `script_stop`.
    pub stopped: bool,
    pub exit_code: Option<i32>,
    /// Unix: the signal that ended it.
    pub signal: Option<i32>,
    pub error: Option<String>,
    pub started_ms: u64,
    pub elapsed_ms: u64,
    /// Lines produced so far (kept ones; dropped ones are counted apart).
    pub lines: u64,
    pub dropped_stdout: u64,
    pub dropped_stderr: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScriptDetail {
    pub script: ScriptSummary,
    pub lines: Vec<ScriptLine>,
    /// Oldest line still kept.
    pub first_line: u64,
    /// Number the next line will get: pass `nextLine - 1` as `afterLine`.
    pub next_line: u64,
    /// More kept lines follow (this answer stopped at its cap).
    pub more: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScriptList {
    pub scripts: Vec<ScriptSummary>,
    pub running: usize,
    pub max: usize,
}

struct Output {
    lines: VecDeque<ScriptLine>,
    kept_bytes: usize,
    next_line: u64,
    dropped: [u64; 2],
    window: [(Instant, u32); 2],
    running: bool,
    stopping: bool,
    stopped: bool,
    exit_code: Option<i32>,
    signal: Option<i32>,
    error: Option<String>,
    ended: Option<Instant>,
}

struct Script {
    id: u64,
    path: String,
    args: Vec<String>,
    interpreter: String,
    pid: u32,
    started: Instant,
    started_ms: u64,
    out: Mutex<Output>,
    child: Mutex<Option<Child>>,
    readers_done: AtomicUsize,
}

impl Script {
    fn push_line(&self, stream: usize, text: String) {
        let Ok(mut out) = self.out.lock() else {
            return;
        };
        let now = Instant::now();
        let window = &mut out.window[stream];
        if now.duration_since(window.0) >= Duration::from_secs(1) {
            *window = (now, 0);
        }
        if window.1 >= LINES_PER_SECOND {
            out.dropped[stream] += 1;
            return;
        }
        window.1 += 1;
        out.next_line += 1;
        let line = ScriptLine {
            n: out.next_line,
            stream: STREAMS[stream],
            t_ms: now.duration_since(self.started).as_millis() as u64,
            text,
        };
        out.kept_bytes += line.text.len();
        out.lines.push_back(line);
        while out.lines.len() > KEPT_LINES || out.kept_bytes > KEPT_BYTES {
            let Some(old) = out.lines.pop_front() else {
                break;
            };
            out.kept_bytes -= old.text.len();
        }
    }

    fn summary(&self) -> ScriptSummary {
        let out = self.out.lock().expect("script output poisoned");
        let end = out.ended.unwrap_or_else(Instant::now);
        ScriptSummary {
            id: self.id,
            path: self.path.clone(),
            name: Path::new(&self.path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.path.clone()),
            args: self.args.clone(),
            interpreter: self.interpreter.clone(),
            pid: self.pid,
            running: out.running,
            stopping: out.stopping && out.running,
            stopped: out.stopped,
            exit_code: out.exit_code,
            signal: out.signal,
            error: out.error.clone(),
            started_ms: self.started_ms,
            elapsed_ms: end.duration_since(self.started).as_millis() as u64,
            lines: out.next_line,
            dropped_stdout: out.dropped[0],
            dropped_stderr: out.dropped[1],
        }
    }

    fn running(&self) -> bool {
        self.out.lock().map(|o| o.running).unwrap_or(false)
    }

    fn signal(&self, kill: bool) {
        #[cfg(unix)]
        {
            let sig = if kill { libc::SIGKILL } else { libc::SIGTERM };
            // The script leads its own process group: its children go too.
            // SAFETY: kill(2) with a pid we spawned; no memory is touched.
            unsafe {
                if libc::kill(-(self.pid as i32), sig) != 0 {
                    libc::kill(self.pid as i32, sig);
                }
            }
        }
        #[cfg(not(unix))]
        {
            // Windows has no SIGTERM: the child is ended at once.
            let _ = kill;
            if let Ok(mut child) = self.child.lock() {
                if let Some(child) = child.as_mut() {
                    let _ = child.kill();
                }
            }
        }
    }
}

/// The engine's scripts (running and the last finished ones).
#[derive(Default)]
pub struct ScriptState {
    scripts: Mutex<Vec<Arc<Script>>>,
    next_id: AtomicU64,
}

fn interpreter() -> String {
    std::env::var("RADEAU_PYTHON")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "python".into()
            } else {
                "python3".into()
            }
        })
}

fn domain(message: impl Into<String>) -> (i64, String) {
    (-32000, message.into())
}

fn invalid(message: impl Into<String>) -> (i64, String) {
    (-32602, message.into())
}

impl ScriptState {
    /// Starts a script; `port` is the automation port it is told to use.
    pub fn run(&self, params: RunParams, port: u16) -> Result<ScriptSummary, (i64, String)> {
        self.run_with(params, port, &interpreter())
    }

    fn run_with(
        &self,
        params: RunParams,
        port: u16,
        interpreter: &str,
    ) -> Result<ScriptSummary, (i64, String)> {
        let path = Path::new(params.path.trim());
        if !path.is_absolute() {
            return Err(invalid(format!(
                "path must be an absolute path to a script ({:?} given)",
                params.path
            )));
        }
        if !path.is_file() {
            return Err(invalid(format!("no script file at {}", path.display())));
        }
        if params.args.len() > MAX_ARGS {
            return Err(invalid(format!("at most {MAX_ARGS} args")));
        }
        if port == 0 {
            return Err(domain(
                "the automation port is not open: scripts reach RadEAU only through it",
            ));
        }
        let mut scripts = self
            .scripts
            .lock()
            .map_err(|_| domain("scripts poisoned"))?;
        if scripts.iter().filter(|s| s.running()).count() >= MAX_RUNNING {
            return Err(domain(format!(
                "at most {MAX_RUNNING} scripts run at once: stop one first"
            )));
        }
        let mut command = Command::new(interpreter);
        command
            .arg("-u")
            .arg(path)
            .args(&params.args)
            .env("RADEAU_PORT", port.to_string())
            .env("RADEAU_HOST", "127.0.0.1")
            .env("PYTHONUNBUFFERED", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = path.parent() {
            command.current_dir(dir);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command
            .spawn()
            .map_err(|e| domain(format!("cannot start {interpreter}: {e}")))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let now = Instant::now();
        let script = Arc::new(Script {
            id: self.next_id.fetch_add(1, Ordering::Relaxed) + 1,
            path: path.display().to_string(),
            args: params.args,
            interpreter: interpreter.to_string(),
            pid: child.id(),
            started: now,
            started_ms: chrono::Utc::now().timestamp_millis().max(0) as u64,
            out: Mutex::new(Output {
                lines: VecDeque::new(),
                kept_bytes: 0,
                next_line: 0,
                dropped: [0; 2],
                window: [(now, 0); 2],
                running: true,
                stopping: false,
                stopped: false,
                exit_code: None,
                signal: None,
                error: None,
                ended: None,
            }),
            child: Mutex::new(Some(child)),
            readers_done: AtomicUsize::new(0),
        });
        if let Some(stdout) = stdout {
            spawn_reader(Arc::clone(&script), stdout, 0);
        } else {
            script.readers_done.fetch_add(1, Ordering::AcqRel);
        }
        if let Some(stderr) = stderr {
            spawn_reader(Arc::clone(&script), stderr, 1);
        } else {
            script.readers_done.fetch_add(1, Ordering::AcqRel);
        }
        let waiter = Arc::clone(&script);
        let _ = std::thread::Builder::new()
            .name("script-wait".into())
            .spawn(move || wait_loop(&waiter));
        crate::log::log(
            crate::log::Level::Info,
            "scripts",
            "script started",
            serde_json::json!({ "id": script.id, "path": script.path, "pid": script.pid }),
        );
        let summary = script.summary();
        scripts.push(script);
        // Keep the running ones and the last finished ones.
        let finished = scripts.iter().filter(|s| !s.running()).count();
        let mut excess = finished.saturating_sub(KEPT_FINISHED);
        scripts.retain(|s| {
            if excess > 0 && !s.running() {
                excess -= 1;
                false
            } else {
                true
            }
        });
        Ok(summary)
    }

    fn find(&self, id: u64) -> Result<Arc<Script>, (i64, String)> {
        self.scripts
            .lock()
            .map_err(|_| domain("scripts poisoned"))?
            .iter()
            .find(|s| s.id == id)
            .cloned()
            .ok_or_else(|| invalid(format!("no script {id} (see script_status)")))
    }

    /// SIGTERM now, SIGKILL after [`STOP_GRACE`]; answers once the child is
    /// reaped (or after the grace and a little more).
    pub fn stop(&self, id: u64) -> Result<ScriptSummary, (i64, String)> {
        let script = self.find(id)?;
        stop_script(&script);
        let deadline = Instant::now() + STOP_GRACE + Duration::from_millis(1_500);
        while script.running() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(script.summary())
    }

    pub fn status(&self, params: StatusParams) -> Result<serde_json::Value, (i64, String)> {
        let Some(id) = params.id else {
            let scripts = self
                .scripts
                .lock()
                .map_err(|_| domain("scripts poisoned"))?;
            let list = ScriptList {
                scripts: scripts.iter().map(|s| s.summary()).collect(),
                running: scripts.iter().filter(|s| s.running()).count(),
                max: MAX_RUNNING,
            };
            return serde_json::to_value(list).map_err(|e| domain(e.to_string()));
        };
        serde_json::to_value(self.detail(id, params.after_line)?).map_err(|e| domain(e.to_string()))
    }

    /// One script with its kept lines numbered above `after_line`.
    pub fn detail(&self, id: u64, after_line: Option<u64>) -> Result<ScriptDetail, (i64, String)> {
        let script = self.find(id)?;
        let summary = script.summary();
        let out = script.out.lock().map_err(|_| domain("script poisoned"))?;
        let after = after_line.unwrap_or(0);
        let mut lines: Vec<ScriptLine> = out
            .lines
            .iter()
            .filter(|l| l.n > after)
            .take(STATUS_LINES + 1)
            .cloned()
            .collect();
        let more = lines.len() > STATUS_LINES;
        lines.truncate(STATUS_LINES);
        Ok(ScriptDetail {
            script: summary,
            lines,
            first_line: out.lines.front().map(|l| l.n).unwrap_or(out.next_line + 1),
            next_line: out.next_line + 1,
            more,
        })
    }

    /// Ends every running script (app exit): SIGTERM to each process
    /// group, SIGKILL to the ones still there after [`STOP_GRACE`], and
    /// returns once they are reaped (or shortly after). It blocks, because
    /// the process may end right after it: the delayed SIGKILL of
    /// `script_stop` runs on a thread that would die with it, and a script
    /// leads its own process group, so nothing else ends it.
    pub fn stop_all(&self) {
        let running: Vec<Arc<Script>> = self
            .scripts
            .lock()
            .map(|s| s.iter().filter(|s| s.running()).cloned().collect())
            .unwrap_or_default();
        if running.is_empty() {
            return;
        }
        for script in &running {
            stop_script(script);
        }
        let wait = |until: Instant| {
            while running.iter().any(|s| s.running()) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        wait(Instant::now() + STOP_GRACE);
        for script in running.iter().filter(|s| s.running()) {
            script.signal(true);
        }
        wait(Instant::now() + Duration::from_millis(500));
    }
}

/// The Automation view's door to the same methods (AU-032). The view is on
/// this machine, so it goes through the dispatch table as a local client.
pub async fn script_call(
    app: crate::host::Engine,
    method: String,
    params: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    if !matches!(
        method.as_str(),
        "script_run" | "script_status" | "script_stop"
    ) {
        return Err(format!("{method} is not a script method"));
    }
    crate::host::spawn_blocking(move || {
        crate::automation::call(&app, &method, params).map_err(|(_, message)| message)
    })
    .await?
}

fn stop_script(script: &Arc<Script>) {
    {
        let Ok(mut out) = script.out.lock() else {
            return;
        };
        if !out.running || out.stopping {
            return;
        }
        out.stopping = true;
    }
    script.signal(false);
    let later = Arc::clone(script);
    let _ = std::thread::Builder::new()
        .name("script-stop".into())
        .spawn(move || {
            let deadline = Instant::now() + STOP_GRACE;
            while later.running() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            if later.running() {
                later.signal(true);
                if let Ok(mut child) = later.child.lock() {
                    if let Some(child) = child.as_mut() {
                        let _ = child.kill();
                    }
                }
            }
        });
}

fn spawn_reader(script: Arc<Script>, stream: impl Read + Send + 'static, which: usize) {
    let _ = std::thread::Builder::new()
        .name("script-read".into())
        .spawn(move || {
            let mut reader = BufReader::new(stream);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader
                    .by_ref()
                    .take(MAX_LINE_BYTES)
                    .read_until(b'\n', &mut buf)
                {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        while matches!(buf.last(), Some(b'\n' | b'\r')) {
                            buf.pop();
                        }
                        script.push_line(which, String::from_utf8_lossy(&buf).into_owned());
                    }
                }
            }
            script.readers_done.fetch_add(1, Ordering::AcqRel);
        });
}

/// Reaps the child, lets the readers drain (≤ 1 s) and records the exit.
fn wait_loop(script: &Script) {
    let status = loop {
        std::thread::sleep(Duration::from_millis(20));
        let Ok(mut slot) = script.child.lock() else {
            return;
        };
        let Some(child) = slot.as_mut() else {
            return;
        };
        match child.try_wait() {
            Ok(Some(status)) => {
                *slot = None;
                break Ok(status);
            }
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                *slot = None;
                break Err(e.to_string());
            }
        }
    };
    let drain = Instant::now() + Duration::from_secs(1);
    while script.readers_done.load(Ordering::Acquire) < 2 && Instant::now() < drain {
        std::thread::sleep(Duration::from_millis(10));
    }
    let Ok(mut out) = script.out.lock() else {
        return;
    };
    match status {
        Ok(status) => {
            out.exit_code = status.code();
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                out.signal = status.signal();
            }
        }
        Err(e) => out.error = Some(e),
    }
    out.stopped = out.stopping;
    out.running = false;
    out.ended = Some(Instant::now());
    crate::log::log(
        crate::log::Level::Info,
        "scripts",
        "script ended",
        serde_json::json!({ "id": script.id, "exitCode": out.exit_code, "signal": out.signal, "stopped": out.stopped }),
    );
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn python() -> Option<String> {
        Command::new("python3")
            .arg("-c")
            .arg("pass")
            .status()
            .ok()
            .filter(|s| s.success())
            .map(|_| "python3".to_string())
    }

    fn script(body: &str) -> (tempdir::Dir, String) {
        let dir = tempdir::Dir::new();
        let path = dir.0.join("s.py");
        std::fs::write(&path, body).unwrap();
        (dir, path.display().to_string())
    }

    mod tempdir {
        pub struct Dir(pub std::path::PathBuf);
        impl Dir {
            pub fn new() -> Self {
                use std::sync::atomic::{AtomicUsize, Ordering};
                static SEQ: AtomicUsize = AtomicUsize::new(0);
                let p = std::env::temp_dir().join(format!(
                    "radeau-scripts-{}-{}",
                    std::process::id(),
                    SEQ.fetch_add(1, Ordering::Relaxed)
                ));
                std::fs::create_dir_all(&p).unwrap();
                Self(p)
            }
        }
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    fn wait_end(state: &ScriptState, id: u64) -> ScriptDetail {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let d = state.detail(id, None).unwrap();
            if !d.script.running || Instant::now() > deadline {
                return d;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    // AU-032: the script gets RADEAU_PORT, both streams are read, the exit
    // code is reported.
    #[test]
    fn au_032_script_gets_the_port_and_both_streams_and_its_exit_code() {
        let Some(py) = python() else {
            eprintln!("python3 not available; skipped");
            return;
        };
        let (_dir, path) = script(
            "import os, sys\nprint('port', os.environ['RADEAU_PORT'])\nprint('oops', file=sys.stderr)\nsys.exit(3)\n",
        );
        let state = ScriptState::default();
        let run = state
            .run_with(RunParams { path, args: vec![] }, 5599, &py)
            .unwrap();
        assert!(run.running);
        let end = wait_end(&state, run.id);
        assert!(!end.script.running);
        assert_eq!(end.script.exit_code, Some(3));
        let texts: Vec<(&str, &str)> = end
            .lines
            .iter()
            .map(|l| (l.stream, l.text.as_str()))
            .collect();
        assert!(texts.contains(&("stdout", "port 5599")), "{texts:?}");
        assert!(texts.contains(&("stderr", "oops")), "{texts:?}");
        // afterLine returns only newer lines.
        let later = state.detail(run.id, Some(1)).unwrap();
        assert_eq!(later.lines.len(), 1);
        assert_eq!(later.next_line, 3);
    }

    // AU-032: 10,000 lines at once keep ≤ 50 lines/s, the rest are counted.
    #[test]
    fn au_032_ten_thousand_lines_are_rate_limited_and_the_rest_counted() {
        let Some(py) = python() else {
            eprintln!("python3 not available; skipped");
            return;
        };
        let (_dir, path) = script("for i in range(10000):\n    print('line', i)\n");
        let state = ScriptState::default();
        let started = Instant::now();
        let run = state
            .run_with(RunParams { path, args: vec![] }, 5599, &py)
            .unwrap();
        let end = wait_end(&state, run.id);
        let secs = started.elapsed().as_secs() + 1;
        assert_eq!(end.script.exit_code, Some(0));
        let kept = end.script.lines;
        assert!(
            kept >= 1 && kept <= u64::from(LINES_PER_SECOND) * secs,
            "kept {kept}"
        );
        assert_eq!(kept + end.script.dropped_stdout, 10_000);
        assert_eq!(end.lines[0].text, "line 0");
    }

    // AU-032: a stopped script reports its end (SIGTERM, exit by signal or
    // handler), and one that ignores SIGTERM is killed after the grace.
    #[test]
    fn au_032_a_stopped_script_reports_its_exit_even_when_it_ignores_sigterm() {
        let Some(py) = python() else {
            eprintln!("python3 not available; skipped");
            return;
        };
        let state = ScriptState::default();
        let (_d1, polite) = script("import time\nprint('up')\ntime.sleep(60)\n");
        let (_d2, stubborn) = script(
            "import signal, time\nsignal.signal(signal.SIGTERM, signal.SIG_IGN)\nprint('up')\ntime.sleep(60)\n",
        );
        let a = state
            .run_with(
                RunParams {
                    path: polite,
                    args: vec![],
                },
                5599,
                &py,
            )
            .unwrap();
        let b = state
            .run_with(
                RunParams {
                    path: stubborn,
                    args: vec![],
                },
                5599,
                &py,
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let a_end = state.stop(a.id).unwrap();
        assert!(!a_end.running && a_end.stopped);
        assert_eq!(a_end.signal, Some(libc::SIGTERM));
        let t = Instant::now();
        let b_end = state.stop(b.id).unwrap();
        assert!(!b_end.running && b_end.stopped);
        assert_eq!(b_end.signal, Some(libc::SIGKILL));
        assert!(t.elapsed() >= STOP_GRACE);
    }

    // AU-032: at app exit `stop_all` returns only once every script is
    // gone, one that ignores SIGTERM included (killed with its group).
    #[test]
    fn au_032_stop_all_at_exit_ends_even_a_script_that_ignores_sigterm() {
        let Some(py) = python() else {
            eprintln!("python3 not available; skipped");
            return;
        };
        let state = ScriptState::default();
        let (_dir, stubborn) = script(
            "import signal, time\nsignal.signal(signal.SIGTERM, signal.SIG_IGN)\nprint('up', flush=True)\ntime.sleep(60)\n",
        );
        let run = state
            .run_with(
                RunParams {
                    path: stubborn,
                    args: vec![],
                },
                5599,
                &py,
            )
            .unwrap();
        let up = Instant::now() + Duration::from_secs(10);
        while state.detail(run.id, None).unwrap().lines.is_empty() && Instant::now() < up {
            std::thread::sleep(Duration::from_millis(20));
        }
        state.stop_all();
        let end = state.detail(run.id, None).unwrap().script;
        assert!(!end.running, "stop_all returned with the script running");
        assert_eq!(end.signal, Some(libc::SIGKILL));
    }

    // AU-032: a fifth concurrent script is refused; bad paths are refused.
    #[test]
    fn au_032_a_fifth_script_is_refused_and_paths_are_checked() {
        let Some(py) = python() else {
            eprintln!("python3 not available; skipped");
            return;
        };
        let state = ScriptState::default();
        let (_dir, path) = script("import time\ntime.sleep(60)\n");
        let ids: Vec<u64> = (0..MAX_RUNNING)
            .map(|_| {
                state
                    .run_with(
                        RunParams {
                            path: path.clone(),
                            args: vec![],
                        },
                        5599,
                        &py,
                    )
                    .unwrap()
                    .id
            })
            .collect();
        let fifth = state
            .run_with(
                RunParams {
                    path: path.clone(),
                    args: vec![],
                },
                5599,
                &py,
            )
            .unwrap_err();
        assert_eq!(fifth.0, -32000);
        assert!(fifth.1.contains("at most 4"));
        let relative = state
            .run_with(
                RunParams {
                    path: "s.py".into(),
                    args: vec![],
                },
                5599,
                &py,
            )
            .unwrap_err();
        assert_eq!(relative.0, -32602);
        let missing = state
            .run_with(
                RunParams {
                    path: "/no/such/radeau-script.py".into(),
                    args: vec![],
                },
                5599,
                &py,
            )
            .unwrap_err();
        assert_eq!(missing.0, -32602);
        state.stop_all();
        for id in ids {
            assert!(!wait_end(&state, id).script.running);
        }
        let list = state.status(StatusParams::default()).unwrap();
        assert_eq!(list["running"], 0);
        assert_eq!(list["max"], 4);
    }
}
