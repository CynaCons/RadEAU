//! Replay transport (SRS_capture §9, CP-020..023): file prepare with a sparse
//! seek index, and the shared control a running file replay reads from.
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use crate::capfile::CapFile as File;
use crate::host::{Engine, State};
use serde::Serialize;

const EVENT_REPLAY_PREPARE: &str = "replay:prepare";
const PREPARE_PROGRESS_THRESHOLD: u64 = 16 * 1024 * 1024;
const PREPARE_CHUNK: usize = 64 * 1024;
/// TR-026: one resume point every 256 frames — a page of the Trace file mode
/// decodes at most 255 frames it does not show; ~32 bytes per 256 frames.
pub const CHECKPOINT_FRAMES: u64 = 256;
pub const POSITION_INTERVAL: Duration = Duration::from_millis(100);
pub const SLEEP_CAP: Duration = Duration::from_millis(50);

const STATE_PLAYING: u8 = 0;
const STATE_PAUSED: u8 = 1;
const STATE_ENDED: u8 = 2;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayInfo {
    pub path: String,
    pub frames: u64,
    pub first_ts_ns: u64,
    pub last_ts_ns: u64,
    pub duration_ns: u64,
    pub interfaces: Vec<String>,
    pub comment: Option<String>,
    pub cut: bool,
    /// CP-041: the open summary, as capinfos shows it.
    pub summary: CaptureSummary,
    /// CP-043: the parts of a rotated recording read as this one file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub set: Option<SetSummary>,
}

/// CP-043: a rotated recording opened as one: its parts in order and where
/// the set stops short (a missing, unreadable or foreign part).
#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SetSummary {
    pub parts: Vec<SetPart>,
    pub gaps: Vec<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SetPart {
    pub path: String,
    /// Index of the part's first frame in the set (frame numbers run on).
    pub first_frame: u64,
    pub frames: u64,
}

/// CP-041: what a capture file holds — interfaces with their link types,
/// frames skipped and why, comments, compression.
#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CaptureSummary {
    pub format: &'static str,
    pub compressed: bool,
    pub file_bytes: u64,
    pub sections: u32,
    pub links: Vec<LinkSummary>,
    pub skipped: Vec<SkippedSummary>,
    /// Frames above 256 KiB delivered cut (CP-039).
    pub oversize_cut: u64,
    /// Frames carrying a pcapng comment.
    pub comments: u64,
    /// CN-007: a CAN log that was converted, and what was left out of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log: Option<crate::capfile::LogSummary>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LinkSummary {
    pub name: String,
    pub link_type: u16,
    pub link_name: String,
    pub section: u32,
    /// False when the link type is not read: its frames are skipped.
    pub read: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkippedSummary {
    pub reason: String,
    pub link_type: u16,
    pub frames: u64,
}

