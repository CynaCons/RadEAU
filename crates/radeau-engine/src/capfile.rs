//! Capture files as they are on disk (SRS_capture §14, CP-040): a gzip
//! compressed pcap/pcapng (Wireshark's `.pcapng.gz`) is recognised by its
//! magic, not its name, and inflated once into a cache file, so every reader
//! (replay, seek, Trace file mode, Signals, analysis) reads and seeks a plain
//! file. The cache is keyed by path, size and modification time.
//!
//! CN-007: a CAN log (ASC, BLF, `candump -L`), also gzip compressed, is
//! converted to pcapng in the same way, and what the conversion could not read
//! is kept beside it.
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use radeau_pcap::canlog::{self, LogFormat};
use serde::{Deserialize, Serialize};

const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];

/// True when the file starts with the gzip magic.
pub fn is_gzip(path: &str) -> bool {
    let mut magic = [0u8; 2];
    File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_ok_and(|()| magic == GZIP_MAGIC)
}

fn cache_dir() -> PathBuf {
    std::env::temp_dir().join("radeau-gunzip")
}

fn cache_path(path: &str) -> io::Result<PathBuf> {
    use std::hash::{Hash, Hasher};
    let meta = std::fs::metadata(path)?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| PathBuf::from(path))
        .hash(&mut hasher);
    meta.len().hash(&mut hasher);
    meta.modified().ok().hash(&mut hasher);
    Ok(cache_dir().join(format!("{:016x}.pcap", hasher.finish())))
}

/// The capture file to read for `path`: `path` itself, its inflated copy, or
/// the pcapng converted from a log.
pub fn resolve(path: &str) -> Result<PathBuf, String> {
    let plain = inflated(path)?;
    match log_format(&plain) {
        Some(format) => converted(path, &plain, format),
        None => Ok(plain),
    }
}

/// The log format of the file, by its first bytes.
fn log_format(path: &Path) -> Option<LogFormat> {
    let mut head = Vec::with_capacity(512);
    File::open(path)
        .ok()?
        .take(512)
        .read_to_end(&mut head)
        .ok()?;
    canlog::detect(&head)
}

/// The offset from UTC of the local wall-clock time `seconds`.
fn local_offset(seconds: i64) -> i64 {
    use chrono::{DateTime, Local, TimeZone};
    DateTime::from_timestamp(seconds, 0)
        .and_then(|wall| Local.from_local_datetime(&wall.naive_utc()).earliest())
        .map_or(0, |local| i64::from(local.offset().local_minus_utc()))
}

fn report_path(target: &Path) -> PathBuf {
    target.with_extension("json")
}

/// CN-007: `plain`, the log behind `path`, as pcapng in the cache.
fn converted(path: &str, plain: &Path, format: LogFormat) -> Result<PathBuf, String> {
    let target = cache_path(path)
        .map_err(|e| format!("stat {path}: {e}"))?
        .with_extension("pcapng");
    if target.is_file() && report_path(&target).is_file() {
        return Ok(target);
    }
    std::fs::create_dir_all(cache_dir()).map_err(|e| format!("log cache: {e}"))?;
    let partial = target.with_extension(format!("part{}", std::process::id()));
    let convert = || -> io::Result<()> {
        let input = io::BufReader::new(File::open(plain)?);
        let output = io::BufWriter::new(File::create(&partial)?);
        let report = canlog::convert(input, format, output, local_offset)?;
        let summary = LogSummary::from(report);
        std::fs::write(report_path(&target), serde_json::to_vec(&summary)?)?;
        std::fs::rename(&partial, &target)
    };
    convert().map_err(|e| {
        let _ = std::fs::remove_file(&partial);
        format!("read {} log {path}: {e}", format.name())
    })?;
    Ok(target)
}

/// CN-007: what reading a log left out, for the open summary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogSummary {
    /// `ASC`, `BLF` or `candump`.
    pub format: String,
    pub skipped: Vec<LogSkipped>,
    /// Where reading stopped before the end of a damaged file.
    pub stopped: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogSkipped {
    pub kind: String,
    pub count: u64,
}

