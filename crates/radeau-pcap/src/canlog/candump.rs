//! `candump -L`: `(seconds.fraction) interface ID#DATA [R|T]`, `##f` for FD,
//! `#R<len>` for a remote frame.

use std::io::{self, BufRead, Write};

use super::{
    next_line, seconds_ns, Frame, Sink, FD_BRS, FD_ESI, FLAG_ERROR, FLAG_EXTENDED, FLAG_REMOTE,
    ID_MASK,
};
use crate::{DIR_RX, DIR_TX, DIR_UNKNOWN};

enum Line {
    Frame(String, Frame),
    Skip(&'static str),
}

pub(super) fn is_line(line: &str) -> bool {
    parse(line).is_some()
}

fn hex_bytes(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text.bytes().filter(|&b| b != b'.').collect();
    if !digits.len().is_multiple_of(2) || !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    digits
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

fn parse(line: &str) -> Option<Line> {
    let mut words = line.split_ascii_whitespace();
    let ts_ns = seconds_ns(words.next()?.strip_prefix('(')?.strip_suffix(')')?)?;
    let channel = words.next()?.to_string();
    let frame = words.next()?;
    let dir = match words.next() {
        Some("R") => DIR_RX,
        Some("T") => DIR_TX,
        None => DIR_UNKNOWN,
        Some(_) => return None,
    };
    let (id_text, rest) = frame.split_once('#')?;
    if !matches!(id_text.len(), 3 | 8) || !id_text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let raw = u32::from_str_radix(id_text, 16).ok()?;
    let mut id = raw & ID_MASK;
    if raw & FLAG_ERROR != 0 {
        id |= FLAG_ERROR;
    } else if id_text.len() == 8 {
        id |= FLAG_EXTENDED;
    }
    let mut frame = Frame {
        ts_ns,
        id,
        fd: false,
        brs: false,
        esi: false,
        len: 0,
        data: Vec::new(),
        dir,
    };
    // CAN XL has a third `#`.
    if rest.starts_with("##") {
        return Some(Line::Skip("CAN XL frame"));
    }
    if let Some(fd) = rest.strip_prefix('#') {
        let flags = u8::from_str_radix(fd.get(..1)?, 16).ok()?;
        frame.fd = true;
        frame.brs = flags & FD_BRS != 0;
        frame.esi = flags & FD_ESI != 0;
        frame.data = hex_bytes(fd.get(1..)?)?;
        if frame.data.len() > 64 {
            return None;
        }
        frame.len = frame.data.len() as u8;
    } else if let Some(length) = rest.strip_prefix(['R', 'r']) {
        frame.id |= FLAG_REMOTE;
        // `R8_B`: a length of 8 with a raw DLC after the underscore.
        let length = length.split('_').next()?;
        frame.len = if length.is_empty() {
            0
        } else {
            length.parse().ok().filter(|&n| n <= 8)?
        };
    } else {
        frame.data = hex_bytes(rest.split('_').next()?)?;
        if frame.data.len() > 8 {
            return None;
        }
        frame.len = frame.data.len() as u8;
    }
    Some(Line::Frame(channel, frame))
}

pub(super) fn read(mut input: impl BufRead, sink: &mut Sink<impl Write>) -> io::Result<()> {
    let mut number = 0_u64;
    while let Some(line) = next_line(&mut input)? {
        number += 1;
        let parsed = match line {
            Ok(line) if line.is_empty() => continue,
            Ok(line) => parse(&line).ok_or("not a candump line"),
            Err(why) => Err(why),
        };
        match parsed {
            Ok(Line::Frame(channel, frame)) => sink.frame(&channel, &frame)?,
            Ok(Line::Skip(kind)) => sink.skip(kind),
            Err(why) => {
                sink.stop(format!("line {number}: {why}"));
                break;
            }
        }
    }
    Ok(())
}
