//! Optional response filter for automation answers (`docs/SRS_automation.md` §3,
//! AU-016..AU-018).
//!
//! Every automation method takes an optional `view {jq?, maxBytes?, dump?}`.
//! [`take_view`] strips it from the params before dispatch, [`ViewSpec::check`]
//! refuses a bad program before the method runs, and [`ViewEngine::apply`]
//! shapes the method's result afterwards: dump the unfiltered result, run the
//! jq program, cut the answer to `maxBytes` on whole array elements, and say
//! what the agent did not see.
//!
//! The jq program is an agent's input and jaq has no fuel or depth limit: a
//! runaway recursion overflows the native stack and aborts the whole process.
//! So programs run in a child process ([`worker_main`], usually the app's own
//! executable started with [`WORKER_FLAG`]) that is killed at the deadline.
//! Compiling (the check before the method runs) is done in process on a
//! thread with a large stack, with the program length capped.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use jaq_core::load::{Arena, File, Loader};
use jaq_core::{data, Compiler, Ctx, Vars};
use jaq_json::Val;
use serde::Deserialize;
use serde_json::{json, Map, Value};

/// First argument that turns an executable into a jq worker (see
/// [`worker_main`]).
pub const WORKER_FLAG: &str = "--radeau-view-worker";
/// Longest accepted jq program, in bytes.
pub const MAX_PROGRAM_BYTES: usize = 16 * 1024;
/// Largest accepted `maxBytes`.
pub const MAX_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Time a jq program may run before the worker is killed (AU-018).
pub const DEFAULT_DEADLINE: Duration = Duration::from_secs(2);
/// Cap on the jq program's total output (AU-018).
pub const OUTPUT_CAP: usize = 64 * 1024 * 1024;
/// Cap on all dump files together; the oldest are deleted first (AU-017).
pub const DEFAULT_DUMP_CAP: u64 = 1024 * 1024 * 1024;
/// Name of the dump folder inside the app's data folder.
pub const DUMP_DIR_NAME: &str = "automation-dumps";

/// The `view` parameter of an automation call (AU-016, AU-017 `dump`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewSpec {
    /// jq program run on the method's result.
    #[serde(default)]
    pub jq: Option<String>,
    /// Cut the answer to this many bytes of compact JSON.
    #[serde(default)]
    pub max_bytes: Option<u64>,
    /// Write the unfiltered result to the dump folder.
    #[serde(default)]
    pub dump: bool,
}

/// Remove `view` from a call's params (AU-016). Methods deny unknown fields,
/// so it must be gone before dispatch. `view: null` counts as absent.
pub fn take_view(params: &mut Option<Value>) -> Result<Option<ViewSpec>, String> {
    let Some(Value::Object(object)) = params.as_mut() else {
        return Ok(None);
    };
    let Some(raw) = object.remove("view") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    serde_json::from_value(raw)
        .map(Some)
        .map_err(|error| format!("view: {error}"))
}

impl ViewSpec {
    /// Refuse a view whose limits are out of range. The program itself is
    /// compiled by [`ViewEngine::prepare`], also before the method runs.
    pub fn check(&self) -> Result<(), String> {
        if let Some(max) = self.max_bytes {
            if max == 0 || max > MAX_MAX_BYTES {
                return Err(format!("view: maxBytes must be 1..={MAX_MAX_BYTES}"));
            }
        }
        if let Some(program) = &self.jq {
            if program.trim().is_empty() {
                return Err("view: jq program is empty".into());
            }
            if program.len() > MAX_PROGRAM_BYTES {
                return Err(format!(
                    "view: jq program is longer than {MAX_PROGRAM_BYTES} bytes"
                ));
            }
        }
        Ok(())
    }
}

/// Native filters an agent's program may not call: `env` would read the app's
/// environment (the automation token among it).
const DENIED_FUNS: &[&str] = &["env"];

fn compile_and<R>(
    program: &str,
    run: impl FnOnce(&jaq_core::Filter<data::JustLut<Val>>) -> R,
) -> Result<R, String> {
    let defs = jaq_core::defs()
        .chain(jaq_std::defs())
        .chain(jaq_json::defs());
    let funs = jaq_core::funs()
        .chain(jaq_std::funs().filter(|fun| !DENIED_FUNS.contains(&fun.0)))
        .chain(jaq_json::funs());
    let loader = Loader::new(defs);
    let arena = Arena::default();
    let modules = loader
        .load(
            &arena,
            File {
                code: program,
                path: (),
            },
        )
        .map_err(|errors| describe_load_errors(&errors))?;
    let filter = Compiler::default()
        .with_funs(funs)
        .compile(modules)
        .map_err(|errors| describe_compile_errors(&errors))?;
    Ok(run(&filter))
}

