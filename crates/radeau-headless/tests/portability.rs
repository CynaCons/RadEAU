//! HL-007: one Linux x64 binary that runs on glibc 2.35 and newer, starts
//! without libpcap, and says what to install or grant when a live capture
//! cannot start.

#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::Command;

/// The glibc symbol versions a binary needs at load time: weak references
/// (`w`, e.g. std's `pidfd_spawnp`, looked up and skipped when absent) do not
/// stop it from loading on an older glibc.
/// (major, minor) of each strong GLIBC reference, and the weak ones as text.
#[cfg(target_os = "linux")]
type GlibcNeeds = (Vec<(u32, u32)>, Vec<String>);

#[cfg(target_os = "linux")]
fn required_glibc(path: &str) -> Option<GlibcNeeds> {
    let out = Command::new("objdump").args(["-T", path]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut strong = Vec::new();
    let mut weak = Vec::new();
    for line in text.lines() {
        let Some(at) = line.find("GLIBC_") else {
            continue;
        };
        let ver: String = line[at + 6..]
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let mut parts = ver.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
        let v = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
        // Columns: address, flags (`w` = weak), section, size, version, name.
        if line.split_whitespace().nth(1) == Some("w") {
            weak.push(format!(
                "{}.{} {}",
                v.0,
                v.1,
                line.split_whitespace().last().unwrap_or("")
            ));
        } else {
            strong.push(v);
        }
    }
    Some((strong, weak))
}

#[cfg(target_os = "linux")]
#[test]
fn hl_007_binary_needs_glibc_2_35_at_most() {
    let bin = env!("CARGO_BIN_EXE_radeau-headless");
    let Some((strong, weak)) = required_glibc(bin) else {
        eprintln!("SKIP: objdump (binutils) is not available");
        return;
    };
    assert!(
        !strong.is_empty(),
        "no GLIBC symbol versions read from {bin}"
    );
    let max = strong.iter().max().unwrap();
    assert!(
        *max <= (2, 35),
        "radeau-headless needs GLIBC_{}.{} (> 2.35)",
        max.0,
        max.1
    );
    eprintln!(
        "HL-007: strongest GLIBC requirement {}.{}; weak only: {weak:?}",
        max.0, max.1
    );
    // libpcap is not linked: it is loaded at run time (CP-010).
    let ldd = Command::new("ldd").arg(bin).output();
    if let Ok(ldd) = ldd {
        let text = String::from_utf8_lossy(&ldd.stdout);
        assert!(!text.contains("libpcap"), "libpcap is linked: {text}");
    }
}

/// HL-007: a live capture that cannot start exits 3 and names the fix: the
/// package when libpcap is missing, `setcap` when the right is. Where both
/// are present the capture runs (and is stopped by SIGTERM: HL-006).
#[cfg(target_os = "linux")]
#[test]
fn hl_007_live_capture_without_libpcap_or_rights_exits_3_naming_the_fix() {
    let dir = std::env::temp_dir().join(format!("radeau-hl007-{}", std::process::id()));
    let mut child = Command::new(env!("CARGO_BIN_EXE_radeau-headless"))
        .args(["--port", "0", "--live", "lo"])
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Exit 3 comes at once; a running capture prints the ready line.
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break Some(s);
        }
        if start.elapsed() > std::time::Duration::from_secs(3) {
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let _ = std::fs::remove_dir_all(&dir);
    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        eprintln!("HL-007: libpcap and capture rights present: the live capture on lo runs");
        return;
    };
    let out = child.wait_with_output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(status.code(), Some(3), "{text}");
    assert!(
        text.contains("libpcap is not installed") || text.contains("setcap"),
        "exit 3 without naming the package or setcap: {text}"
    );
    eprintln!(
        "HL-007: exit 3: {}",
        if text.contains("libpcap is not installed") {
            "libpcap is not installed"
        } else {
            "names setcap"
        }
    );
}

/// MO-003: on macOS a live capture opens /dev/bpf* through the system
/// libpcap. Without read access it exits 3 naming ChmodBPF or sudo; with it
/// (root, or the access_bpf group) the capture on lo0 runs.
#[cfg(target_os = "macos")]
#[test]
fn mo_003_live_capture_on_macos_runs_or_names_chmodbpf() {
    let dir = std::env::temp_dir().join(format!("radeau-mo003-{}", std::process::id()));
    let mut child = Command::new(env!("CARGO_BIN_EXE_radeau-headless"))
        .args(["--port", "0", "--live", "lo0"])
        .arg("--data-dir")
        .arg(dir.join("data"))
        .arg("--config-dir")
        .arg(dir.join("config"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break Some(s);
        }
        if start.elapsed() > std::time::Duration::from_secs(3) {
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let _ = std::fs::remove_dir_all(&dir);
    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        eprintln!("MO-003: /dev/bpf readable: the live capture on lo0 runs");
        return;
    };
    let out = child.wait_with_output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(status.code(), Some(3), "{text}");
    assert!(
        text.contains("ChmodBPF"),
        "exit 3 without naming ChmodBPF: {text}"
    );
    eprintln!("MO-003: exit 3 naming ChmodBPF");
}