impl From<canlog::LogReport> for LogSummary {
    fn from(report: canlog::LogReport) -> Self {
        Self {
            format: report.format.name().into(),
            skipped: report
                .skipped
                .into_iter()
                .map(|(kind, count)| LogSkipped { kind, count })
                .collect(),
            stopped: report.stopped,
        }
    }
}

/// The summary of the log at `path`, once [`resolve`] has converted it.
pub fn log_summary(path: &str) -> Option<LogSummary> {
    let target = cache_path(path).ok()?.with_extension("pcapng");
    let bytes = std::fs::read(report_path(&target)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// `path` without its gzip compression.
fn inflated(path: &str) -> Result<PathBuf, String> {
    if !is_gzip(path) {
        return Ok(PathBuf::from(path));
    }
    let target = cache_path(path).map_err(|e| format!("stat {path}: {e}"))?;
    if target.is_file() {
        return Ok(target);
    }
    std::fs::create_dir_all(cache_dir()).map_err(|e| format!("gunzip cache: {e}"))?;
    let partial = target.with_extension(format!("part{}", std::process::id()));
    let inflate = || -> io::Result<()> {
        let input = File::open(path)?;
        // MultiGzDecoder: `cat a.gz b.gz` style members read as one stream.
        let mut decoder = flate2::read::MultiGzDecoder::new(io::BufReader::new(input));
        let mut out = io::BufWriter::new(File::create(&partial)?);
        io::copy(&mut decoder, &mut out)?;
        out.flush()?;
        drop(out);
        std::fs::rename(&partial, &target)
    };
    inflate().map_err(|e| {
        let _ = std::fs::remove_file(&partial);
        format!("gunzip {path}: {e}")
    })?;
    Ok(target)
}

/// CP-043: a capture file as the readers see it — one plain file, or the
/// parts of a rotated recording chained into one stream. Each RadEAU part is
/// a complete pcapng section, so the chain is a valid multi-section pcapng:
/// frame numbers, times and stream offsets run on across the parts.
pub struct CapFile {
    parts: Vec<(File, u64)>,
    /// Stream offset at which each part starts.
    starts: Vec<u64>,
    len: u64,
    current: usize,
    pos: u64,
}

impl CapFile {
    fn new(parts: Vec<(File, u64)>) -> Self {
        let mut starts = Vec::with_capacity(parts.len());
        let mut len = 0u64;
        for (_, part_len) in &parts {
            starts.push(len);
            len += part_len;
        }
        Self {
            parts,
            starts,
            len,
            current: 0,
            pos: 0,
        }
    }

    /// Bytes of the whole stream (every part, inflated).
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Read for CapFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let last = self.parts.len().saturating_sub(1);
        while let Some((file, part_len)) = self.parts.get_mut(self.current) {
            // A part before the last ends at the length it had when the set
            // opened, where the next part's stream offsets start; only the
            // last part (a recording still being written) may run on.
            let n = if self.current < last {
                let left = (self.starts[self.current] + *part_len).saturating_sub(self.pos);
                let take = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
                if take == 0 && !buf.is_empty() {
                    0
                } else {
                    file.read(&mut buf[..take])?
                }
            } else {
                file.read(buf)?
            };
            if n > 0 || buf.is_empty() {
                self.pos += n as u64;
                return Ok(n);
            }
            // The part ended: the stream goes on at the start of the next.
            self.pos = self.starts[self.current] + *part_len;
            self.current += 1;
            if let Some((next, _)) = self.parts.get_mut(self.current) {
                next.seek(SeekFrom::Start(0))?;
            }
        }
        Ok(0)
    }
}

impl Seek for CapFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before start"))?;
        let part = self
            .starts
            .partition_point(|start| *start <= target)
            .saturating_sub(1);
        self.current = part;
        if let Some((file, _)) = self.parts.get_mut(part) {
            file.seek(SeekFrom::Start(target - self.starts[part]))?;
        }
        self.pos = target;
        Ok(target)
    }
}

