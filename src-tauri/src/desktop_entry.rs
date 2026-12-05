//! VU-032: on Linux, the first start installs the application's desktop entry
//! and icon in the user's data folder when they are missing, so a dock shows
//! the RadEAU icon for an AppImage or a tarball (a package installs its own).
//!
//! The window has no GTK application id, so GTK names it after the program:
//! WM_CLASS `radeau` / `Radeau` on X11, app id `radeau` on Wayland. Docks
//! match that name to `radeau.desktop`, which names the icon `radeau`.
use std::path::{Path, PathBuf};

pub const DESKTOP_FILE: &str = "radeau.desktop";
const ICON_NAME: &str = "radeau";
/// Marks an entry this module wrote, so it may rewrite it after a move.
const MARKER: &str = "X-RadEAU-Installed-By=radeau";

const ICONS: &[(u32, &[u8])] = &[
    (32, include_bytes!("../icons/32x32.png")),
    (64, include_bytes!("../icons/64x64.png")),
    (128, include_bytes!("../icons/128x128.png")),
    (256, include_bytes!("../icons/128x128@2x.png")),
    (512, include_bytes!("../icons/icon.png")),
];

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// The entry was written (first start, or ours pointed at a moved file).
    pub entry_written: bool,
    /// Icon sizes written.
    pub icons_written: Vec<u32>,
    /// Why nothing was done, when nothing was.
    pub skipped: Option<String>,
}

/// Quotes an Exec argument per the Desktop Entry spec when it needs it.
fn exec_arg(path: &Path) -> String {
    let s = path.display().to_string();
    if !s
        .chars()
        .any(|c| c.is_whitespace() || "\"'\\><~|&;$*?#()`".contains(c))
    {
        return s;
    }
    let mut out = String::from("\"");
    for c in s.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    // A literal backslash in a desktop file string is itself escaped.
    out.replace('\\', "\\\\")
}

pub fn entry_text(exec: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=RadEAU\n\
         GenericName=Automotive Ethernet analyzer\n\
         Comment=Automotive Ethernet network analysis (SOME/IP, SOME/IP-SD, gPTP)\n\
         Exec={}\n\
         Icon={ICON_NAME}\n\
         Terminal=false\n\
         Categories=Development;\n\
         StartupWMClass=Radeau\n\
         StartupNotify=true\n\
         {MARKER}\n",
        exec_arg(exec)
    )
}

/// The program the entry should start: the AppImage when running from one
/// (its mount point changes at every start), else this executable.
pub fn exec_path() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| std::env::current_exe().ok())
}

/// The Exec target of an entry, unquoted.
fn entry_exec(text: &str) -> Option<String> {
    let line = text.lines().find_map(|l| l.strip_prefix("Exec="))?;
    let line = line.trim();
    if let Some(rest) = line.strip_prefix('"') {
        let unescaped = rest.replace("\\\\", "\\");
        let mut out = String::new();
        let mut chars = unescaped.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => out.extend(chars.next()),
                '"' => break,
                _ => out.push(c),
            }
        }
        Some(out)
    } else {
        line.split_whitespace().next().map(str::to_string)
    }
}

