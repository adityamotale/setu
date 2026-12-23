//! Bounded source file reader with binary filtering and FNV-1a content hashing.
//!
//! Files larger than `max_bytes` or containing a NUL byte in the first `0x2000` bytes are
//! skipped (`Ok(None)`) rather than treated as errors.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::error::Result;

/// Default upper bound (1 MiB) for source files eligible for indexing.
pub(crate) const MAX_FILE_BYTES: u64 = 1_048_576;

const BINARY_PROBE_BYTES: usize = 0x2000;
#[allow(dead_code)]
const FNV1A_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
#[allow(dead_code)]
const FNV1A_PRIME: u64 = 0x100000001b3;

/// Reads `path` into memory if its size is within `max_bytes` and its prefix looks non-binary.
///
/// Returns `Ok(None)` for oversized or binary files; returns `Err` for OS I/O failures.
pub(crate) fn read_source_file(path: &Path, max_bytes: u64) -> Result<Option<Vec<u8>>> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    if len > max_bytes {
        return Ok(None);
    }

    let mut buf = Vec::with_capacity(usize::try_from(len.min(max_bytes)).unwrap_or(0));
    file.by_ref()
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Ok(None);
    }

    let probe_len = BINARY_PROBE_BYTES.min(buf.len());
    if buf[..probe_len].contains(&0u8) {
        return Ok(None);
    }

    Ok(Some(buf))
}

#[allow(dead_code)]
pub(crate) fn hash_content(bytes: &[u8]) -> u64 {
    let mut hash = FNV1A_OFFSET_BASIS;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV1A_PRIME);
    }
    hash
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{hash_content, read_source_file};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("setu_reader_{label}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn hash_content_is_deterministic() {
        let a = hash_content(b"fn main() {}");
        let b = hash_content(b"fn main() {}");
        let c = hash_content(b"fn main() { let x = 1; }");
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn read_source_file_filters_binary_and_oversized() {
        let dir = unique_temp_dir("filters");

        let valid = dir.join("ok.rs");
        fs::write(&valid, b"fn ok() {}\n").unwrap();
        assert_eq!(
            read_source_file(&valid, 1024).unwrap(),
            Some(b"fn ok() {}\n".to_vec())
        );

        let binary = dir.join("bin.rs");
        fs::write(&binary, b"fn\0bin() {}").unwrap();
        assert_eq!(read_source_file(&binary, 1024).unwrap(), None);

        let large = dir.join("big.rs");
        fs::write(&large, vec![b'a'; 64]).unwrap();
        assert_eq!(read_source_file(&large, 32).unwrap(), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_source_file_boundary_missing_and_late_nul() {
        let dir = unique_temp_dir("boundaries");

        let missing = dir.join("missing.rs");
        assert!(read_source_file(&missing, 1024).is_err());

        let exact = dir.join("exact.rs");
        let exact_bytes = vec![b'x'; 32];
        fs::write(&exact, &exact_bytes).unwrap();
        assert_eq!(read_source_file(&exact, 32).unwrap(), Some(exact_bytes));

        let over = dir.join("over.rs");
        fs::write(&over, vec![b'x'; 33]).unwrap();
        assert_eq!(read_source_file(&over, 32).unwrap(), None);

        let late_nul = dir.join("late_nul.rs");
        let mut content = vec![b'a'; 0x2000];
        content.push(0u8);
        fs::write(&late_nul, &content).unwrap();
        assert_eq!(read_source_file(&late_nul, 0x4000).unwrap(), Some(content));

        let _ = fs::remove_dir_all(&dir);
    }
}