/// CP-043: a part of a rotated recording, `radeau-<start>.pcapng` (part 0)
/// or `radeau-<start>-NNN.pcapng`, optionally gzip-compressed (`.gz`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct PartName {
    stem: String,
    part: u32,
}

fn part_name(name: &str) -> Option<PartName> {
    let base = name
        .strip_suffix(".pcapng.gz")
        .or_else(|| name.strip_suffix(".pcapng"))?;
    let rest = base.strip_prefix("radeau-")?;
    // Byte positions below: a non-ASCII name (any file in the folder) is
    // not a part, never a split inside a character.
    if !rest.is_ascii() {
        return None;
    }
    let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
    let (stamp, part) = match rest.len() {
        15 => (rest, 0),
        19 => {
            let (stamp, number) = rest.split_at(15);
            let number = number.strip_prefix('-')?;
            if !digits(number, 3) {
                return None;
            }
            (stamp, number.parse().ok()?)
        }
        _ => return None,
    };
    let (date, time) = stamp.split_once('-')?;
    if !digits(date, 8) || !digits(time, 6) || (part == 0 && rest.len() != 15) {
        return None;
    }
    Some(PartName {
        stem: format!("radeau-{stamp}"),
        part,
    })
}

/// CP-043: the parts of a rotated recording a path belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RotatedSet {
    /// Part files in order, the opened one among them.
    pub parts: Vec<PathBuf>,
    /// Parts the set stops at: missing, unreadable or of another session,
    /// with the reason (`radeau-…-001.pcapng: missing`).
    pub gaps: Vec<String>,
}

/// Paths opened with `replay_open {set: false}`: read alone, not as a set.
static SINGLE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn key(path: &str) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path))
}

/// CP-043: `single` reads `path` alone from now on (every reader: replay,
/// Trace file mode, Signals, DoIP console); `false` reads its set. True
/// when this changes how the path reads.
pub fn set_single(path: &str, single: bool) -> bool {
    let path = key(path);
    let Ok(mut list) = SINGLE.lock() else {
        return false;
    };
    let was = list.contains(&path);
    list.retain(|p| *p != path);
    if single {
        list.push(path);
    }
    was != single
}

fn is_single(path: &str) -> bool {
    let path = key(path);
    SINGLE.lock().is_ok_and(|list| list.contains(&path))
}

type CommentKey = (PathBuf, u64, Option<std::time::SystemTime>);
type Comment = Result<Option<String>, String>;

/// Section comments read, by path, size and modification time: every open
/// of a set (each Trace page, seek or Signals read) checks all its parts.
static COMMENTS: Mutex<Vec<(CommentKey, Comment)>> = Mutex::new(Vec::new());
/// Comments kept, at most (the oldest go first).
const COMMENTS_KEPT: usize = 1_024;

/// The section comment of a capture file (RadEAU writes the session in it),
/// `Err` when the file does not read as pcapng; cached while the file is
/// unchanged.
fn session_comment(path: &Path) -> Comment {
    let key = std::fs::metadata(path)
        .ok()
        .map(|m| (path.to_path_buf(), m.len(), m.modified().ok()));
    if let Some(key) = &key {
        if let Ok(cache) = COMMENTS.lock() {
            if let Some((_, c)) = cache.iter().find(|(k, _)| k == key) {
                return c.clone();
            }
        }
    }
    let comment = read_session_comment(path);
    if let (Some(key), Ok(mut cache)) = (key, COMMENTS.lock()) {
        if cache.len() >= COMMENTS_KEPT {
            drop(cache.remove(0));
        }
        cache.retain(|(k, _)| k.0 != key.0);
        cache.push((key, comment.clone()));
    }
    comment
}