fn describe_load_errors<P>(errors: &jaq_core::load::Errors<&str, P>) -> String {
    let mut parts = Vec::new();
    for (_file, error) in errors {
        match error {
            jaq_core::load::Error::Io(items) => {
                for (path, message) in items {
                    parts.push(format!("cannot load {path}: {message}"));
                }
            }
            jaq_core::load::Error::Lex(items) => {
                for (expected, rest) in items {
                    parts.push(format!(
                        "expected {} near `{}`",
                        expected.as_str(),
                        snippet(rest)
                    ));
                }
            }
            jaq_core::load::Error::Parse(items) => {
                for (expected, rest) in items {
                    parts.push(format!(
                        "expected {} near `{}`",
                        expected.as_str(),
                        snippet(rest)
                    ));
                }
            }
        }
    }
    if parts.is_empty() {
        "syntax error".into()
    } else {
        parts.join("; ")
    }
}

fn describe_compile_errors<P>(
    errors: &jaq_core::load::Errors<&str, P, Vec<(&str, jaq_core::compile::Undefined)>>,
) -> String {
    let mut parts = Vec::new();
    for (_file, items) in errors {
        for (name, undefined) in items {
            parts.push(format!("undefined {} `{name}`", undefined.as_str()));
        }
    }
    if parts.is_empty() {
        "compile error".into()
    } else {
        parts.join("; ")
    }
}

fn snippet(rest: &str) -> String {
    let line = rest.lines().next().unwrap_or("");
    if line.is_empty() {
        return "end of program".into();
    }
    line.chars().take(24).collect()
}

/// Entry point of the jq worker process. Returns the exit code.
///
/// Protocol over stdin/stdout, two phases so a bad program is refused before
/// the method runs:
/// 1. stdin: the program as a JSON string and `\n`. stdout: `C\n` once it
///    compiled, or `E` and a message (and the worker ends).
/// 2. stdin: the method's result as JSON, then end of input. stdout: `O` and
///    the outputs as JSON values, or `E` and a message.
pub fn worker_main() -> i32 {
    let mut input = std::io::BufReader::new(std::io::stdin().lock());
    let mut stdout = std::io::stdout().lock();
    let mut line = Vec::new();
    if std::io::BufRead::read_until(&mut input, b'\n', &mut line).is_err() {
        return 3;
    }
    let program: String = match serde_json::from_slice(&line) {
        Ok(program) => program,
        Err(error) => return finish_worker(&mut stdout, b'E', &format!("program line: {error}")),
    };
    let outcome = compile_and(&program, |filter| {
        if stdout
            .write_all(b"C\n")
            .and_then(|()| stdout.flush())
            .is_err()
        {
            return None;
        }
        let mut raw = Vec::new();
        if input.read_to_end(&mut raw).is_err() {
            return None;
        }
        Some(run_filter(filter, &raw))
    });
    match outcome {
        Err(message) => finish_worker(&mut stdout, b'E', &format!("jq: {message}")),
        Ok(None) => 3,
        Ok(Some(Ok(body))) => finish_worker(&mut stdout, b'O', &body),
        Ok(Some(Err(message))) => finish_worker(&mut stdout, b'E', &message),
    }
}

fn finish_worker(stdout: &mut impl Write, kind: u8, body: &str) -> i32 {
    let written = stdout
        .write_all(&[kind])
        .and_then(|()| stdout.write_all(body.as_bytes()))
        .and_then(|()| stdout.flush());
    if written.is_ok() {
        0
    } else {
        3
    }
}

fn run_filter(filter: &jaq_core::Filter<data::JustLut<Val>>, raw: &[u8]) -> Result<String, String> {
    let input = jaq_json::read::parse_single(raw)
        .map_err(|error| format!("result is not JSON: {error}"))?;
    let ctx = Ctx::<data::JustLut<Val>>::new(&filter.lut, Vars::new([]));
    let mut body = String::new();
    for output in filter.id.run((ctx, input)) {
        match output {
            Ok(value) => {
                let text = value.to_string();
                if body.len() + text.len() + 1 > OUTPUT_CAP {
                    return Err(format!(
                        "jq output exceeds {} MiB",
                        OUTPUT_CAP / (1024 * 1024)
                    ));
                }
                body.push_str(&text);
                body.push('\n');
            }
            Err(exception) => {
                return Err(match exception.get_err() {
                    Ok(error) => format!("jq: {error}"),
                    // `halt` would end the process; here it ends the program.
                    Err(_) => "jq: halt is not supported in a view".into(),
                });
            }
        }
    }
    Ok(body)
}

