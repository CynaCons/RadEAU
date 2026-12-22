//! Vector ASC, the text log: a header with the start date and the number base,
//! then one event per line with its time in seconds.

use std::io::{self, BufRead, Write};

use super::{
    days_from_civil, next_line, seconds_ns, Frame, Sink, FLAG_ERROR, FLAG_EXTENDED, FLAG_REMOTE,
    ID_MASK,
};
use crate::{DIR_RX, DIR_TX};

/// The flags field of a `CANFD` line.
const LINE_REMOTE: u32 = 0x0010;
const LINE_FDF: u32 = 0x1000;

struct Header {
    base: u32,
    relative: bool,
    /// Unix time of the measurement start, ns.
    start_ns: u64,
}

enum Event {
    Frame(u32, Frame),
    Skip(String),
    Nothing,
}

/// `Tue Nov 14 10:13:20.000 pm 2023` as seconds since the epoch, as if the
/// wall clock were UTC.
fn date_seconds(words: &[&str]) -> Option<(i64, u64)> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (&year, words) = words.split_last()?;
    let month = words.get(1)?;
    let month = i64::try_from(MONTHS.iter().position(|m| month.starts_with(m))?).ok()? + 1;
    let day: i64 = words.get(2)?.parse().ok()?;
    let mut clock = words.get(3)?.split(':');
    let mut hour: i64 = clock.next()?.parse().ok()?;
    let minute: i64 = clock.next()?.parse().ok()?;
    let second = clock.next()?;
    let (second, millis) = second.split_once('.').unwrap_or((second, "0"));
    let second: i64 = second.parse().ok()?;
    let millis: u64 = millis.parse().ok()?;
    match words.get(4) {
        Some(&"pm") if hour < 12 => hour += 12,
        Some(&"am") if hour == 12 => hour = 0,
        _ => {}
    }
    let year: i64 = year.parse().ok()?;
    if !(1..=31).contains(&day) || !(1970..=9999).contains(&year) || millis > 999 {
        return None;
    }
    let seconds = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second;
    Some((seconds, millis))
}

fn identifier(text: &str, base: u32) -> Option<u32> {
    let (digits, extended) = match text.strip_suffix(['x', 'X']) {
        Some(digits) => (digits, FLAG_EXTENDED),
        None => (text, 0),
    };
    let id = u32::from_str_radix(digits, base).ok()?;
    (id <= ID_MASK).then_some(id | extended)
}

fn direction(text: &str) -> Option<u8> {
    match text {
        "Rx" => Some(DIR_RX),
        "Tx" | "TxRq" => Some(DIR_TX),
        _ => None,
    }
}

fn bytes(words: &[&str], count: usize, base: u32) -> Option<Vec<u8>> {
    words
        .get(..count)?
        .iter()
        .map(|w| u8::from_str_radix(w, base).ok())
        .collect()
}

fn error_frame(ts_ns: u64) -> Frame {
    Frame {
        ts_ns,
        id: FLAG_ERROR,
        fd: false,
        brs: false,
        esi: false,
        len: 8,
        data: vec![0; 8],
        dir: DIR_RX,
    }
}

/// `<channel> <id> <Rx|Tx> d <dlc> <bytes>` or `… r [<dlc>]`.
fn classic(ts_ns: u64, words: &[&str], base: u32) -> Option<Event> {
    let channel: u32 = words.first()?.parse().ok()?;
    let second = *words.get(1)?;
    if second.starts_with("ErrorFrame") {
        return Some(Event::Frame(channel, error_frame(ts_ns)));
    }
    let Some(mut id) = identifier(second, base) else {
        // `1 Statistic: …`, `1 Status …`: an event of the channel.
        let kind = second.trim_end_matches(':');
        return kind
            .bytes()
            .all(|b| b.is_ascii_alphabetic())
            .then(|| Event::Skip(kind.to_string()));
    };
    let dir = direction(words.get(2)?)?;
    let (len, data) = match *words.get(3)? {
        "d" => {
            let len = u8::from_str_radix(words.get(4)?, 16)
                .ok()
                .filter(|&n| n <= 8)?;
            (len, bytes(&words[5..], usize::from(len), base)?)
        }
        "r" => {
            id |= FLAG_REMOTE;
            let len = words
                .get(4)
                .and_then(|w| u8::from_str_radix(w, 16).ok())
                .filter(|&n| n <= 8);
            (len.unwrap_or(0), Vec::new())
        }
        _ => return None,
    };
    Some(Event::Frame(
        channel,
        Frame {
            ts_ns,
            id,
            fd: false,
            brs: false,
            esi: false,
            len,
            data,
            dir,
        },
    ))
}