pub(crate) fn capture_summary(
    path: &str,
    reader: &radeau_pcap::PcapReader,
    first_bytes: &[u8],
    file_bytes: u64,
) -> CaptureSummary {
    CaptureSummary {
        format: match first_bytes.get(..4) {
            Some([0x0a, 0x0d, 0x0d, 0x0a]) => "pcapng",
            Some(_) => "pcap",
            None => "empty",
        },
        compressed: crate::capfile::is_gzip(path),
        file_bytes,
        sections: reader.sections(),
        links: reader
            .interfaces()
            .iter()
            .map(|i| LinkSummary {
                name: i.name.clone(),
                link_type: i.link_type,
                link_name: radeau_pcap::link_name(i.link_type),
                section: i.section,
                read: radeau_pcap::link_supported(i.link_type),
            })
            .collect(),
        skipped: reader
            .skipped_by_link_type()
            .iter()
            .map(|(link, frames)| SkippedSummary {
                reason: format!("{} not read", radeau_pcap::link_name(*link)),
                link_type: *link,
                frames: *frames,
            })
            .collect(),
        oversize_cut: reader.oversize_cut(),
        comments: reader.comments(),
        log: crate::capfile::log_summary(path),
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReplayPosition {
    pub state: &'static str,
    pub t_ns: u64,
    pub frame: u64,
    pub frames: u64,
    pub duration_ns: u64,
    pub speed: Option<f64>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReplaySeek {
    pub t_ns: u64,
    pub frame: u64,
}

#[derive(Clone, Debug, Serialize)]
struct PrepareProgress {
    done: u64,
    total: u64,
}

/// One resume point every `CHECKPOINT_FRAMES` frames (CP-020, TR-026): the
/// index is O(frames / 256), never a per-frame table.
#[derive(Clone, Debug)]
pub struct ReplayCheckpoint {
    pub frame: u64,
    pub ts_ns: u64,
    /// Stream offset of the checkpoint frame's record / block.
    pub byte_offset: u64,
    /// Classic file header or the pcapng SHB + IDB blocks of the section
    /// this frame is in, as read up to it — fed to a fresh reader before
    /// resuming at `byte_offset`. Shared between checkpoints of a section
    /// (CP-039: a file with several sections resumes in the right one).
    pub header: Arc<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub struct ReplayIndex {
    pub info: ReplayInfo,
    pub checkpoints: Vec<ReplayCheckpoint>,
}

#[derive(Default)]
pub struct ReplayState {
    prepared: Mutex<HashMap<String, Arc<ReplayIndex>>>,
    last_opened: Mutex<Option<String>>,
    /// The running replay's control. Weak: it lapses by itself when the
    /// session's source (the only strong owner) is dropped at session end.
    live: Mutex<Option<Weak<ReplayControl>>>,
    last_position: Mutex<Option<ReplayPosition>>,
    /// CP-033: a speed chosen after `replay_open` but before the first
    /// `replay_play` (no session yet). Applied when the session starts, so
    /// an agent can open, set `max` and play without a 1x lead-in.
    pending_speed: Mutex<Option<Option<f64>>>,
}

impl ReplayState {
    /// The seek index of `path`, prepared once (TR-025 pages read through it).
    pub fn index_for(&self, path: &str) -> Result<Arc<ReplayIndex>, String> {
        if let Some(index) = self
            .prepared
            .lock()
            .map_err(|_| "replay state poisoned")?
            .get(path)
        {
            return Ok(Arc::clone(index));
        }
        // Prepared outside the lock: a large file must not block transport.
        let (_, index) = prepare(path, None)?;
        let index = Arc::new(index);
        self.prepared
            .lock()
            .map_err(|_| "replay state poisoned")?
            .insert(path.to_string(), Arc::clone(&index));
        Ok(index)
    }

    /// TR-025: the file the Trace lists (the last one opened), if any.
    pub fn last_opened(&self) -> Option<String> {
        self.last_opened.lock().ok().and_then(|p| p.clone())
    }

    pub fn prepared_for_path(
        &self,
        path: &str,
        pace: &str,
    ) -> Result<(Arc<ReplayIndex>, Arc<ReplayControl>), String> {
        let index = self.index_for(path)?;
        let control = ReplayControl::new(index.info.clone(), pace_to_speed(pace)?);
        if let Some(speed) = self
            .pending_speed
            .lock()
            .map_err(|_| "replay state poisoned")?
            .take()
        {
            control.set_speed(speed)?;
        }
        *self.live.lock().map_err(|_| "replay state poisoned")? = Some(Arc::downgrade(&control));
        Ok((index, control))
    }

    fn live(&self) -> Result<Arc<ReplayControl>, String> {
        self.live
            .lock()
            .map_err(|_| "replay state poisoned")?
            .as_ref()
            .and_then(Weak::upgrade)
            .ok_or_else(|| "no replay session".to_string())
    }

    pub(crate) fn automation_status(&self) -> ReplayStatus {
        let info = self
            .last_opened
            .lock()
            .ok()
            .and_then(|path| path.clone())
            .and_then(|path| {
                self.prepared
                    .lock()
                    .ok()
                    .and_then(|prepared| prepared.get(&path).map(|index| index.info.clone()))
            });
        let position = self
            .live()
            .ok()
            .map(|control| control.position())
            .or_else(|| self.last_position.lock().ok().and_then(|p| p.clone()));
        ReplayStatus { info, position }
    }

    /// CP-033: before the first play there is no session to change; the
    /// speed is kept for the session `replay_play` starts. Refused when no
    /// file is open, like every other transport command.
    fn set_pending_speed(&self, speed: Option<f64>) -> Result<ReplayPosition, String> {
        validate_speed(speed)?;
        let info = self
            .automation_status()
            .info
            .ok_or_else(|| "no replay file opened".to_string())?;
        *self
            .pending_speed
            .lock()
            .map_err(|_| "replay state poisoned")? = Some(speed);
        Ok(ReplayPosition {
            state: "paused",
            t_ns: 0,
            frame: 0,
            frames: info.frames,
            duration_ns: info.duration_ns,
            speed,
        })
    }

    /// Remembers the last emitted position so `replay_status` still answers
    /// (e.g. `ended`) after the replay session and its control are gone.
    pub(crate) fn remember_position(&self, position: &ReplayPosition) {
        if let Ok(mut last) = self.last_position.lock() {
            *last = Some(position.clone());
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayStatus {
    pub info: Option<ReplayInfo>,
    pub position: Option<ReplayPosition>,
}

#[derive(Clone, Copy, Debug)]
struct Anchor {
    wall: Instant,
    ts_ns: u64,
}

#[derive(Debug)]
pub struct ReplayControl {
    info: ReplayInfo,
    state: AtomicU8,
    speed_bits: AtomicU64,
    pending_seek: Mutex<Option<u64>>,
    pending_step: AtomicBool,
    anchor: Mutex<Anchor>,
    current_t_ns: AtomicU64,
    current_frame: AtomicU64,
}

impl ReplayControl {
    pub fn new(info: ReplayInfo, speed: Option<f64>) -> Arc<Self> {
        Arc::new(Self {
            info,
            state: AtomicU8::new(STATE_PLAYING),
            speed_bits: AtomicU64::new(speed_to_bits(speed)),
            pending_seek: Mutex::new(None),
            pending_step: AtomicBool::new(false),
            anchor: Mutex::new(Anchor {
                wall: Instant::now(),
                ts_ns: 0,
            }),
            current_t_ns: AtomicU64::new(0),
            current_frame: AtomicU64::new(0),
        })
    }

    pub fn info(&self) -> &ReplayInfo {
        &self.info
    }

    pub fn play(&self) {
        self.state.store(STATE_PLAYING, Ordering::Release);
        self.reanchor(self.current_t_ns.load(Ordering::Acquire));
    }

    pub fn pause(&self) {
        self.state.store(STATE_PAUSED, Ordering::Release);
        self.reanchor(self.current_t_ns.load(Ordering::Acquire));
    }

    pub fn step(&self) {
        self.pending_step.store(true, Ordering::Release);
        self.state.store(STATE_PLAYING, Ordering::Release);
        self.reanchor(self.current_t_ns.load(Ordering::Acquire));
    }

    pub fn seek(&self, relative_t_ns: u64) {
        let clamped = relative_t_ns.min(self.info.duration_ns);
        if let Ok(mut pending) = self.pending_seek.lock() {
            *pending = Some(clamped);
        }
        self.reanchor(clamped);
        self.current_t_ns.store(clamped, Ordering::Release);
    }

    pub fn set_speed(&self, speed: Option<f64>) -> Result<(), String> {
        validate_speed(speed)?;
        self.speed_bits
            .store(speed_to_bits(speed), Ordering::Release);
        self.reanchor(self.current_t_ns.load(Ordering::Acquire));
        Ok(())
    }

    pub fn speed(&self) -> Option<f64> {
        bits_to_speed(self.speed_bits.load(Ordering::Acquire))
    }

    pub fn state_name(&self) -> &'static str {
        match self.state.load(Ordering::Acquire) {
            STATE_PLAYING => "playing",
            STATE_PAUSED => "paused",
            _ => "ended",
        }
    }

    pub fn has_pending_seek(&self) -> bool {
        self.pending_seek
            .lock()
            .is_ok_and(|pending| pending.is_some())
    }

    pub fn is_paused_without_step(&self) -> bool {
        self.state.load(Ordering::Acquire) == STATE_PAUSED
            && !self.pending_step.load(Ordering::Acquire)
    }

    pub fn take_step(&self) -> bool {
        self.pending_step.swap(false, Ordering::AcqRel)
    }

    pub fn finish_step(&self) {
        self.state.store(STATE_PAUSED, Ordering::Release);
        self.reanchor(self.current_t_ns.load(Ordering::Acquire));
    }

    pub fn mark_ended(&self) {
        self.state.store(STATE_ENDED, Ordering::Release);
        self.current_t_ns
            .store(self.info.duration_ns, Ordering::Release);
        self.current_frame
            .store(self.info.frames, Ordering::Release);
    }

    pub fn take_seek(&self) -> Option<u64> {
        self.pending_seek.lock().ok()?.take()
    }

    pub fn observe_frame(&self, absolute_ts_ns: u64, frame: u64) {
        let relative = absolute_ts_ns.saturating_sub(self.info.first_ts_ns);
        self.current_t_ns.store(relative, Ordering::Release);
        self.current_frame.store(frame, Ordering::Release);
    }

    pub fn position(&self) -> ReplayPosition {
        ReplayPosition {
            state: self.state_name(),
            t_ns: self
                .current_t_ns
                .load(Ordering::Acquire)
                .min(self.info.duration_ns),
            frame: self
                .current_frame
                .load(Ordering::Acquire)
                .min(self.info.frames),
            frames: self.info.frames,
            duration_ns: self.info.duration_ns,
            speed: self.speed(),
        }
    }

    pub fn sleep_until_due(&self, frame_relative_ts_ns: u64) -> Option<Duration> {
        self.speed().and_then(|speed| {
            let anchor = *self.anchor.lock().ok()?;
            schedule_sleep(
                anchor.wall,
                anchor.ts_ns,
                frame_relative_ts_ns,
                speed,
                Instant::now(),
            )
        })
    }

    fn reanchor(&self, ts_ns: u64) {
        if let Ok(mut anchor) = self.anchor.lock() {
            *anchor = Anchor {
                wall: Instant::now(),
                ts_ns,
            };
        }
    }
}

fn speed_to_bits(speed: Option<f64>) -> u64 {
    speed.map(f64::to_bits).unwrap_or(0)
}

fn bits_to_speed(bits: u64) -> Option<f64> {
    (bits != 0).then(|| f64::from_bits(bits))
}

fn pace_to_speed(pace: &str) -> Result<Option<f64>, String> {
    match pace {
        "realtime" => Ok(Some(1.0)),
        "fast" => Ok(None),
        _ => Err(format!("unknown pcap pace '{pace}'")),
    }
}

pub fn validate_speed(speed: Option<f64>) -> Result<(), String> {
    const ALLOWED: [f64; 7] = [0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0];
    if speed.is_none() || speed.is_some_and(|s| ALLOWED.contains(&s)) {
        Ok(())
    } else {
        Err("replay speed must be one of 0.1, 0.25, 0.5, 1, 2, 5, 10, or null".into())
    }
}

pub fn schedule_sleep(
    anchor_wall: Instant,
    anchor_t_ns: u64,
    frame_t_ns: u64,
    speed: f64,
    now: Instant,
) -> Option<Duration> {
    if speed <= 0.0 || !speed.is_finite() {
        return None;
    }
    let delta = frame_t_ns.saturating_sub(anchor_t_ns);
    let due = anchor_wall + Duration::from_secs_f64(delta as f64 / 1_000_000_000.0 / speed);
    due.checked_duration_since(now)
        .filter(|remaining| !remaining.is_zero())
        .map(|remaining| remaining.min(SLEEP_CAP))
}

/// A reader positioned at a seek target (CP-022).
pub struct SeekResult {
    pub file: File,
    pub reader: radeau_pcap::PcapReader,
    /// The first record at or after the target; `None` past the end.
    pub pending: Option<radeau_pcap::Record>,
    /// Frame number of `pending` (or the frame count past the end).
    pub frame: u64,
    pub previous_ts: Option<u64>,
}

/// CP-022: opens `path` at the checkpoint at or before the target and skips
/// forward — at most `CHECKPOINT_FRAMES` records, never emitted — to the first
/// record at or after `relative_t_ns` (relative to the file's first frame).
pub fn open_at(path: &str, index: &ReplayIndex, relative_t_ns: u64) -> Result<SeekResult, String> {
    let target = index
        .info
        .first_ts_ns
        .saturating_add(relative_t_ns.min(index.info.duration_ns));
    let at = index
        .checkpoints
        .partition_point(|cp| cp.ts_ns <= target)
        .saturating_sub(1);
    let checkpoint = index.checkpoints.get(at);
    let mut frame = checkpoint.map_or(0, |cp| cp.frame);
    let (mut file, mut reader) = reader_at(path, checkpoint)?;
    let mut previous_ts = None;
    let mut scratch = vec![0u8; PREPARE_CHUNK];
    let mut eof = false;
    loop {
        match reader.next_record() {
            Ok(Some(record)) if record.ts_ns >= target => {
                return Ok(SeekResult {
                    file,
                    reader,
                    pending: Some(record),
                    frame,
                    previous_ts,
                });
            }
            Ok(Some(record)) => {
                previous_ts = Some(record.ts_ns);
                frame += 1;
            }
            Ok(None) if eof => break,
            Ok(None) => match file.read(&mut scratch) {
                Ok(0) => {
                    reader.finish();
                    eof = true;
                }
                Ok(count) => reader.push(&scratch[..count]),
                Err(error) => return Err(format!("read {path}: {error}")),
            },
            Err(radeau_pcap::PcapError::Ended { .. }) => break,
            Err(error) => return Err(format!("{path}: {error}")),
        }
    }
    Ok(SeekResult {
        file,
        reader,
        pending: None,
        frame,
        previous_ts,
    })
}

/// A reader positioned at `checkpoint` (the file start when `None`): its
/// next record is the checkpoint's frame.
pub fn reader_at(
    path: &str,
    checkpoint: Option<&ReplayCheckpoint>,
) -> Result<(File, radeau_pcap::PcapReader), String> {
    let mut file = crate::capfile::open(path)?;
    let mut reader = radeau_pcap::PcapReader::new();
    if let Some(cp) = checkpoint {
        file.seek(SeekFrom::Start(cp.byte_offset))
            .map_err(|error| format!("seek {path}: {error}"))?;
        reader.push(&cp.header);
    }
    Ok((file, reader))
}

/// CP-020: one streaming pass through the shared pcap/pcapng reader — bounded
/// memory (a 64 KiB read buffer plus one checkpoint per 5,000 frames),
/// progress at most every 250 ms for files above 16 MiB.
pub fn prepare(path: &str, app: Option<&Engine>) -> Result<(ReplayInfo, ReplayIndex), String> {
    let (mut file, set) = crate::capfile::open_with_set(path)?;
    let total = file.len();
    // CP-043: every part of a set is one pcapng section; the frame index at
    // which each section starts splits the frames by part.
    let mut section_first: Vec<u64> = Vec::new();
    let mut reader = radeau_pcap::PcapReader::new();
    let mut scratch = vec![0u8; PREPARE_CHUNK];
    let mut checkpoints = Vec::new();
    let mut header: Arc<Vec<u8>> = Arc::new(Vec::new());
    let mut first_bytes = Vec::new();
    let (mut frames, mut first, mut last) = (0u64, None::<u64>, 0u64);
    let (mut done, mut eof, mut cut) = (0u64, false, false);
    let mut last_progress: Option<Instant> = None;
    loop {
        match reader.next_record() {
            Ok(Some(record)) => {
                if frames.is_multiple_of(CHECKPOINT_FRAMES) {
                    if header.as_slice() != reader.header_bytes() {
                        header = Arc::new(reader.header_bytes().to_vec());
                    }
                    checkpoints.push(ReplayCheckpoint {
                        frame: frames,
                        ts_ns: record.ts_ns,
                        byte_offset: reader.last_record_offset(),
                        header: Arc::clone(&header),
                    });
                }
                while section_first.len() < reader.sections() as usize {
                    section_first.push(frames);
                }
                first.get_or_insert(record.ts_ns);
                last = last.max(record.ts_ns);
                frames += 1;
            }
            Ok(None) if eof => break,
            Ok(None) => {
                let count = file
                    .read(&mut scratch)
                    .map_err(|error| format!("read {path}: {error}"))?;
                if count == 0 {
                    reader.finish();
                    eof = true;
                    continue;
                }
                if first_bytes.is_empty() {
                    first_bytes.extend_from_slice(&scratch[..count.min(4)]);
                }
                reader.push(&scratch[..count]);
                done += count as u64;
                if let Some(app) = app.filter(|_| total > PREPARE_PROGRESS_THRESHOLD) {
                    if last_progress.is_none_or(|t| t.elapsed() >= Duration::from_millis(250)) {
                        let _ = app.emit(EVENT_REPLAY_PREPARE, PrepareProgress { done, total });
                        last_progress = Some(Instant::now());
                    }
                }
            }
            Err(radeau_pcap::PcapError::Ended { cut: c }) => {
                cut = c;
                break;
            }
            Err(error) => return Err(format!("{path}: {error}")),
        }
    }
    let first = first.unwrap_or(0);
    let last = last.max(first);
    let set = set.map(|set| SetSummary {
        parts: set
            .parts
            .iter()
            .enumerate()
            .map(|(i, part)| {
                let first_frame = section_first.get(i).copied().unwrap_or(frames);
                let next = section_first.get(i + 1).copied().unwrap_or(frames);
                SetPart {
                    path: part.to_string_lossy().into_owned(),
                    first_frame,
                    frames: next.saturating_sub(first_frame),
                }
            })
            .collect(),
        gaps: set.gaps,
    });
    let mut interfaces = reader.interface_names();
    if set.is_some() {
        // The parts repeat the session's interfaces: list each once.
        let mut seen = std::collections::HashSet::new();
        interfaces.retain(|name| seen.insert(name.clone()));
    }
    let info = ReplayInfo {
        path: path.to_string(),
        frames,
        first_ts_ns: first,
        last_ts_ns: last,
        duration_ns: last - first,
        interfaces,
        comment: reader.section_comment().map(str::to_string),
        cut,
        summary: capture_summary(path, &reader, &first_bytes, total),
        set,
    };
    let index = ReplayIndex {
        info: info.clone(),
        checkpoints,
    };
    Ok((info, index))
}

/// CP-043: a part of a rotated recording opens as its set unless `set` is
/// false; when that changes how the path reads, the views that read it whole
/// (Signals, DoIP console) start over.
fn choose_set(app: &Engine, path: &str, set: Option<bool>) {
    if crate::capfile::set_single(path, set == Some(false)) {
        app.state::<crate::signals::SignalSourceState>()
            .forget_file(path);
        app.state::<crate::doip_console::DoipConsoleState>()
            .forget_file(path);
    }
}

/// CP-020: prepares on the blocking pool — never on the main thread.
pub async fn replay_open(
    state: State<'_, ReplayState>,
    app: Engine,
    path: String,
    set: Option<bool>,
) -> Result<ReplayInfo, String> {
    choose_set(&app, &path, set);
    let task_app = app.clone();
    let task_path = path.clone();
    let (info, index) = crate::host::spawn_blocking(move || prepare(&task_path, Some(&task_app)))
        .await
        .map_err(|e| format!("replay prepare failed: {e}"))??;
    state
        .prepared
        .lock()
        .map_err(|_| "replay state poisoned")?
        .insert(path.clone(), Arc::new(index));
    *state
        .last_opened
        .lock()
        .map_err(|_| "replay state poisoned")? = Some(path.clone());
    // GR-017: the Signals view reads the opened recording, whole, at once.
    app.state::<crate::signals::SignalSourceState>()
        .set_file(&path);
    crate::automation::emit_replay_opened(&app, &info);
    Ok(info)
}

pub(crate) fn replay_open_blocking(
    state: &ReplayState,
    app: &Engine,
    path: String,
    set: Option<bool>,
) -> Result<ReplayInfo, String> {
    choose_set(app, &path, set);
    let (info, index) = prepare(&path, Some(app))?;
    state
        .prepared
        .lock()
        .map_err(|_| "replay state poisoned")?
        .insert(path.clone(), Arc::new(index));
    *state
        .last_opened
        .lock()
        .map_err(|_| "replay state poisoned")? = Some(path.clone());
    // GR-017: the Signals view reads the opened recording, whole, at once.
    app.state::<crate::signals::SignalSourceState>()
        .set_file(&path);
    crate::automation::emit_replay_opened(app, &info);
    Ok(info)
}

/// CP-044: what `replay_close` did.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayClosed {
    /// The file that was open, if any.
    pub path: Option<String>,
    /// True when a replay of that file was running and was stopped.
    pub stopped: bool,
}

/// CP-044: closes the opened recording. A running replay of a file is
/// stopped; a capture from any other source keeps running. The Signals
/// view and the DoIP console go back to the frame ring, and `replay:closed`
/// tells every window (and the UI after an agent's call) to drop the file.
pub fn replay_close(
    state: &ReplayState,
    capture: &crate::capture::CaptureState,
    app: &Engine,
) -> Result<ReplayClosed, String> {
    let replaying = matches!(
        capture.current_source(),
        Some(crate::capture::SourceSpec::Pcap { .. })
    );
    let mut stopped = false;
    if replaying && crate::capture::stop_session(capture).is_ok() {
        stopped = true;
        crate::automation::emit_capture_state(app, false, None);
    }
    let path = state
        .last_opened
        .lock()
        .map_err(|_| "replay state poisoned")?
        .take();
    *state
        .pending_speed
        .lock()
        .map_err(|_| "replay state poisoned")? = None;
    *state
        .last_position
        .lock()
        .map_err(|_| "replay state poisoned")? = None;
    *state.live.lock().map_err(|_| "replay state poisoned")? = None;
    app.state::<crate::signals::SignalSourceState>()
        .clear_file();
    if let Some(path) = &path {
        app.state::<crate::doip_console::DoipConsoleState>()
            .forget_file(path);
    }
    let closed = ReplayClosed { path, stopped };
    crate::automation::emit_replay_closed(app, &closed);
    Ok(closed)
}

pub fn replay_play(
    state: State<ReplayState>,
    capture: State<crate::capture::CaptureState>,
    app: Engine,
) -> Result<ReplayPosition, String> {
    replay_play_inner(&state, &capture, &app)
}

pub(crate) fn replay_play_inner(
    state: &ReplayState,
    capture: &crate::capture::CaptureState,
    app: &Engine,
) -> Result<ReplayPosition, String> {
    let control = match state.live() {
        Ok(control) => control,
        Err(_) => {
            let path = state
                .last_opened
                .lock()
                .map_err(|_| "replay state poisoned")?
                .clone()
                .ok_or_else(|| "no replay file opened".to_string())?;
            crate::capture::start_session(
                capture,
                app.clone(),
                crate::capture::SourceSpec::Pcap {
                    path,
                    pace: "realtime".into(),
                },
            )?;
            state.live()?
        }
    };
    control.play();
    emit_position(app, &control);
    Ok(control.position())
}

pub fn replay_pause(state: State<ReplayState>, app: Engine) -> Result<ReplayPosition, String> {
    replay_pause_inner(&state, &app)
}

pub(crate) fn replay_pause_inner(
    state: &ReplayState,
    app: &Engine,
) -> Result<ReplayPosition, String> {
    let control = state.live()?;
    control.pause();
    emit_position(app, &control);
    Ok(control.position())
}

pub fn replay_step(state: State<ReplayState>, app: Engine) -> Result<ReplayPosition, String> {
    replay_step_inner(&state, &app)
}

pub(crate) fn replay_step_inner(
    state: &ReplayState,
    app: &Engine,
) -> Result<ReplayPosition, String> {
    let control = state.live()?;
    control.step();
    emit_position(app, &control);
    Ok(control.position())
}

pub fn replay_seek(
    state: State<ReplayState>,
    app: Engine,
    t_ns: u64,
) -> Result<ReplayPosition, String> {
    replay_seek_inner(&state, &app, t_ns)
}

pub(crate) fn replay_seek_inner(
    state: &ReplayState,
    app: &Engine,
    t_ns: u64,
) -> Result<ReplayPosition, String> {
    let control = state.live()?;
    control.seek(t_ns);
    emit_position(app, &control);
    Ok(control.position())
}

pub fn replay_set_speed(
    state: State<ReplayState>,
    app: Engine,
    speed: Option<f64>,
) -> Result<ReplayPosition, String> {
    replay_set_speed_inner(&state, &app, speed)
}

pub(crate) fn replay_set_speed_inner(
    state: &ReplayState,
    app: &Engine,
    speed: Option<f64>,
) -> Result<ReplayPosition, String> {
    let control = match state.live() {
        Ok(control) => control,
        Err(_) => return state.set_pending_speed(speed),
    };
    control.set_speed(speed)?;
    emit_position(app, &control);
    Ok(control.position())
}

pub fn replay_status(state: State<ReplayState>) -> ReplayStatus {
    state.automation_status()
}

pub fn emit_position(app: &Engine, control: &ReplayControl) {
    let position = control.position();
    // CP-007: every transport command lands in the core event log.
    crate::log::log(
        crate::log::Level::Info,
        "replay",
        "transport",
        serde_json::json!({
            "state": position.state,
            "tNs": position.t_ns,
            "frame": position.frame,
            "speed": position.speed,
        }),
    );
    crate::capture::emit_replay_position_from_app(app, position);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcap_bytes(count: usize) -> Vec<u8> {
        let mut writer = radeau_pcap::PcapWriter::new(Vec::new()).unwrap();
        for index in 0..count {
            writer
                .write_record(1_000_000_000 + index as u64 * 1_000_000, &[index as u8; 60])
                .unwrap();
        }
        writer.into_inner()
    }

    fn temp_pcap(name: &str, count: usize) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "radeau-replay-{name}-{}-{}.pcap",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        std::fs::write(&path, pcap_bytes(count)).unwrap();
        path
    }

    #[test]
    fn cp_020_prepare_counts_fixture_and_checkpoints() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("fixtures")
            .join("pcap")
            .join("sensor-fusion-5s.pcap");
        let (info, index) = prepare(path.to_str().unwrap(), None).unwrap();
        assert!(info.frames > 0);
        assert_eq!(
            index.checkpoints.len() as u64,
            info.frames.div_ceil(CHECKPOINT_FRAMES)
        );
        assert!(info.last_ts_ns >= info.first_ts_ns);
        assert_eq!(info.duration_ns, info.last_ts_ns - info.first_ts_ns);
        assert_eq!(index.checkpoints.first().unwrap().frame, 0);
        assert_eq!(info.interfaces, vec!["pcap"]);
    }

    #[test]
    fn cp_033_speed_set_before_first_play_applies_to_the_session() {
        // CP-033: open, set max, play: max from the first frame.
        let state = ReplayState::default();
        assert_eq!(
            state.set_pending_speed(None).unwrap_err(),
            "no replay file opened"
        );
        let path = temp_pcap("pending-speed", 3);
        let path_text = path.to_str().unwrap().to_string();
        let (_, index) = prepare(&path_text, None).unwrap();
        state
            .prepared
            .lock()
            .unwrap()
            .insert(path_text.clone(), Arc::new(index));
        *state.last_opened.lock().unwrap() = Some(path_text.clone());
        assert!(state.set_pending_speed(Some(3.0)).is_err());
        let position = state.set_pending_speed(None).unwrap();
        assert_eq!((position.frames, position.speed), (3, None));
        let (_, control) = state.prepared_for_path(&path_text, "realtime").unwrap();
        assert_eq!(control.speed(), None, "max applies from the first frame");
        // Consumed: the next session starts at its pace again.
        let (_, control) = state.prepared_for_path(&path_text, "realtime").unwrap();
        assert_eq!(control.speed(), Some(1.0));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn cp_020_prepare_adds_a_checkpoint_every_256_frames() {
        let path = temp_pcap("checkpoints", 513);
        let (_, index) = prepare(path.to_str().unwrap(), None).unwrap();
        assert_eq!(
            index
                .checkpoints
                .iter()
                .map(|cp| cp.frame)
                .collect::<Vec<_>>(),
            vec![0, 256, 512]
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn cp_021_schedule_speed_change_reanchors_without_drift() {
        let wall = Instant::now();
        let anchor_t_ns = 5_000_000_000;
        let due = schedule_sleep(wall, anchor_t_ns, 5_010_000_000, 2.0, wall).unwrap();
        assert_eq!(due, Duration::from_millis(5));
        let mut now = wall;
        let mut frame_t = anchor_t_ns;
        for _ in 0..10_000 {
            frame_t += 1_000_000;
            now += Duration::from_millis(1);
            assert!(
                schedule_sleep(wall, anchor_t_ns, frame_t, 1.0, now).unwrap_or(Duration::ZERO)
                    <= SLEEP_CAP
            );
        }
    }

    #[test]
    fn cp_021_pause_holds_and_step_is_one_frame() {
        let info = ReplayInfo {
            path: "x.pcap".into(),
            frames: 2,
            first_ts_ns: 100,
            last_ts_ns: 200,
            duration_ns: 100,
            interfaces: vec!["pcap".into()],
            comment: None,
            cut: false,
            summary: CaptureSummary::default(),
            set: None,
        };
        let control = ReplayControl::new(info, Some(1.0));
        control.pause();
        assert!(control.is_paused_without_step());
        control.step();
        assert!(!control.is_paused_without_step());
        assert!(control.take_step());
        control.observe_frame(100, 0);
        control.finish_step();
        assert!(control.is_paused_without_step());
        assert!(!control.take_step());
    }

    #[test]
    fn cp_022_seek_lands_on_first_frame_at_or_after_target() {
        let path = temp_pcap("seek", 5);
        let (_, index) = prepare(path.to_str().unwrap(), None).unwrap();
        let seek = open_at(path.to_str().unwrap(), &index, 2_500_000).unwrap();
        assert_eq!(seek.frame, 3);
        assert_eq!(seek.pending.unwrap().ts_ns, 1_003_000_000);
        assert_eq!(seek.previous_ts, Some(1_002_000_000));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn cp_022_seek_resumes_from_a_checkpoint_far_into_the_file() {
        // 12,001 frames → a checkpoint every 256; landing past the last
        // checkpoint proves the reader resumed mid-file, not from byte 0.
        let path = temp_pcap("seek-far", 12_001);
        let (_, index) = prepare(path.to_str().unwrap(), None).unwrap();
        assert_eq!(index.checkpoints.len(), 47);
        for target_frame in [0u64, 4_999, 5_000, 10_000, 11_234, 12_000] {
            let seek = open_at(path.to_str().unwrap(), &index, target_frame * 1_000_000).unwrap();
            assert_eq!(seek.frame, target_frame);
            let record = seek.pending.unwrap();
            assert_eq!(record.ts_ns, 1_000_000_000 + target_frame * 1_000_000);
            assert_eq!(record.wire, vec![target_frame as u8; 60]);
        }
        let past = open_at(path.to_str().unwrap(), &index, u64::MAX).unwrap();
        assert_eq!(past.frame, 12_000);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn transport_commands_lapse_when_the_replay_source_is_dropped() {
        let path = temp_pcap("live", 3);
        let state = ReplayState::default();
        let (_, control) = state
            .prepared_for_path(path.to_str().unwrap(), "realtime")
            .unwrap();
        assert!(state.live().is_ok());
        drop(control);
        assert_eq!(state.live().err().as_deref(), Some("no replay session"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn cp_004_max_speed_never_sleeps() {
        let info = ReplayInfo {
            path: "x.pcap".into(),
            frames: 1,
            first_ts_ns: 0,
            last_ts_ns: 1_000_000,
            duration_ns: 1_000_000,
            interfaces: vec!["pcap".into()],
            comment: None,
            cut: false,
            summary: CaptureSummary::default(),
            set: None,
        };
        let control = ReplayControl::new(info, None);
        assert_eq!(control.sleep_until_due(1_000_000), None);
    }

    #[test]
    fn cp_039_seek_resumes_in_the_right_section_of_a_multi_section_file() {
        // CP-039 / CP-041: multi-section seek and summary.
        // Two sections (two concatenated pcapng files, as `cat` or some
        // tools write): a checkpoint in the first section must resume with
        // the first section's header, not the last one read.
        let mut bytes = Vec::new();
        for (section, comment) in [(0u64, "first"), (1, "second")] {
            let mut w = radeau_pcap::PcapngWriter::with_comment(Vec::new(), Some(comment)).unwrap();
            for k in 0..300u64 {
                let n = section * 300 + k;
                w.write_record(
                    1_000_000_000 + n * 1_000_000,
                    radeau_pcap::DIR_RX,
                    &[n as u8; 60],
                )
                .unwrap();
            }
            bytes.extend(w.into_inner());
        }
        let path = std::env::temp_dir().join(format!(
            "radeau-replay-sections-{}.pcapng",
            std::process::id()
        ));
        std::fs::write(&path, &bytes).unwrap();
        let (info, index) = prepare(path.to_str().unwrap(), None).unwrap();
        assert_eq!(info.frames, 600);
        assert_eq!(info.summary.sections, 2);
        assert_eq!(info.summary.links.len(), 2);
        assert_eq!(info.summary.format, "pcapng");
        assert!(!Arc::ptr_eq(
            &index.checkpoints[0].header,
            &index.checkpoints[2].header
        ));
        for target in [5u64, 256, 299, 300, 512, 599] {
            let seek = open_at(path.to_str().unwrap(), &index, target * 1_000_000).unwrap();
            assert_eq!(seek.frame, target);
            assert_eq!(seek.pending.unwrap().wire, vec![target as u8; 60]);
        }
        let _ = std::fs::remove_file(path);
    }

    struct Collect(Mutex<Vec<(String, String)>>);
    impl crate::host::EventSink for Collect {
        fn emit(&self, event: &str, payload: &serde_json::value::RawValue) {
            self.0
                .lock()
                .unwrap()
                .push((event.to_string(), payload.get().to_string()));
        }
    }

    #[test]
    fn cp_044_close_stops_the_replay_and_drops_the_file() {
        let sink = Arc::new(Collect(Mutex::new(Vec::new())));
        let app = Engine::new(crate::host::Paths::default(), Some(sink.clone()));
        let path = temp_pcap("close", 50);
        let path_s = path.to_str().unwrap().to_string();
        let replay = app.state::<ReplayState>();
        let capture = app.state::<crate::capture::CaptureState>();
        let signals = app.state::<crate::signals::SignalSourceState>();

        // Nothing open: closing is harmless.
        let closed = replay_close(replay.inner(), capture.inner(), &app).unwrap();
        assert_eq!(closed.path, None);
        assert!(!closed.stopped);

        replay_open_blocking(replay.inner(), &app, path_s.clone(), None).unwrap();
        assert_eq!(signals.file_path().as_deref(), Some(path_s.as_str()));
        replay_play_inner(replay.inner(), capture.inner(), &app).unwrap();
        assert!(matches!(
            capture.current_source(),
            Some(crate::capture::SourceSpec::Pcap { .. })
        ));

        let closed = replay_close(replay.inner(), capture.inner(), &app).unwrap();
        assert_eq!(closed.path.as_deref(), Some(path_s.as_str()));
        assert!(closed.stopped);
        assert!(capture.current_source().is_none());
        assert_eq!(signals.file_path(), None);
        assert!(replay.last_opened().is_none());
        let status = replay.automation_status();
        assert!(status.info.is_none() && status.position.is_none());
        // Play has nothing to start any more.
        assert!(replay_play_inner(replay.inner(), capture.inner(), &app).is_err());
        let events = sink.0.lock().unwrap();
        let closed_event = events
            .iter()
            .rev()
            .find(|(e, _)| e == "replay:closed")
            .expect("replay:closed emitted");
        assert!(
            closed_event.1.contains("\"stopped\":true"),
            "{}",
            closed_event.1
        );
        assert!(events
            .iter()
            .any(|(e, p)| e == "capture:state" && p.contains("\"running\":false")));
        drop(events);
        let _ = std::fs::remove_file(path);
    }
}
