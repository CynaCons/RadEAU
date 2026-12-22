//! Vector BLF, the binary log: a `LOGG` header, then objects, most of them
//! zlib containers which hold the event objects as one stream. Field layout as
//! python-can reads it. Every length is checked before it is used.

use std::io::{self, BufRead, Read, Write};

use super::{days_from_civil, Frame, Sink, FLAG_ERROR, FLAG_EXTENDED, FLAG_REMOTE, ID_MASK};
use crate::{DIR_RX, DIR_TX};

const FILE_HEADER: usize = 72;
const OBJECT_BASE: usize = 16;
const LOG_CONTAINER: u32 = 10;
const CONTAINER_HEADER: usize = 16;
const CAN_MESSAGE: u32 = 1;
const CAN_ERROR: u32 = 2;
const CAN_ERROR_EXT: u32 = 73;
const CAN_MESSAGE2: u32 = 86;
const CAN_FD_MESSAGE: u32 = 100;
const CAN_FD_MESSAGE_64: u32 = 101;
const CAN_FD_ERROR_64: u32 = 104;
/// Writers make containers of 128 KiB; anything near this is damage.
const MAX_OBJECT: usize = 32 * 1024 * 1024;
const TIME_TEN_MICROSECONDS: u32 = 1;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

/// Fills `buf` as far as the input goes.
fn fill(input: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut done = 0;
    while done < buf.len() {
        let n = input.read(&mut buf[done..])?;
        if n == 0 {
            break;
        }
        done += n;
    }
    Ok(done)
}

/// The measurement start of the file header (a `SYSTEMTIME`), Unix ns.
fn start_ns(header: &[u8]) -> Option<u64> {
    let field = |n: usize| u16_at(header, 40 + n * 2).map(i64::from);
    let (year, month, day) = (field(0)?, field(1)?, field(3)?);
    if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Some(0);
    }
    let seconds =
        days_from_civil(year, month, day) * 86_400 + field(4)? * 3600 + field(5)? * 60 + field(6)?;
    let ns = u64::try_from(seconds).ok()?.checked_mul(1_000_000_000)?;
    ns.checked_add(u64::try_from(field(7)?).ok()? * 1_000_000)
}

fn channel_of(number: u16) -> String {
    format!("can{}", number.saturating_sub(1))
}

/// The identifier of a message object, extended flag included.
fn identifier(raw: u32) -> u32 {
    raw & (ID_MASK | FLAG_EXTENDED)
}

fn length_of_code(code: u8) -> u8 {
    const LENGTHS: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 48, 64];
    LENGTHS[usize::from(code & 0x0F)]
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