/// `CANFD <channel> <Rx|Tx> <id> [name] <brs> <esi> <dlc> <length> <bytes>
/// <duration> <bits> <flags> …`.
fn fd(ts_ns: u64, words: &[&str], base: u32) -> Option<Event> {
    let channel: u32 = words.first()?.parse().ok()?;
    let dir = direction(words.get(1)?)?;
    if words.get(2)?.starts_with("ErrorFrame") {
        return Some(Event::Frame(channel, error_frame(ts_ns)));
    }
    let mut id = identifier(words.get(2)?, base)?;
    let mut at = 3;
    if !matches!(*words.get(at)?, "0" | "1") {
        at += 1; // the symbolic name
    }
    let flag = |w: &str| match w {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    };
    let brs = flag(words.get(at)?)?;
    let esi = flag(words.get(at + 1)?)?;
    let len: u8 = words.get(at + 3)?.parse().ok().filter(|&n| n <= 64)?;
    let mut data = bytes(words.get(at + 4..)?, usize::from(len), base)?;
    let line_flags = words
        .get(at + 4 + usize::from(len) + 2)
        .and_then(|w| u32::from_str_radix(w, 16).ok());
    let is_fd = line_flags.is_none_or(|f| f & LINE_FDF != 0);
    if line_flags.is_some_and(|f| f & LINE_REMOTE != 0) {
        id |= FLAG_REMOTE;
        data.clear();
    }
    Some(Event::Frame(
        channel,
        Frame {
            ts_ns,
            id,
            fd: is_fd,
            brs: is_fd && brs,
            esi: is_fd && esi,
            len,
            data,
            dir,
        },
    ))
}

fn event(ts_ns: u64, words: &[&str], base: u32) -> Option<Event> {
    match *words.first()? {
        "CANFD" => fd(ts_ns, &words[1..], base),
        "Start" => Some(Event::Nothing),
        first if first.bytes().all(|b| b.is_ascii_digit()) => classic(ts_ns, words, base),
        first => {
            let kind = first.trim_end_matches(':');
            kind.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                .then(|| Event::Skip(kind.to_string()))
        }
    }
}

pub(super) fn read(
    mut input: impl BufRead,
    sink: &mut Sink<impl Write>,
    local_offset: impl Fn(i64) -> i64,
) -> io::Result<()> {
    let mut header = Header {
        base: 16,
        relative: false,
        start_ns: 0,
    };
    let mut previous_ns = 0_u64;
    let mut number = 0_u64;
    while let Some(line) = next_line(&mut input)? {
        number += 1;
        let line = match line {
            Ok(line) => line,
            Err(why) => {
                sink.stop(format!("line {number}: {why}"));
                break;
            }
        };
        let words: Vec<&str> = line
            .trim_start_matches('\u{feff}')
            .split_ascii_whitespace()
            .collect();
        let Some(&first) = words.first() else {
            continue;
        };
        let start = |words: &[&str]| {
            date_seconds(words).and_then(|(seconds, millis)| {
                u64::try_from(seconds - local_offset(seconds))
                    .ok()?
                    .checked_mul(1_000_000_000)
                    .map(|ns| ns + millis * 1_000_000)
            })
        };
        match first {
            "date" => header.start_ns = start(&words[1..]).unwrap_or(header.start_ns),
            "base" => {
                header.base = if words.get(1) == Some(&"dec") { 10 } else { 16 };
                header.relative = words.contains(&"relative");
            }
            "Begin" => {
                // `Begin Triggerblock <date>` is when times start.
                let date = words.get(2..).and_then(start);
                header.start_ns = date.unwrap_or(header.start_ns);
            }
            "End" | "internal" | "no" => {}
            _ if first.starts_with("//") => {}
            _ => {
                let time = seconds_ns(first);
                let parsed = time.and_then(|t| {
                    let at = if header.relative {
                        previous_ns = previous_ns.saturating_add(t);
                        previous_ns
                    } else {
                        t
                    };
                    event(header.start_ns.saturating_add(at), &words[1..], header.base)
                });
                match parsed {
                    Some(Event::Frame(channel, frame)) => {
                        let name = format!("can{}", channel.saturating_sub(1));
                        sink.frame(&name, &frame)?;
                    }
                    Some(Event::Skip(kind)) => sink.skip(&kind),
                    Some(Event::Nothing) => {}
                    None => {
                        sink.stop(format!("line {number}: not an ASC event"));
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}
