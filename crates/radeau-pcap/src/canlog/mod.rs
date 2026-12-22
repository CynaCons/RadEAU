//! CN-007: CAN log files (Vector ASC and BLF, `candump -L`) converted to
//! pcapng with link type 227, so that everything which reads a capture reads
//! a log too. A damaged file is read up to the damage, which is reported; what
//! a log holds besides CAN frames is counted by kind.

mod asc;
mod blf;
mod candump;

use std::{
    collections::BTreeMap,
    io::{self, BufRead, Write},
};

use crate::{PcapngWriter, LINKTYPE_SOCKETCAN};

const FLAG_EXTENDED: u32 = 0x8000_0000;
const FLAG_REMOTE: u32 = 0x4000_0000;
const FLAG_ERROR: u32 = 0x2000_0000;
const ID_MASK: u32 = 0x1FFF_FFFF;
const FD_BRS: u8 = 0x01;
const FD_ESI: u8 = 0x02;
const FD_FDF: u8 = 0x04;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Asc,
    Blf,
    Candump,
}

impl LogFormat {
    pub fn name(self) -> &'static str {
        match self {
            LogFormat::Asc => "ASC",
            LogFormat::Blf => "BLF",
            LogFormat::Candump => "candump",
        }
    }
}

/// What a conversion read, and what it did not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogReport {
    pub format: LogFormat,
    pub frames: u64,
    /// Entries that are not CAN frames, by kind.
    pub skipped: BTreeMap<String, u64>,
    /// Where and why reading stopped before the end of the file.
    pub stopped: Option<String>,
}

/// The log format of a file by its first bytes, whatever its name.
pub fn detect(head: &[u8]) -> Option<LogFormat> {
    if head.starts_with(b"LOGG") {
        return Some(LogFormat::Blf);
    }
    let text = String::from_utf8_lossy(head);
    let mut lines = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("//"));
    let first = lines.next()?;
    if first.starts_with("date ") || first.starts_with("base ") {
        return Some(LogFormat::Asc);
    }
    candump::is_line(first).then_some(LogFormat::Candump)
}

/// One CAN frame of a log.
struct Frame {
    ts_ns: u64,
    /// The identifier with its extended, remote and error flags.
    id: u32,
    fd: bool,
    brs: bool,
    esi: bool,
    /// Stated length; a remote frame has no data.
    len: u8,
    data: Vec<u8>,
    dir: u8,
}

/// Writes the frames, one pcapng interface per channel name.
struct Sink<W: Write> {
    writer: PcapngWriter<W>,
    interfaces: Vec<(String, u32)>,
    report: LogReport,
}

impl<W: Write> Sink<W> {
    fn frame(&mut self, channel: &str, frame: &Frame) -> io::Result<()> {
        let known = self.interfaces.iter().find(|(name, _)| name == channel);
        let interface = if let Some((_, id)) = known {
            *id
        } else {
            let id = self.writer.add_interface(channel, LINKTYPE_SOCKETCAN)?;
            self.interfaces.push((channel.to_string(), id));
            id
        };
        let mut record = Vec::with_capacity(8 + frame.data.len());
        record.extend_from_slice(&frame.id.to_be_bytes());
        let flags = if frame.fd {
            FD_FDF | if frame.brs { FD_BRS } else { 0 } | if frame.esi { FD_ESI } else { 0 }
        } else {
            0
        };
        record.extend_from_slice(&[frame.len, flags, 0, 0]);
        record.extend_from_slice(&frame.data);
        self.report.frames += 1;
        self.writer.write_record_on(
            interface,
            frame.ts_ns,
            frame.dir,
            &record,
            record.len() as u32,
        )
    }

    fn skip(&mut self, kind: &str) {
        *self.report.skipped.entry(kind.to_string()).or_default() += 1;
    }

    fn stop(&mut self, why: String) {
        self.report.stopped.get_or_insert(why);
    }
}

/// Converts `input` to pcapng on `output`. `local_offset` gives the offset
/// from UTC, in seconds, of a local wall-clock time given as if it were UTC:
/// an ASC header states local time.
///
/// # Errors
/// Reading `input` or writing `output` fails. Damage in the log is not an
/// error: it is in the report.
pub fn convert(
    input: impl BufRead,
    format: LogFormat,
    output: impl Write,
    local_offset: impl Fn(i64) -> i64,
) -> io::Result<LogReport> {
    let article = if format == LogFormat::Asc { "an" } else { "a" };
    let comment = format!("Converted from {article} {} log", format.name());
    let mut sink = Sink {
        writer: PcapngWriter::with_interfaces(output, Some(&comment), &[])?,
        interfaces: Vec::new(),
        report: LogReport {
            format,
            frames: 0,
            skipped: BTreeMap::new(),
            stopped: None,
        },
    };
    match format {
        LogFormat::Asc => asc::read(input, &mut sink, local_offset)?,
        LogFormat::Blf => blf::read(input, &mut sink)?,
        LogFormat::Candump => candump::read(input, &mut sink)?,
    }
    sink.writer.flush()?;
    Ok(sink.report)
}

/// Longest line a text log may have (an FD frame needs a few hundred bytes).
const MAX_LINE: u64 = 4096;

/// The next line, without its end; `Err(reason)` when it is not text.
fn next_line(input: &mut impl BufRead) -> io::Result<Option<Result<String, &'static str>>> {
    let mut line = Vec::new();
    if io::Read::take(&mut *input, MAX_LINE + 1).read_until(b'\n', &mut line)? == 0 {
        return Ok(None);
    }
    if line.len() as u64 > MAX_LINE {
        return Ok(Some(Err("the line is too long")));
    }
    // ASC comments may be in the writer's code page; frames are ASCII.
    if line.iter().any(|&b| b < 0x20 && !b"\t\r\n".contains(&b)) {
        return Ok(Some(Err("the line is not text")));
    }
    Ok(Some(Ok(String::from_utf8_lossy(&line).trim().to_string())))
}

/// Seconds with a decimal point as nanoseconds, without rounding through a
/// float.
fn seconds_ns(text: &str) -> Option<u64> {
    let (whole, fraction) = text.split_once('.')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || !digits(fraction) || fraction.len() > 9 {
        return None;
    }
    let scale = 10_u64.pow(9 - fraction.len() as u32);
    whole
        .parse::<u64>()
        .ok()?
        .checked_mul(1_000_000_000)?
        .checked_add(fraction.parse::<u64>().ok()? * scale)
}

/// Days since 1970-01-01 of a Gregorian date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cn_007_a_log_is_known_by_its_first_bytes() {
        assert_eq!(detect(b"LOGG\x90\0\0\0"), Some(LogFormat::Blf));
        assert_eq!(
            detect(b"date Tue Dec 22 06:53:47.980 2026\r\nbase hex"),
            Some(LogFormat::Asc)
        );
        assert_eq!(
            detect(b"(1700000000.000000) can0 0C0#00 R\n"),
            Some(LogFormat::Candump)
        );
        assert_eq!(detect(b"2026-12-22 10:00:00 INFO started\n"), None);
        assert_eq!(detect(&[0xd4, 0xc3, 0xb2, 0xa1]), None);
    }

    #[test]
    fn cn_007_times_and_dates() {
        assert_eq!(seconds_ns("1.000061"), Some(1_000_061_000));
        assert_eq!(seconds_ns("12"), None);
        assert_eq!(seconds_ns("-1.0"), None);
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(
            days_from_civil(2023, 11, 14) * 86_400 + 80_000,
            1_700_000_000
        );
    }
}