/// Installs into `data_home` (normally `~/.local/share`) unless a system
/// entry in one of `data_dirs` already provides RadEAU.
pub fn install(data_home: &Path, data_dirs: &[PathBuf], exec: &Path) -> Result<Report, String> {
    let mut report = Report::default();
    if let Some(system) = data_dirs
        .iter()
        .map(|d| d.join("applications"))
        .flat_map(|d| [d.join(DESKTOP_FILE), d.join("RadEAU.desktop")])
        .find(|p| p.is_file())
    {
        report.skipped = Some(format!("installed by a package: {}", system.display()));
        return Ok(report);
    }
    let apps = data_home.join("applications");
    let entry = apps.join(DESKTOP_FILE);
    let write = match std::fs::read_to_string(&entry) {
        Err(_) => true,
        // Ours, but the program moved (a re-downloaded AppImage): follow it.
        Ok(text) => {
            text.contains(MARKER)
                && entry_exec(&text).is_none_or(|e| e != exec.display().to_string())
                && entry_exec(&text).is_none_or(|e| !Path::new(&e).is_file())
        }
    };
    if write {
        std::fs::create_dir_all(&apps).map_err(|e| format!("{}: {e}", apps.display()))?;
        std::fs::write(&entry, entry_text(exec))
            .map_err(|e| format!("{}: {e}", entry.display()))?;
        report.entry_written = true;
    }
    for (size, bytes) in ICONS {
        let dir = data_home
            .join("icons/hicolor")
            .join(format!("{size}x{size}"))
            .join("apps");
        let file = dir.join(format!("{ICON_NAME}.png"));
        if file.is_file() {
            continue;
        }
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        std::fs::write(&file, bytes).map_err(|e| format!("{}: {e}", file.display()))?;
        report.icons_written.push(*size);
    }
    if !report.icons_written.is_empty() {
        // Icon themes cache by directory time; a touched theme dir is rescanned.
        let _ = std::fs::File::open(data_home.join("icons/hicolor")).and_then(|f| f.sync_all());
    }
    if report.entry_written || !report.icons_written.is_empty() {
        // Best effort: refresh the MIME/desktop cache where the tool exists.
        let _ = std::process::Command::new("update-desktop-database")
            .arg(&apps)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    Ok(report)
}

/// XDG base directories from the environment, with the spec's defaults.
fn xdg_dirs() -> Option<(PathBuf, Vec<PathBuf>)> {
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    let dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let dirs = dirs
        .split(':')
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .collect();
    Some((data_home, dirs))
}

/// VU-032 at start. Debug builds skip it unless `RADEAU_DESKTOP_ENTRY=1`
/// (a developer's target/debug binary is not worth a dock entry);
/// `RADEAU_DESKTOP_ENTRY=0` turns it off everywhere.
pub fn install_at_start() {
    let env = std::env::var("RADEAU_DESKTOP_ENTRY").ok();
    let wanted = match env.as_deref() {
        Some("0") => false,
        Some("1") => true,
        _ => !cfg!(debug_assertions),
    };
    if !wanted {
        return;
    }
    let (Some((data_home, dirs)), Some(exec)) = (xdg_dirs(), exec_path()) else {
        return;
    };
    let result = install(&data_home, &dirs, &exec);
    let (level, data) = match &result {
        Ok(r) => (
            crate::log::Level::Info,
            serde_json::json!({
                "entryWritten": r.entry_written,
                "iconsWritten": r.icons_written,
                "skipped": r.skipped,
                "dir": data_home.display().to_string(),
            }),
        ),
        Err(e) => (crate::log::Level::Warn, serde_json::json!({ "error": e })),
    };
    if result.as_ref().is_err()
        || result
            .as_ref()
            .is_ok_and(|r| r.entry_written || !r.icons_written.is_empty())
    {
        crate::log::log(level, "desktop", "desktop entry and icon", data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("radeau-de-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn first_start_installs_entry_and_icons_vu_032() {
        // VU-032: first start.
        let home = tmp("first");
        let exe = home.join("RadEAU_0.1.24_amd64.AppImage");
        std::fs::write(&exe, b"").unwrap();
        let r = install(&home, &[], &exe).unwrap();
        assert!(r.entry_written);
        assert_eq!(r.icons_written, vec![32, 64, 128, 256, 512]);
        let text = std::fs::read_to_string(home.join("applications/radeau.desktop")).unwrap();
        assert!(text.contains(&format!("Exec={}", exe.display())), "{text}");
        assert!(text.contains("Icon=radeau") && text.contains("StartupWMClass=Radeau"));
        let png = std::fs::read(home.join("icons/hicolor/256x256/apps/radeau.png")).unwrap();
        assert_eq!(&png[..4], b"\x89PNG");
        // Second start: nothing to do.
        assert_eq!(install(&home, &[], &exe).unwrap(), Report::default());
    }

    #[test]
    fn keeps_user_and_package_entries_follows_a_moved_appimage_vu_032() {
        // VU-032: what is never touched, and a moved AppImage.
        let home = tmp("keep");
        let apps = home.join("applications");
        std::fs::create_dir_all(&apps).unwrap();
        let exe = home.join("my dir/RadEAU.AppImage");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"").unwrap();
        // A user's own entry is never touched.
        std::fs::write(apps.join(DESKTOP_FILE), "[Desktop Entry]\nExec=/opt/x\n").unwrap();
        assert!(!install(&home, &[], &exe).unwrap().entry_written);
        // Ours pointing at a file that is gone: rewritten, path quoted.
        std::fs::write(
            apps.join(DESKTOP_FILE),
            entry_text(Path::new("/gone/RadEAU.AppImage")),
        )
        .unwrap();
        assert!(install(&home, &[], &exe).unwrap().entry_written);
        let text = std::fs::read_to_string(apps.join(DESKTOP_FILE)).unwrap();
        assert_eq!(
            entry_exec(&text).unwrap(),
            exe.display().to_string(),
            "{text}"
        );
        assert!(text.contains("Exec=\""), "{text}");
        // A package entry in the system data dirs wins.
        let sys = tmp("sys");
        std::fs::create_dir_all(sys.join("applications")).unwrap();
        std::fs::write(sys.join("applications/radeau.desktop"), "").unwrap();
        let fresh = tmp("fresh");
        let r = install(&fresh, &[sys], &exe).unwrap();
        assert!(r.skipped.is_some() && !r.entry_written && r.icons_written.is_empty());
    }
}