/// How the app runs jq programs.
#[derive(Debug, Clone)]
pub enum Runner {
    /// Start `program args…` as a worker process per call (production).
    Process { program: PathBuf, args: Vec<String> },
    /// Run in the calling process. Only for tests of code around the filter:
    /// a runaway program cannot be stopped and a deep recursion aborts.
    #[cfg(feature = "inline")]
    Inline,
}

impl Runner {
    /// The current executable, started with [`WORKER_FLAG`].
    pub fn current_exe() -> Result<Self, String> {
        let program = std::env::current_exe().map_err(|error| error.to_string())?;
        Ok(Self::Process {
            program,
            args: vec![WORKER_FLAG.into()],
        })
    }
}

enum Job {
    Process {
        child: Child,
        stdin: Option<ChildStdin>,
        replies: mpsc::Receiver<Vec<u8>>,
    },
    #[cfg(feature = "inline")]
    Inline(String),
}

impl Job {
    fn start(runner: &Runner, program: &str, deadline: Duration) -> Result<Self, String> {
        match runner {
            Runner::Process { program: exe, args } => start_process(exe, args, program, deadline),
            #[cfg(feature = "inline")]
            Runner::Inline => {
                let owned = program.to_owned();
                std::thread::Builder::new()
                    .stack_size(64 * 1024 * 1024)
                    .spawn(move || compile_and(&owned, |_| ()))
                    .map_err(|error| error.to_string())?
                    .join()
                    .map_err(|_| "jq compiler failed".to_string())?
                    .map_err(|error| format!("jq: {error}"))?;
                Ok(Self::Inline(program.to_owned()))
            }
        }
    }