/// A CAN object's frame and channel; `None` when the object is too short.
fn frame(kind: u32, ts_ns: u64, body: &[u8], header: usize) -> Option<(String, Frame)> {
    let mut frame = error_frame(ts_ns);
    let channel = match kind {
        CAN_MESSAGE | CAN_MESSAGE2 => {
            let flags = *body.get(2)?;
            let dlc = *body.get(3)?;
            frame.id = identifier(u32_at(body, 4)?);
            frame.len = dlc.min(8);
            frame.data = body.get(8..8 + usize::from(frame.len))?.to_vec();
            frame.dir = if flags & 0x01 == 0 { DIR_RX } else { DIR_TX };
            if flags & 0x80 != 0 {
                frame.id |= FLAG_REMOTE;
                frame.data.clear();
            }
            u16_at(body, 0)?
        }
        CAN_ERROR | CAN_ERROR_EXT => u16_at(body, 0)?,
        CAN_FD_MESSAGE => {
            let flags = *body.get(2)?;
            let fd_flags = *body.get(13)?;
            let valid = (*body.get(14)?).min(64);
            frame.id = identifier(u32_at(body, 4)?);
            frame.fd = fd_flags & 0x01 != 0;
            frame.brs = fd_flags & 0x02 != 0;
            frame.esi = fd_flags & 0x04 != 0;
            frame.len = valid;
            frame.data = body.get(20..20 + usize::from(valid))?.to_vec();
            frame.dir = if flags & 0x01 == 0 { DIR_RX } else { DIR_TX };
            if flags & 0x80 != 0 {
                frame.id |= FLAG_REMOTE;
                frame.len = length_of_code(*body.get(3)?).min(8);
                frame.data.clear();
            }
            u16_at(body, 0)?
        }
        CAN_FD_MESSAGE_64 => {
            let code = *body.get(1)?;
            let valid = (*body.get(2)?).min(64);
            let flags = u32_at(body, 12)?;
            frame.id = identifier(u32_at(body, 4)?);
            frame.fd = flags & 0x1000 != 0;
            frame.brs = flags & 0x2000 != 0;
            frame.esi = flags & 0x4000 != 0;
            frame.dir = if *body.get(34)? == 0 { DIR_RX } else { DIR_TX };
            // Data past the object's extended part, or past its end, is zero.
            let extended = usize::from(*body.get(35)?);
            let end = if extended == 0 {
                body.len()
            } else {
                extended.saturating_sub(header).min(body.len())
            };
            frame.len = valid;
            let stored = body.get(40..end.max(40)).unwrap_or_default();
            frame.data = stored.iter().copied().take(usize::from(valid)).collect();
            frame.data.resize(usize::from(valid), 0);
            if flags & 0x0010 != 0 {
                frame.id |= FLAG_REMOTE;
                frame.len = length_of_code(code).min(8);
                frame.data.clear();
            }
            u16::from(*body.first()?)
        }
        CAN_FD_ERROR_64 => u16::from(*body.first()?),
        _ => return None,
    };
    Some((channel_of(channel), frame))
}

fn kind_name(kind: u32) -> String {
    match kind {
        11 | 57 => "LIN message".into(),
        31 | 32 => "CAN statistics".into(),
        65 => "Application text".into(),
        90 => "System variable".into(),
        92 => "Global marker".into(),
        96 => "Event comment".into(),
        71 | 72 | 120 => "Ethernet frame".into(),
        other => format!("BLF object type {other}"),
    }
}

/// The event objects of the containers, which may cross from one to the next.
struct Objects {
    pending: Vec<u8>,
    start_ns: u64,
}

impl Objects {
    /// Reads every whole object in `pending`; `Err` names what is wrong.
    fn drain(&mut self, sink: &mut Sink<impl Write>) -> io::Result<Result<(), String>> {
        let buf = std::mem::take(&mut self.pending);
        let mut at = 0;
        loop {
            // Objects are padded to a multiple of four.
            let window = &buf[at..buf.len().min(at + 8)];
            let Some(found) = window.windows(4).position(|w| w == b"LOBJ") else {
                if window.len() == 8 {
                    return Ok(Err("no object where one was expected".into()));
                }
                break;
            };
            let object = &buf[at + found..];
            let (Some(header), Some(version), Some(size), Some(kind)) = (
                u16_at(object, 4),
                u16_at(object, 6),
                u32_at(object, 8),
                u32_at(object, 12),
            ) else {
                break;
            };
            let size = size as usize;
            if !(OBJECT_BASE..=MAX_OBJECT).contains(&size) {
                return Ok(Err(format!("an object of {size} bytes")));
            }
            let Some(object) = object.get(..size) else {
                break;
            };
            self.object(sink, object, usize::from(header), version, kind)?;
            at += found + size;
        }
        self.pending = buf[at..].to_vec();
        Ok(Ok(()))
    }