fn read_session_comment(path: &Path) -> Comment {
    let plain = resolve(&path.to_string_lossy())?;
    let mut file = File::open(&plain).map_err(|e| e.to_string())?;
    let mut reader = radeau_pcap::PcapReader::new();
    let mut buf = vec![0u8; 64 * 1024];
    let n = file.read(&mut buf).map_err(|e| e.to_string())?;
    if buf.get(..4) != Some(&[0x0a, 0x0d, 0x0d, 0x0a][..]) {
        return Err("not a pcapng file".into());
    }
    reader.push(&buf[..n]);
    if n < buf.len() {
        reader.finish();
    }
    match reader.next_record() {
        Ok(_) | Err(radeau_pcap::PcapError::Ended { .. }) => {}
        Err(e) => return Err(e.to_string()),
    }
    Ok(reader.section_comment().map(str::to_string))
}

/// CP-043: the rotated set `path` is part of, or `None` for a file that is
/// not a RadEAU part, has no sibling parts, or was opened alone. The set is
/// the run of consecutive parts around `path` that exist, read as pcapng and
/// carry its session comment; a part where the run stops while later parts
/// exist (or before which earlier parts exist) is named in `gaps` — the set
/// is never spliced across it.
pub fn rotated_set(path: &str) -> Option<RotatedSet> {
    if is_single(path) {
        return None;
    }
    let given = Path::new(path);
    let me = part_name(given.file_name()?.to_str()?)?;
    let dir = given
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut present: std::collections::BTreeMap<u32, PathBuf> = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name();
        let Some(p) = name.to_str().and_then(part_name) else {
            continue;
        };
        if p.stem == me.stem {
            // `.pcapng` wins over `.pcapng.gz` when both are there.
            let plain = name.to_str().is_some_and(|n| n.ends_with(".pcapng"));
            if plain || !present.contains_key(&p.part) {
                present.insert(p.part, dir.join(&name));
            }
        }
    }
    present.insert(me.part, given.to_path_buf());
    if present.len() < 2 {
        return None;
    }
    let reference = session_comment(given).ok()?;
    let max = *present.keys().next_back()?;
    let file_label = |part: u32| {
        if part == 0 {
            format!("{}.pcapng", me.stem)
        } else {
            format!("{}-{part:03}.pcapng", me.stem)
        }
    };
    // Why `part` cannot join the set, if it cannot.
    let fault = |part: u32| -> Option<String> {
        let Some(p) = present.get(&part) else {
            return Some(format!("{}: missing", file_label(part)));
        };
        match session_comment(p) {
            Err(e) => Some(format!("{}: unreadable ({e})", file_label(part))),
            Ok(c) if c != reference => Some(format!(
                "{}: another session",
                p.file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into())
            )),
            Ok(_) => None,
        }
    };
    let mut gaps = Vec::new();
    let mut first = me.part;
    while first > 0 {
        match fault(first - 1) {
            None => first -= 1,
            Some(reason) => {
                gaps.push(reason);
                break;
            }
        }
    }
    let mut last = me.part;
    while last < max {
        match fault(last + 1) {
            None => last += 1,
            Some(reason) => {
                gaps.push(reason);
                break;
            }
        }
    }
    let parts: Vec<PathBuf> = (first..=last)
        .filter_map(|n| present.get(&n).cloned())
        .collect();
    if parts.len() < 2 && gaps.is_empty() {
        return None;
    }
    Some(RotatedSet { parts, gaps })
}

/// Opens `path` for reading, inflating a gzip file first (CP-040); a part of
/// a rotated recording opens as its whole set (CP-043).
pub fn open(path: &str) -> Result<CapFile, String> {
    open_with_set(path).map(|(file, _)| file)
}