    fn run(mut self, input: Vec<u8>, deadline: Duration) -> Result<Vec<Value>, String> {
        let reply = match &mut self {
            Self::Process {
                child,
                stdin,
                replies,
            } => {
                let mut pipe = stdin.take().ok_or("jq worker has no stdin")?;
                // A worker that ends early closes its stdin; the write error is moot.
                let writer = std::thread::spawn(move || {
                    let _ = pipe.write_all(&input);
                });
                let reply = replies.recv_timeout(deadline);
                if reply.is_err() {
                    let _ = child.kill();
                }
                let status = child.wait();
                let _ = writer.join();
                match reply {
                    Ok(reply) if !reply.is_empty() => reply,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        return Err(format!(
                            "jq program did not finish within {} ms and was stopped",
                            deadline.as_millis()
                        ))
                    }
                    _ => {
                        let status =
                            status.map_or_else(|error| error.to_string(), |s| s.to_string());
                        return Err(format!(
                            "jq worker ended without an answer ({status}); a deeply recursive program overflows its stack"
                        ));
                    }
                }
            }
            #[cfg(feature = "inline")]
            Self::Inline(program) => {
                match compile_and(program, |filter| run_filter(filter, &input)) {
                    Ok(Ok(body)) => format!("O{body}").into_bytes(),
                    Ok(Err(message)) => format!("E{message}").into_bytes(),
                    Err(message) => format!("Ejq: {message}").into_bytes(),
                }
            }
        };
        match reply.split_first() {
            Some((b'O', body)) => serde_json::Deserializer::from_slice(body)
                .into_iter::<Value>()
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| format!("jq produced a value that is not JSON: {error}")),
            Some((b'E', message)) => Err(String::from_utf8_lossy(message).into_owned()),
            _ => Err("jq worker gave no answer".into()),
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        #[allow(irrefutable_let_patterns)]
        if let Self::Process { child, .. } = self {
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

fn start_process(
    exe: &Path,
    args: &[String],
    program: &str,
    deadline: Duration,
) -> Result<Job, String> {
    let mut command = Command::new(exe);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot start the jq worker: {error}"))?;
    let stdout = child.stdout.take().ok_or("jq worker has no stdout")?;
    let mut stdin = child.stdin.take().ok_or("jq worker has no stdin")?;
    let (send, replies) = mpsc::channel();
    // One reader per worker: the compile reply (a line), then the answer.
    std::thread::Builder::new()
        .name("view-worker-out".into())
        .spawn(move || {
            let mut reader = std::io::BufReader::new(stdout);
            let mut first = Vec::new();
            let _ = std::io::BufRead::read_until(&mut reader, b'\n', &mut first);
            let compiled = first == b"C\n";
            if send.send(first).is_err() || !compiled {
                return;
            }
            let mut rest = Vec::new();
            let limit = (OUTPUT_CAP + 1024 * 1024) as u64;
            let _ = reader.take(limit).read_to_end(&mut rest);
            let _ = send.send(rest);
        })
        .map_err(|error| error.to_string())?;
    let mut line = serde_json::to_vec(program).map_err(|error| error.to_string())?;
    line.push(b'\n');
    let written = stdin.write_all(&line).and_then(|()| stdin.flush());
    let first = replies.recv_timeout(deadline);
    // From here on, dropping the job stops the worker.
    let job = Job::Process {
        child,
        stdin: Some(stdin),
        replies,
    };
    if written.is_err() {
        return Err("jq worker closed its input".into());
    }
    match first {
        Ok(first) if first == b"C\n" => Ok(job),
        Ok(first) if first.first() == Some(&b'E') => {
            Err(String::from_utf8_lossy(&first[1..]).into_owned())
        }
        Ok(_) | Err(mpsc::RecvTimeoutError::Disconnected) => Err(
            "jq worker ended while compiling; a deeply nested program overflows its stack".into(),
        ),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(format!(
            "jq program did not compile within {} ms",
            deadline.as_millis()
        )),
    }
}

/// A view whose program compiled, waiting for the method's result
/// ([`ViewEngine::prepare`]). Dropping it stops its worker.
pub struct Prepared {
    spec: ViewSpec,
    job: Option<Job>,
}

/// Applies views to method results (AU-016..AU-018).
#[derive(Debug)]
pub struct ViewEngine {
    runner: Runner,
    dump_dir: Option<PathBuf>,
    dump_cap: u64,
    deadline: Duration,
    seq: AtomicU64,
}

/// A part of the answer that `maxBytes` cut.
fn cut_entry(path: &str, kept: usize, of: usize) -> Value {
    json!({ "path": path, "kept": kept, "of": of })
}

impl ViewEngine {
    pub fn new(runner: Runner, dump_dir: Option<PathBuf>) -> Self {
        Self {
            runner,
            dump_dir,
            dump_cap: DEFAULT_DUMP_CAP,
            deadline: DEFAULT_DEADLINE,
            seq: AtomicU64::new(0),
        }
    }

    #[must_use]
    pub fn with_dump_cap(mut self, cap: u64) -> Self {
        self.dump_cap = cap;
        self
    }

    #[must_use]
    pub fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    /// Check a view and compile its program, before the method runs
    /// (AU-018). An error here means the method must not run.
    pub fn prepare(&self, spec: ViewSpec) -> Result<Prepared, String> {
        spec.check()?;
        let job = match &spec.jq {
            Some(program) => Some(
                Job::start(&self.runner, program, self.deadline)
                    .map_err(|error| format!("view: {error}"))?,
            ),
            None => None,
        };
        Ok(Prepared { spec, job })
    }

    /// [`Self::prepare`] then [`Self::finish`], for callers that already ran
    /// the method.
    pub fn apply(&self, method: &str, spec: &ViewSpec, result: &Value) -> Result<Value, String> {
        let prepared = self.prepare(spec.clone())?;
        self.finish(method, prepared, result)
    }

    /// Shape a method's result. The answer is `{result, view: {fullBytes,
    /// returnedBytes, outputs, truncated, cut?, dumpPath?, dumpBytes?}}`. An
    /// error means the method already ran; it says so.
    pub fn finish(
        &self,
        method: &str,
        prepared: Prepared,
        result: &Value,
    ) -> Result<Value, String> {
        let Prepared { spec, job } = prepared;
        let full = serde_json::to_vec(result).map_err(|error| error.to_string())?;
        let mut meta = Map::new();
        meta.insert("fullBytes".into(), json!(full.len()));
        let mut dumped = None;
        if spec.dump {
            let (path, bytes) = self.dump(method, &full)?;
            meta.insert("dumpPath".into(), json!(path.to_string_lossy()));
            meta.insert("dumpBytes".into(), json!(bytes));
            dumped = Some(path);
        }
        let already_ran = |error: String| {
            let mut message = format!("view: {error} (the method itself already ran");
            if let Some(path) = &dumped {
                message.push_str("; its full result is in ");
                message.push_str(&path.to_string_lossy());
            }
            message.push(')');
            message
        };
        let (mut shaped, outputs) = match job {
            Some(job) => {
                let mut outputs = job.run(full, self.deadline).map_err(already_ran)?;
                let count = outputs.len();
                let value = if count == 1 {
                    outputs.pop().unwrap_or(Value::Null)
                } else {
                    Value::Array(outputs)
                };
                (value, count)
            }
            None => (result.clone(), 1),
        };
        meta.insert("outputs".into(), json!(outputs));
        let mut cuts = Vec::new();
        if let Some(max) = spec.max_bytes {
            let max = usize::try_from(max).unwrap_or(usize::MAX);
            cuts = cut_to_fit(&mut shaped, max);
        }
        let returned = serde_json::to_vec(&shaped).map_or(0, |bytes| bytes.len());
        meta.insert("returnedBytes".into(), json!(returned));
        meta.insert("truncated".into(), json!(!cuts.is_empty()));
        if !cuts.is_empty() {
            meta.insert("cut".into(), Value::Array(cuts));
        }
        Ok(json!({ "result": shaped, "view": Value::Object(meta) }))
    }

    /// AU-017: unfiltered result into the dump folder only, capped.
    fn dump(&self, method: &str, bytes: &[u8]) -> Result<(PathBuf, usize), String> {
        let dir = self
            .dump_dir
            .as_ref()
            .ok_or("view: no dump folder is available")?;
        std::fs::create_dir_all(dir).map_err(|error| format!("view: dump folder: {error}"))?;
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis());
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let safe: String = method
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .take(64)
            .collect();
        let path = dir.join(format!("{safe}-{millis}-{seq}.json"));
        std::fs::write(&path, bytes).map_err(|error| format!("view: dump: {error}"))?;
        prune_dumps(dir, self.dump_cap, &path);
        Ok((path, bytes.len()))
    }
}

/// Delete the oldest dumps until all of them fit in `cap`; never the newest.
fn prune_dumps(dir: &Path, cap: u64, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf, u64)> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            meta.is_file().then(|| {
                (
                    meta.modified().unwrap_or(UNIX_EPOCH),
                    entry.path(),
                    meta.len(),
                )
            })
        })
        .collect();
    files.sort();
    let mut total: u64 = files.iter().map(|(_, _, len)| len).sum();
    for (_, path, len) in files {
        if total <= cap {
            break;
        }
        if path == keep {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

fn json_len(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(0, |bytes| bytes.len())
}

/// Cut `value` until its compact JSON fits in `max` bytes, dropping whole
/// trailing elements of the largest arrays first. Returns one entry per cut;
/// when nothing short of dropping everything fits, the value becomes `null`.
pub fn cut_to_fit(value: &mut Value, max: usize) -> Vec<Value> {
    let mut cuts = Vec::new();
    let mut size = json_len(value);
    while size > max {
        let Some((pointer, array_bytes)) = largest_array(value, "") else {
            break;
        };
        let Some(Value::Array(items)) = value.pointer_mut(&pointer) else {
            break;
        };
        let of = items.len();
        let outside = size - array_bytes;
        // `[a,b,c]`: 2 brackets, the elements, one comma between each pair.
        let mut kept = 0;
        let mut bytes = 2;
        for item in items.iter() {
            let next = bytes + json_len(item) + usize::from(kept > 0);
            if outside + next > max {
                break;
            }
            bytes = next;
            kept += 1;
        }
        items.truncate(kept);
        cuts.push(cut_entry(&pointer, kept, of));
        size = json_len(value);
    }
    if size > max {
        *value = Value::Null;
        cuts.push(cut_entry("", 0, 1));
    }
    cuts
}

/// JSON pointer and size of the largest non-empty array in `value`.
fn largest_array(value: &Value, pointer: &str) -> Option<(String, usize)> {
    let mut best: Option<(String, usize)> = None;
    let mut consider = |candidate: Option<(String, usize)>| {
        if let Some(found) = candidate {
            if best.as_ref().is_none_or(|current| found.1 > current.1) {
                best = Some(found);
            }
        }
    };
    match value {
        Value::Array(items) => {
            if !items.is_empty() {
                consider(Some((pointer.to_owned(), json_len(value))));
            }
            for (index, item) in items.iter().enumerate() {
                consider(largest_array(item, &format!("{pointer}/{index}")));
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                let escaped = key.replace('~', "~0").replace('/', "~1");
                consider(largest_array(item, &format!("{pointer}/{escaped}")));
            }
        }
        _ => {}
    }
    best
}

/// The dump folder under an app data folder.
pub fn dump_dir_in(app_data: &Path) -> PathBuf {
    app_data.join(DUMP_DIR_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    // AU-016
    #[test]
    fn au_016_take_view_strips_the_view_and_keeps_the_rest() {
        let mut params =
            Some(json!({"limit": 3, "view": {"jq": ".rows", "maxBytes": 100, "dump": true}}));
        let view = take_view(&mut params).unwrap().unwrap();
        assert_eq!(params, Some(json!({"limit": 3})));
        assert_eq!(view.jq.as_deref(), Some(".rows"));
        assert_eq!(view.max_bytes, Some(100));
        assert!(view.dump);

        let mut none = Some(json!({"limit": 3}));
        assert_eq!(take_view(&mut none).unwrap(), None);
        assert_eq!(none, Some(json!({"limit": 3})));
        let mut null = Some(json!({"view": null}));
        assert_eq!(take_view(&mut null).unwrap(), None);
        assert_eq!(take_view(&mut None).unwrap(), None);
    }

    // AU-017
    #[test]
    fn au_017_dump_must_be_a_boolean_not_a_path() {
        let mut params = Some(json!({"view": {"dump": "/etc/passwd"}}));
        assert!(take_view(&mut params).unwrap_err().contains("view"));
        let mut params = Some(json!({"view": {"dumpPath": "/tmp/x"}}));
        assert!(take_view(&mut params).unwrap_err().contains("dumpPath"));
    }

    // AU-018
    #[test]
    fn au_018_check_refuses_limits_out_of_range() {
        assert!(ViewSpec {
            jq: Some(" ".into()),
            ..ViewSpec::default()
        }
        .check()
        .is_err());
        assert!(ViewSpec {
            jq: Some("x".repeat(MAX_PROGRAM_BYTES + 1)),
            ..ViewSpec::default()
        }
        .check()
        .is_err());
        assert!(ViewSpec {
            max_bytes: Some(0),
            ..ViewSpec::default()
        }
        .check()
        .is_err());
        assert!(ViewSpec {
            max_bytes: Some(MAX_MAX_BYTES + 1),
            ..ViewSpec::default()
        }
        .check()
        .is_err());
        assert!(ViewSpec {
            jq: Some(".rows".into()),
            max_bytes: Some(10),
            dump: true
        }
        .check()
        .is_ok());
    }

    // AU-018
    #[test]
    fn au_018_cut_keeps_whole_elements_of_the_largest_array() {
        let rows: Vec<Value> = (0..100)
            .map(|idx| json!({"idx": idx, "name": "Speed"}))
            .collect();
        let mut value = json!({"total": 100, "rows": rows});
        let cuts = cut_to_fit(&mut value, 200);
        assert!(json_len(&value) <= 200);
        assert_eq!(value["total"], 100);
        let kept = value["rows"].as_array().unwrap().len();
        assert!(kept > 0 && kept < 100);
        assert_eq!(
            cuts,
            vec![json!({"path": "/rows", "kept": kept, "of": 100})]
        );
        assert_eq!(value["rows"][kept - 1]["idx"], kept - 1);
    }

    // AU-018
    #[test]
    fn au_018_cut_that_cannot_fit_returns_null() {
        let mut value = json!({"hex": "00".repeat(500)});
        let cuts = cut_to_fit(&mut value, 100);
        assert_eq!(value, Value::Null);
        assert_eq!(cuts, vec![json!({"path": "", "kept": 0, "of": 1})]);
        let mut small = json!([1, 2, 3]);
        assert_eq!(cut_to_fit(&mut small, 100), Vec::<Value>::new());
        assert_eq!(small, json!([1, 2, 3]));
    }

    // AU-017
    #[test]
    fn au_017_prune_deletes_oldest_first_and_keeps_the_newest() {
        let dir = std::env::temp_dir().join(format!("radeau-view-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut paths = Vec::new();
        for index in 0..4 {
            let path = dir.join(format!("m-{index}.json"));
            std::fs::write(&path, vec![b'1'; 100]).unwrap();
            paths.push(path);
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::write(dir.join("notes.txt"), vec![b'x'; 1000]).unwrap();
        prune_dumps(&dir, 250, &paths[3]);
        assert!(!paths[0].exists());
        assert!(!paths[1].exists());
        assert!(paths[2].exists());
        assert!(paths[3].exists());
        assert!(dir.join("notes.txt").exists(), "only dumps are pruned");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