    fn object(
        &self,
        sink: &mut Sink<impl Write>,
        object: &[u8],
        header: usize,
        version: u16,
        kind: u32,
    ) -> io::Result<()> {
        // Header version 1 is 16 bytes after the base, version 2 is 24.
        let body_at = match version {
            1 => OBJECT_BASE + 16,
            2 => OBJECT_BASE + 24,
            _ => {
                sink.skip(&kind_name(kind));
                return Ok(());
            }
        };
        let (Some(flags), Some(time), Some(body)) = (
            u32_at(object, OBJECT_BASE),
            u64_at(object, OBJECT_BASE + 8),
            object.get(body_at..),
        ) else {
            sink.skip("Cut object");
            return Ok(());
        };
        let unit = if flags == TIME_TEN_MICROSECONDS {
            10_000
        } else {
            1
        };
        let ts_ns = self.start_ns.saturating_add(time.saturating_mul(unit));
        if let Some((channel, frame)) = frame(kind, ts_ns, body, header.max(body_at)) {
            sink.frame(&channel, &frame)
        } else {
            sink.skip(&kind_name(kind));
            Ok(())
        }
    }
}

pub(super) fn read(mut input: impl BufRead, sink: &mut Sink<impl Write>) -> io::Result<()> {
    let mut header = [0; FILE_HEADER];
    let read = fill(&mut input, &mut header)?;
    let size = u32_at(&header, 4).unwrap_or(0) as usize;
    if read < FILE_HEADER || !(FILE_HEADER..=MAX_OBJECT).contains(&size) {
        sink.stop("byte 0: the file header is cut or wrong".into());
        return Ok(());
    }
    let mut offset = size as u64;
    if io::copy(
        &mut (&mut input).take((size - FILE_HEADER) as u64),
        &mut io::sink(),
    )? < (size - FILE_HEADER) as u64
    {
        sink.stop("byte 0: the file header is cut".into());
        return Ok(());
    }
    let mut objects = Objects {
        pending: Vec::new(),
        start_ns: start_ns(&header).unwrap_or(0),
    };
    loop {
        let stop = |why: &str| format!("byte {offset}: {why}");
        let mut base = [0; OBJECT_BASE];
        let read = fill(&mut input, &mut base)?;
        if read == 0 {
            break;
        }
        let size = u32_at(&base, 8).unwrap_or(0) as usize;
        if read < OBJECT_BASE || &base[..4] != b"LOBJ" {
            sink.stop(stop("no object where one was expected"));
            break;
        }
        if !(OBJECT_BASE..=MAX_OBJECT).contains(&size) {
            sink.stop(stop("an object with an impossible size"));
            break;
        }
        let mut body = Vec::new();
        (&mut input)
            .take((size - OBJECT_BASE) as u64)
            .read_to_end(&mut body)?;
        let cut = body.len() < size - OBJECT_BASE;
        let kind = u32_at(&base, 12).unwrap_or(0);
        let mut failed = cut.then(|| stop("the file ends inside an object"));
        if kind == LOG_CONTAINER {
            let data = body.get(CONTAINER_HEADER..).unwrap_or_default();
            match u16_at(&body, 0) {
                Some(0) => objects.pending.extend_from_slice(data),
                Some(2) => {
                    let mut inflated = Vec::new();
                    let fault = flate2::read::ZlibDecoder::new(data)
                        .take(MAX_OBJECT as u64)
                        .read_to_end(&mut inflated)
                        .is_err();
                    // A cut block inflates correctly as far as it goes. One
                    // that fails its check may hold invented bytes anywhere,
                    // so none of it is shown as frames.
                    if !fault || cut {
                        objects.pending.extend_from_slice(&inflated);
                    }
                    if fault {
                        failed.get_or_insert_with(|| {
                            stop("a compressed block is damaged; its frames are left out")
                        });
                    }
                }
                _ => sink.skip("Container of unknown compression"),
            }
        } else if !cut {
            objects.pending.extend_from_slice(&base);
            objects.pending.extend_from_slice(&body);
        }
        if let Err(why) = objects.drain(sink)? {
            failed.get_or_insert_with(|| stop(&why));
        }
        if let Some(why) = failed {
            sink.stop(why);
            break;
        }
        let padding = (size % 4) as u64;
        io::copy(&mut (&mut input).take(padding), &mut io::sink())?;
        offset += size as u64 + padding;
    }
    Ok(())
}