/// [`open`], with the set it opened: the parts the stream chains are the
/// ones listed, even when the recorder rotates in between.
pub fn open_with_set(path: &str) -> Result<(CapFile, Option<RotatedSet>), String> {
    let set = rotated_set(path);
    let paths = match &set {
        Some(set) => set.parts.clone(),
        None => vec![PathBuf::from(path)],
    };
    let mut parts = Vec::with_capacity(paths.len());
    for part in paths {
        let name = part.to_string_lossy();
        let resolved = resolve(&name)?;
        let file = File::open(&resolved).map_err(|e| format!("open {name}: {e}"))?;
        let len = file
            .metadata()
            .map_err(|e| format!("stat {name}: {e}"))?
            .len();
        parts.push((file, len));
    }
    Ok((CapFile::new(parts), set))
}

/// CP-043 tests: the 5 s simulator fixture looped 12 times (about 2.5 MiB),
/// recorded once without rotation and once rotated at 1 MiB into three
/// parts, both through the recorder. Built once per test process.
#[cfg(test)]
pub(crate) fn test_rotated_recording() -> &'static (PathBuf, Vec<PathBuf>) {
    static BUILT: std::sync::OnceLock<(PathBuf, Vec<PathBuf>)> = std::sync::OnceLock::new();
    BUILT.get_or_init(|| {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/pcap/sensor-fusion-5s.pcap");
        let mut reader = radeau_pcap::PcapReader::new();
        reader.push(&std::fs::read(fixture).unwrap());
        reader.finish();
        let mut records = Vec::new();
        while let Ok(Some(r)) = reader.next_record() {
            records.push(r);
        }
        let frames = || {
            (0..12u64).flat_map(|k| {
                records
                    .iter()
                    .map(move |r| (r.ts_ns + k * 6_000_000_000, r.dir, r.wire.clone()))
            })
        };
        let root = std::env::temp_dir().join(format!("radeau-cp043-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let started = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let whole_dir = root.join("whole");
        let set_dir = root.join("set");
        std::fs::create_dir_all(&whole_dir).unwrap();
        std::fs::create_dir_all(&set_dir).unwrap();
        let whole = crate::recording::record_for_test(&whole_dir, 4_096, started, frames());
        let parts = crate::recording::record_for_test(&set_dir, 1, started, frames());
        assert_eq!(whole.len(), 1);
        assert_eq!(parts.len(), 3, "{parts:?}");
        (whole[0].clone(), parts)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cp_040_gzip_is_recognised_by_magic_and_read_plain() {
        // CP-040: gzip by magic, not by name.
        let dir = std::env::temp_dir().join(format!("radeau-capfile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let plain = dir.join("x.pcap");
        let mut w = radeau_pcap::PcapWriter::new(Vec::new()).unwrap();
        w.write_record(1, &[1, 2, 3]).unwrap();
        let bytes = w.into_inner();
        std::fs::write(&plain, &bytes).unwrap();
        // Named .pcap but compressed: the magic decides.
        let packed = dir.join("y.pcap");
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(&bytes).unwrap();
        std::fs::write(&packed, enc.finish().unwrap()).unwrap();
        assert!(!is_gzip(plain.to_str().unwrap()));
        assert!(is_gzip(packed.to_str().unwrap()));
        assert_eq!(resolve(plain.to_str().unwrap()).unwrap(), plain);
        let mut read = Vec::new();
        open(packed.to_str().unwrap())
            .unwrap()
            .read_to_end(&mut read)
            .unwrap();
        assert_eq!(read, bytes);
        // Second open reuses the cache file.
        let first = resolve(packed.to_str().unwrap()).unwrap();
        assert_eq!(resolve(packed.to_str().unwrap()).unwrap(), first);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn s(p: &Path) -> &str {
        p.to_str().unwrap()
    }

    #[test]
    fn cn_007_a_log_opens_as_pcapng_and_says_what_it_left_out() {
        let dir = std::env::temp_dir().join(format!("radeau-canlog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Compressed and misnamed: the content decides.
        let path = dir.join("trace.bin");
        let log = "(1.000000) can0 123#01\n(1.000001) can0 123###\nnot a line\n";
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(log.as_bytes()).unwrap();
        std::fs::write(&path, enc.finish().unwrap()).unwrap();
        let mut bytes = Vec::new();
        open(s(&path)).unwrap().read_to_end(&mut bytes).unwrap();
        assert_eq!(&bytes[..4], &[0x0a, 0x0d, 0x0d, 0x0a]);
        let summary = log_summary(s(&path)).unwrap();
        assert_eq!(summary.format, "candump");
        assert_eq!(summary.skipped[0].count, 1);
        assert_eq!(
            summary.stopped.as_deref(),
            Some("line 3: not a candump line")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cp_043_part_names_follow_the_recorder() {
        let p = |n: &str| part_name(n).map(|p| (p.stem, p.part));
        assert_eq!(
            p("radeau-20261210-101500.pcapng"),
            Some(("radeau-20261210-101500".into(), 0))
        );
        assert_eq!(
            p("radeau-20261210-101500-002.pcapng.gz"),
            Some(("radeau-20261210-101500".into(), 2))
        );
        for other in [
            // Non-ASCII: byte 15 falls inside 'é' (split_at panicked).
            "radeau-20261210-10150\u{e9}001.pcapng",
            "radeau-20261210-1015\u{e9}00.pcapng",
            "radeau-20261210-101500.pcap",
            "radeau-20261210-1015.pcapng",
            "radeau-20261210-101500-2.pcapng",
            "capture-20261210-101500.pcapng",
            "radeau-20261210-101500-00a.pcapng",
        ] {
            assert_eq!(p(other), None, "{other}");
        }
    }

    #[test]
    fn cp_043_a_set_reads_and_seeks_as_its_parts_chained() {
        // CP-043: any part opens the whole set; the stream is the parts'
        // bytes in order and seeks land in the right part.
        let (whole, parts) = test_rotated_recording();
        assert_eq!(rotated_set(s(whole)), None, "a lone recording is no set");
        let chained: Vec<u8> = parts
            .iter()
            .flat_map(|p| std::fs::read(p).unwrap())
            .collect();
        for part in parts {
            let set = rotated_set(s(part)).unwrap();
            assert_eq!(&set.parts, parts);
            assert!(set.gaps.is_empty(), "{:?}", set.gaps);
            let mut file = open(s(part)).unwrap();
            assert_eq!(file.len(), chained.len() as u64);
            let mut read = Vec::new();
            file.read_to_end(&mut read).unwrap();
            assert!(read == chained);
        }
        let mut file = open(s(&parts[1])).unwrap();
        let boundary = std::fs::metadata(&parts[0]).unwrap().len();
        for at in [
            0,
            17,
            boundary - 3,
            boundary,
            boundary + 5,
            chained.len() as u64 - 4,
        ] {
            file.seek(SeekFrom::Start(at)).unwrap();
            let mut buf = [0u8; 4];
            file.read_exact(&mut buf).unwrap();
            assert_eq!(&buf[..], &chained[at as usize..at as usize + 4], "at {at}");
        }
    }

    #[test]
    fn cp_043_gzip_parts_chain_and_seek_like_plain_ones() {
        // CP-043 with CP-040: compressed parts inflate one by one and chain at
        // the same boundaries; a part that grows after the set opened (the
        // recorder still writing) does not shift the parts after it.
        let (_, parts) = test_rotated_recording();
        let dir = std::env::temp_dir().join(format!("radeau-cp043-gz-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let chained: Vec<u8> = parts
            .iter()
            .flat_map(|p| std::fs::read(p).unwrap())
            .collect();
        let mut copies = Vec::new();
        for (n, p) in parts.iter().enumerate() {
            let name = p.file_name().unwrap().to_str().unwrap();
            let bytes = std::fs::read(p).unwrap();
            let to = if n == 0 {
                dir.join(name)
            } else {
                dir.join(format!("{name}.gz"))
            };
            if n == 0 {
                std::fs::write(&to, &bytes).unwrap();
            } else {
                let mut enc =
                    flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
                enc.write_all(&bytes).unwrap();
                std::fs::write(&to, enc.finish().unwrap()).unwrap();
            }
            copies.push(to);
        }
        for from in &copies {
            let set = rotated_set(s(from)).unwrap();
            assert_eq!(&set.parts, &copies, "{from:?}");
            let mut file = open(s(from)).unwrap();
            assert_eq!(file.len(), chained.len() as u64);
            let mut read = Vec::new();
            file.read_to_end(&mut read).unwrap();
            assert!(read == chained, "{from:?}");
        }
        let mut file = open(s(&copies[2])).unwrap();
        let b1 = std::fs::metadata(&parts[0]).unwrap().len();
        let b2 = b1 + std::fs::metadata(&parts[1]).unwrap().len();
        for at in [b1 - 1, b1, b2 - 2, b2, b2 + 1] {
            file.seek(SeekFrom::Start(at)).unwrap();
            let mut buf = [0u8; 2];
            file.read_exact(&mut buf).unwrap();
            assert_eq!(&buf[..], &chained[at as usize..at as usize + 2], "at {at}");
        }
        // Part 0 grows after the open: the stream still runs on into part 1
        // at the offset the set was opened with.
        let mut file = open(s(&copies[0])).unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(&copies[0])
            .unwrap()
            .write_all(&[0xAA; 100])
            .unwrap();
        let mut read = Vec::new();
        file.read_to_end(&mut read).unwrap();
        assert!(read == chained);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cp_043_a_missing_middle_part_is_named_and_ends_the_set() {
        // CP-043: no silent splice across a missing part.
        let (_, parts) = test_rotated_recording();
        let dir = std::env::temp_dir().join(format!("radeau-cp043-gap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let copies: Vec<PathBuf> = parts
            .iter()
            .map(|p| {
                let to = dir.join(p.file_name().unwrap());
                std::fs::copy(p, &to).unwrap();
                to
            })
            .collect();
        std::fs::remove_file(&copies[1]).unwrap();
        let missing = format!(
            "{}: missing",
            copies[1].file_name().unwrap().to_str().unwrap()
        );
        let first = rotated_set(s(&copies[0])).unwrap();
        assert_eq!(first.parts, vec![copies[0].clone()]);
        assert_eq!(first.gaps, vec![missing.clone()]);
        assert_eq!(
            open(s(&copies[0])).unwrap().len(),
            std::fs::metadata(&parts[0]).unwrap().len()
        );
        let last = rotated_set(s(&copies[2])).unwrap();
        assert_eq!(last.parts, vec![copies[2].clone()]);
        assert_eq!(last.gaps, vec![missing]);
        // A part of another session (a different section comment) stops the
        // set as well, and is named.
        let foreign = dir.join(copies[1].file_name().unwrap());
        let mut w =
            radeau_pcap::PcapngWriter::with_comment(Vec::new(), Some("another session")).unwrap();
        w.write_record(1, 0, &[0u8; 60]).unwrap();
        std::fs::write(&foreign, w.into_inner()).unwrap();
        let set = rotated_set(s(&copies[0])).unwrap();
        assert_eq!(set.parts, vec![copies[0].clone()]);
        assert!(set.gaps[0].ends_with(": another session"), "{:?}", set.gaps);
        // set: false reads one part alone.
        std::fs::remove_file(&foreign).unwrap();
        std::fs::copy(&parts[1], &copies[1]).unwrap();
        assert_eq!(rotated_set(s(&copies[0])).unwrap().parts.len(), 3);
        assert!(set_single(s(&copies[0]), true));
        assert_eq!(rotated_set(s(&copies[0])), None);
        assert_eq!(
            open(s(&copies[0])).unwrap().len(),
            std::fs::metadata(&parts[0]).unwrap().len()
        );
        assert!(set_single(s(&copies[0]), false));
        assert!(!set_single(s(&copies[0]), false));
        assert_eq!(rotated_set(s(&copies[0])).unwrap().parts.len(), 3);
        let _ = std::fs::remove_dir_all(dir);
    }
}
