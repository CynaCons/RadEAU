//! Shared harness for the engine integration tests: a radeau-headless child
//! on a free port, a JSON-RPC client, the radeau-mcp bridge when it was
//! built next to it, and a doip-ecu-sim in process.
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

pub struct Headless {
    pub child: Child,
    pub port: u16,
    pub dir: PathBuf,
}

impl Headless {
    pub fn start(tag: &str, args: &[&str]) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "radeau-headless-{tag}-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let stderr = std::fs::File::create(dir.join("stderr.log")).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_radeau-headless"))
            .args(["--port", "0"])
            .args(args)
            .env("XDG_DATA_HOME", dir.join("data"))
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env_remove("RADEAU_AUTOMATION_TOKEN")
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .expect("spawn radeau-headless");
        let mut line = String::new();
        BufReader::new(child.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        let ready: Value =
            serde_json::from_str(&line).unwrap_or_else(|e| panic!("ready line {line:?}: {e}"));
        let port = ready["port"].as_u64().expect("port") as u16;
        Self { child, port, dir }
    }

    pub fn client(&self) -> Rpc {
        Rpc::connect(self.port)
    }

    pub fn stderr(&self) -> String {
        std::fs::read_to_string(self.dir.join("stderr.log")).unwrap_or_default()
    }
}

impl Drop for Headless {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Newline-delimited JSON-RPC 2.0 on the automation port.
pub struct Rpc {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    id: u64,
}

impl Rpc {
    pub fn connect(port: u16) -> Self {
        let stream = TcpStream::connect(("127.0.0.1", port)).expect("connect automation port");
        stream
            .set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        Self {
            reader: BufReader::new(stream.try_clone().unwrap()),
            writer: stream,
            id: 0,
        }
    }

    /// The whole response object (`result` or `error`).
    pub fn raw(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let req = json!({ "jsonrpc": "2.0", "id": self.id, "method": method, "params": params });
        writeln!(self.writer, "{req}").unwrap();
        loop {
            let mut line = String::new();
            self.reader.read_line(&mut line).expect("read response");
            assert!(!line.is_empty(), "automation port closed during {method}");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v.get("id") == Some(&json!(self.id)) {
                return v;
            }
        }
    }

    /// `result`, panicking with the error otherwise.
    pub fn call(&mut self, method: &str, params: Value) -> Value {
        let v = self.raw(method, params.clone());
        match v.get("result") {
            Some(r) => r.clone(),
            None => panic!("{method} {params} -> {v}"),
        }
    }
}

/// radeau-mcp over stdio, forwarding to the automation port (AU-008).
pub struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    id: u64,
}

/// radeau-mcp built next to radeau-headless (a workspace build builds both).
pub fn mcp_binary() -> Option<PathBuf> {
    let exe = Path::new(env!("CARGO_BIN_EXE_radeau-headless"));
    let name = if cfg!(windows) {
        "radeau-mcp.exe"
    } else {
        "radeau-mcp"
    };
    let p = exe.with_file_name(name);
    p.exists().then_some(p)
}

impl Mcp {
    pub fn start(bin: &Path, port: u16) -> Self {
        let mut child = Command::new(bin)
            .env("RADEAU_AUTOMATION_PORT", port.to_string())
            .env_remove("RADEAU_AUTOMATION_TOKEN")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn radeau-mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut m = Self {
            child,
            stdin,
            stdout,
            id: 0,
        };
        let init = m.request("initialize", json!({}));
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        m
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let req = json!({ "jsonrpc": "2.0", "id": self.id, "method": method, "params": params });
        writeln!(self.stdin, "{req}").unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("radeau-mcp answer");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{line:?}: {e}"))
    }

    pub fn tools(&mut self) -> Vec<String> {
        self.request("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    }

    /// `tools/call`: the tool's JSON answer, or `Err(text)` for `isError`.
    pub fn call(&mut self, tool: &str, args: Value) -> Result<Value, String> {
        let v = self.request("tools/call", json!({ "name": tool, "arguments": args }));
        let text = v["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{tool}: {v}"))
            .to_string();
        if v["result"]["isError"] == json!(true) {
            return Err(text);
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn wait_until(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}
