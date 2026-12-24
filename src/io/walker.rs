//! Gitignore-aware repository traversal returning a deterministically sorted file list.
//!
//! Hidden files and common build/vendor directories are pruned during traversal. Output paths
//! are normalized to forward slashes relative to `root` and sorted lexicographically.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use ignore::WalkBuilder;

use crate::error::{Result, SetuError};
use crate::io::lang::detect_language;
use crate::io::reader::MAX_FILE_BYTES;
use crate::types::Language;

const SKIPPED_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist",
    "build",
    "vendor",
    "__pycache__",
    ".venv",
];

const SKIPPED_FILES: &[&str] = &[
    "Cargo.lock",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "composer.lock",
    "poetry.lock",
    "bun.lock",
];

/// Metadata for a single indexable file discovered by `walk_repo`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiscoveredFile {
    pub(crate) abs_path: PathBuf,
    pub(crate) rel_path: String,
    pub(crate) language: Language,
    pub(crate) modified_unix_secs: u64,
    pub(crate) size_bytes: u64,
}

fn is_skipped_dir(name: &str) -> bool {
    SKIPPED_DIRS.contains(&name)
}

fn is_skipped_file(name: &str) -> bool {
    SKIPPED_FILES.contains(&name)
}

/// Walks `root`, skipping ignored, hidden, unknown-language, and oversized files.
///
/// Returns `SetuError::InvalidInput` if `root` is not a directory. Walk/metadata errors on
/// individual entries are skipped silently.
pub(crate) fn walk_repo(root: &Path) -> Result<Vec<DiscoveredFile>> {
    if !root.is_dir() {
        return Err(SetuError::InvalidInput(format!(
            "not a directory: {}",
            root.display()
        )));
    }

    let mut builder = WalkBuilder::new(root);
    builder
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .require_git(false)
        .hidden(true)
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let is_dir = entry.file_type().is_some_and(|ft| ft.is_dir());
            if is_dir
                && let Some(name) = entry.file_name().to_str()
                && is_skipped_dir(name)
            {
                return false;
            }
            true
        });

    let mut files = Vec::new();
    for result in builder.build() {
        let entry = match result {
            Ok(e) => e,
            Err(_) => continue,
        };
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        if let Some(name) = entry.file_name().to_str()
            && is_skipped_file(name)
        {
            continue;
        }

        let abs_path = entry.into_path();
        let language = detect_language(&abs_path);
        if language == Language::Unknown {
            continue;
        }

        let Ok(metadata) = std::fs::metadata(&abs_path) else {
            continue;
        };
        let size_bytes = metadata.len();
        if size_bytes > MAX_FILE_BYTES {
            continue;
        }

        let modified_unix_secs = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());

        let rel_path = abs_path
            .strip_prefix(root)
            .unwrap_or(&abs_path)
            .to_string_lossy()
            .replace('\\', "/");

        files.push(DiscoveredFile {
            abs_path,
            rel_path,
            language,
            modified_unix_secs,
            size_bytes,
        });
    }

    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(files)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::walk_repo;
    use crate::types::Language;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("setu_walker_{label}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn walk_repo_respects_gitignore_vendor_dirs_and_sorts() {
        let dir = unique_temp_dir("repo");
        fs::write(dir.join(".gitignore"), "ignored.rs\n").unwrap();
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("target")).unwrap();
        fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();

        fs::write(dir.join("z.rs"), "fn z() {}\n").unwrap();
        fs::write(dir.join("src/a.rs"), "fn a() {}\n").unwrap();
        fs::write(dir.join("ignored.rs"), "fn ignored() {}\n").unwrap();
        fs::write(dir.join("target/gen.rs"), "fn gen() {}\n").unwrap();
        fs::write(dir.join("node_modules/pkg/index.js"), "export {};\n").unwrap();
        fs::write(dir.join("notes.txt"), "plain text\n").unwrap();

        let files = walk_repo(&dir).unwrap();
        let rels: Vec<&str> = files.iter().map(|f| f.rel_path.as_str()).collect();
        assert_eq!(rels, vec!["src/a.rs", "z.rs"]);
        assert_eq!(files[0].language, Language::Rust);
        assert_eq!(files[1].language, Language::Rust);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn walk_repo_rejects_missing_and_non_directory_paths() {
        let dir = unique_temp_dir("invalid");
        let missing = dir.join("does_not_exist");
        assert!(matches!(
            walk_repo(&missing),
            Err(crate::error::SetuError::InvalidInput(_))
        ));

        let file = dir.join("file.rs");
        fs::write(&file, b"fn main() {}\n").unwrap();
        assert!(matches!(
            walk_repo(&file),
            Err(crate::error::SetuError::InvalidInput(_))
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn walk_repo_skips_generated_lockfiles() {
        let dir = unique_temp_dir("lockfiles");
        fs::write(dir.join("package-lock.json"), "{}\n").unwrap();
        fs::write(dir.join("pnpm-lock.yaml"), "lockfileVersion: 9\n").unwrap();
        fs::write(dir.join("yarn.lock"), "# yarn lockfile\n").unwrap();
        fs::write(dir.join("composer.lock"), "{}\n").unwrap();
        fs::write(dir.join("poetry.lock"), "[[package]]\n").unwrap();
        fs::write(dir.join("bun.lock"), "{}\n").unwrap();
        fs::write(dir.join("Cargo.lock"), "version = 4\n").unwrap();
        fs::write(dir.join("package.json"), "{\"name\":\"app\"}\n").unwrap();
        fs::write(dir.join("config.yaml"), "port: 8080\n").unwrap();

        let files = walk_repo(&dir).unwrap();
        let rels: Vec<&str> = files.iter().map(|f| f.rel_path.as_str()).collect();
        assert_eq!(rels, vec!["config.yaml", "package.json"]);

        let _ = fs::remove_dir_all(&dir);
    }
}
