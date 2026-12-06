//! A bounded, read-only ZIP reader for PDX containers: stored and deflate
//! members, CRC checked, no ZIP64, no encryption. Nothing is written to disk.

use std::io::Read;

pub struct Member {
    pub name: String,
    pub data: Vec<u8>,
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// Names of the archive's members, in central-directory order.
pub fn names(b: &[u8]) -> Result<Vec<String>, String> {
    Ok(entries(b)?.into_iter().map(|e| e.name).collect())
}

struct Entry {
    name: String,
    method: u16,
    flags: u16,
    crc: u32,
    csize: u32,
    usize_: u32,
    local: u32,
}

fn entries(b: &[u8]) -> Result<Vec<Entry>, String> {
    let start = b.len().saturating_sub(22 + 0xFFFF);
    let eocd = (start..b.len().saturating_sub(21))
        .rev()
        .find(|&i| u32_at(b, i) == Some(0x0605_4b50))
        .ok_or("not a ZIP archive (no end of central directory)")?;
    let count = u16_at(b, eocd + 10).ok_or("truncated ZIP")?;
    let cd_size = u32_at(b, eocd + 12).ok_or("truncated ZIP")?;
    let cd_off = u32_at(b, eocd + 16).ok_or("truncated ZIP")?;
    if count == 0xFFFF || cd_size == u32::MAX || cd_off == u32::MAX {
        return Err("ZIP64 archives are not supported".into());
    }
    let mut out = Vec::with_capacity(count as usize);
    let mut p = cd_off as usize;
    for _ in 0..count {
        if u32_at(b, p) != Some(0x0201_4b50) {
            return Err("corrupt ZIP central directory".into());
        }
        let field = |o| u16_at(b, p + o).ok_or("truncated ZIP central directory");
        let n = field(28)? as usize;
        let e = field(30)? as usize;
        let c = field(32)? as usize;
        let name = b
            .get(p + 46..p + 46 + n)
            .ok_or("truncated ZIP central directory")?;
        out.push(Entry {
            name: String::from_utf8_lossy(name).into_owned(),
            method: field(10)?,
            flags: field(8)?,
            crc: u32_at(b, p + 16).ok_or("truncated ZIP")?,
            csize: u32_at(b, p + 20).ok_or("truncated ZIP")?,
            usize_: u32_at(b, p + 24).ok_or("truncated ZIP")?,
            local: u32_at(b, p + 42).ok_or("truncated ZIP")?,
        });
        p += 46 + n + e + c;
    }
    Ok(out)
}

/// Reads the members `want` accepts, refusing more than `budget` bytes in all.
pub fn read(b: &[u8], want: impl Fn(&str) -> bool, budget: u64) -> Result<Vec<Member>, String> {
    let mut total: u64 = 0;
    let mut out = Vec::new();
    for e in entries(b)? {
        if e.name.ends_with('/') || !want(&e.name) {
            continue;
        }
        if e.flags & 1 != 0 {
            return Err(format!(
                "{}: encrypted ZIP members are not supported",
                e.name
            ));
        }
        total += u64::from(e.usize_);
        if total > budget {
            return Err(format!(
                "PDX members exceed the {} MiB uncompressed limit",
                budget / (1024 * 1024)
            ));
        }
        let l = e.local as usize;
        if u32_at(b, l) != Some(0x0403_4b50) {
            return Err(format!("{}: corrupt local header", e.name));
        }
        let n = u16_at(b, l + 26).ok_or("truncated ZIP")? as usize;
        let x = u16_at(b, l + 28).ok_or("truncated ZIP")? as usize;
        let from = l + 30 + n + x;
        let raw = b
            .get(from..from + e.csize as usize)
            .ok_or_else(|| format!("{}: truncated member", e.name))?;
        let data = match e.method {
            0 => raw.to_vec(),
            8 => {
                let mut v = Vec::with_capacity(e.usize_ as usize);
                flate2::read::DeflateDecoder::new(raw)
                    .take(u64::from(e.usize_) + 1)
                    .read_to_end(&mut v)
                    .map_err(|err| format!("{}: {err}", e.name))?;
                v
            }
            m => {
                return Err(format!(
                    "{}: ZIP compression method {m} is not supported",
                    e.name
                ))
            }
        };
        if data.len() != e.usize_ as usize {
            return Err(format!("{}: size does not match the directory", e.name));
        }
        let mut crc = flate2::Crc::new();
        crc.update(&data);
        if crc.sum() != e.crc {
            return Err(format!("{}: CRC mismatch", e.name));
        }
        out.push(Member { name: e.name, data });
    }
    Ok(out)
}
