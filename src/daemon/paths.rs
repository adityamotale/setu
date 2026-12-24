//! Deterministic, isolated per-repository runtime and cache paths.
//!
//! Each canonical repository root hashes to its own 16-hex-char directory under the resolved
//! cache base so concurrent daemons for different repos never share sockets or databases.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{Result, SetuError};
use crate::io;

/// Resolved filesystem layout for a single repository's daemon and index cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RepoPaths {
    pub(crate) repo_root: PathBuf,
    pub(crate) cache_dir: PathBuf,
    pub(crate) db_dir: PathBuf,
    pub(crate) endpoint_path: PathBuf,
    pub(crate) log_path: PathBuf,
}

fn resolve_cache_base(cache_root_override: Option<&Path>) -> PathBuf {
    if let Some(dir) = cache_root_override {
        return dir.to_path_buf();
    }
    if let Some(dir) = std::env::var_os("SETU_CACHE_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("setu");
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(".cache").join("setu");
    }
    std::env::temp_dir().join("setu-cache")
}

/// Resolves and creates isolated cache, database, IPC endpoint, and log paths for `repo_root`.
///
/// Fails with `SetuError::InvalidInput` if `repo_root` does not exist or is not a directory.
pub(crate) fn resolve_repo_paths(
    repo_root: &Path,
    cache_root_override: Option<&Path>,
) -> Result<RepoPaths> {
    let canonical = fs::canonicalize(repo_root).map_err(|err| {
        SetuError::InvalidInput(format!(
            "invalid repo root '{}': {err}",
            repo_root.display()
        ))
    })?;
    if !canonical.is_dir() {
        return Err(SetuError::InvalidInput(format!(
            "repo root '{}' is not a directory",
            canonical.display()
        )));
    }

    let hash = io::hash_content(canonical.to_string_lossy().as_bytes());
    let base = resolve_cache_base(cache_root_override);
    let cache_dir = base.join(format!("{hash:016x}"));
    let db_dir = cache_dir.join("db");

    #[cfg(unix)]
    let endpoint_path = cache_dir.join("daemon.sock");
    #[cfg(not(unix))]
    let endpoint_path = cache_dir.join("daemon.port");

    let log_path = cache_dir.join("daemon.log");

    fs::create_dir_all(&cache_dir)?;
    fs::create_dir_all(&db_dir)?;

    Ok(RepoPaths {
        repo_root: canonical,
        cache_dir,
        db_dir,
        endpoint_path,
        log_path,
    })
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    struct TempDirGuard(PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn unique_temp(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("setu_paths_{label}_{nanos}"))
    }

    #[test]
    fn resolves_isolated_dirs_and_rejects_invalid_root() {
        let repo_a = TempDirGuard(unique_temp("a"));
        let repo_b = TempDirGuard(unique_temp("b"));
        let cache = TempDirGuard(unique_temp("cache"));
        fs::create_dir_all(&repo_a.0).unwrap();
        fs::create_dir_all(&repo_b.0).unwrap();

        let paths_a = resolve_repo_paths(&repo_a.0, Some(&cache.0)).unwrap();
        let paths_b = resolve_repo_paths(&repo_b.0, Some(&cache.0)).unwrap();

        assert_ne!(paths_a.cache_dir, paths_b.cache_dir);
        assert!(paths_a.cache_dir.is_dir());
        assert!(paths_a.db_dir.is_dir());
        assert_eq!(paths_a.db_dir, paths_a.cache_dir.join("db"));
        assert_eq!(paths_a.log_path, paths_a.cache_dir.join("daemon.log"));

        let missing = unique_temp("does_not_exist");
        assert!(resolve_repo_paths(&missing, Some(&cache.0)).is_err());

        let file_path = cache.0.join("not_a_dir.txt");
        fs::write(&file_path, "x").unwrap();
        assert!(resolve_repo_paths(&file_path, Some(&cache.0)).is_err());
    }
}
