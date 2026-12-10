//! Capture files as they are on disk (SRS_capture §14, CP-040): a gzip
//! compressed pcap/pcapng (Wireshark's `.pcapng.gz`) is recognised by its
//! magic, not its name, and inflated once into a cache file, so every reader
//! (replay, seek, Trace file mode, Signals, analysis) reads and seeks a plain
//! file. The cache is keyed by path, size and modification time.
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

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

/// The plain file to read for `path`: `path` itself, or its inflated copy.
pub fn resolve(path: &str) -> Result<PathBuf, String> {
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

/// Opens `path` for reading, inflating a gzip file first (CP-040).
pub fn open(path: &str) -> Result<File, String> {
    let resolved = resolve(path)?;
    File::open(Path::new(&resolved)).map_err(|e| format!("open {path}: {e}"))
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
}
