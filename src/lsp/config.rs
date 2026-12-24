//! Language server discovery, binary priority lists, and LSP language-id mapping.
//!
//! `discover_server_in_dirs` is pure and deterministic so unit tests never depend on host
//! binaries. `discover_server` reads `PATH` and optional `SETU_LSP_*` override variables.

use std::path::{Path, PathBuf};

use crate::error::{Result, SetuError};
use crate::types::Language;

/// Supported external language server families.
#[allow(dead_code)] // Staged for Task 9b/9c
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum LspServerKind {
    RustAnalyzer,
    BasedPyright,
    Pyright,
    Vtsls,
    TypeScriptLanguageServer,
    Gopls,
}

/// Resolved executable command line for launching a language server over stdio.
#[allow(dead_code)] // Staged for Task 9b/9c
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LspServerSpec {
    pub(crate) kind: LspServerKind,
    pub(crate) binary: PathBuf,
    pub(crate) args: Vec<String>,
    pub(crate) default_language_id: &'static str,
}

struct ServerCandidate {
    binary_name: &'static str,
    kind: LspServerKind,
    args: &'static [&'static str],
    default_language_id: &'static str,
}

const RUST_CANDIDATES: &[ServerCandidate] = &[ServerCandidate {
    binary_name: "rust-analyzer",
    kind: LspServerKind::RustAnalyzer,
    args: &[],
    default_language_id: "rust",
}];

const PYTHON_CANDIDATES: &[ServerCandidate] = &[
    ServerCandidate {
        binary_name: "basedpyright-langserver",
        kind: LspServerKind::BasedPyright,
        args: &["--stdio"],
        default_language_id: "python",
    },
    ServerCandidate {
        binary_name: "pyright-langserver",
        kind: LspServerKind::Pyright,
        args: &["--stdio"],
        default_language_id: "python",
    },
];

const TS_CANDIDATES: &[ServerCandidate] = &[
    ServerCandidate {
        binary_name: "vtsls",
        kind: LspServerKind::Vtsls,
        args: &["--stdio"],
        default_language_id: "typescript",
    },
    ServerCandidate {
        binary_name: "typescript-language-server",
        kind: LspServerKind::TypeScriptLanguageServer,
        args: &["--stdio"],
        default_language_id: "typescript",
    },
];

const JS_CANDIDATES: &[ServerCandidate] = &[
    ServerCandidate {
        binary_name: "vtsls",
        kind: LspServerKind::Vtsls,
        args: &["--stdio"],
        default_language_id: "javascript",
    },
    ServerCandidate {
        binary_name: "typescript-language-server",
        kind: LspServerKind::TypeScriptLanguageServer,
        args: &["--stdio"],
        default_language_id: "javascript",
    },
];

const GO_CANDIDATES: &[ServerCandidate] = &[ServerCandidate {
    binary_name: "gopls",
    kind: LspServerKind::Gopls,
    args: &["serve"],
    default_language_id: "go",
}];

/// Returns the LSP `languageId` for `lang` and `path`, or `None` if unsupported.
#[allow(dead_code)] // Staged for Task 9b/9c
pub(crate) fn lsp_language_id(lang: Language, path: &Path) -> Option<&'static str> {
    match lang {
        Language::Rust => Some("rust"),
        Language::Python => Some("python"),
        Language::Go => Some("go"),
        Language::TypeScript => {
            if has_extension_ci(path, "tsx") {
                Some("typescriptreact")
            } else {
                Some("typescript")
            }
        }
        Language::JavaScript => {
            if has_extension_ci(path, "jsx") {
                Some("javascriptreact")
            } else {
                Some("javascript")
            }
        }
        _ => None,
    }
}

/// Discovers a language server for `lang` using `PATH` and optional `SETU_LSP_*` overrides.
#[allow(dead_code)] // Staged for Task 9b/9c
pub(crate) fn discover_server(lang: Language) -> Result<LspServerSpec> {
    let search_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|raw| std::env::split_paths(&raw).collect())
        .unwrap_or_default();
    let override_path = override_env_var(lang)
        .and_then(std::env::var_os)
        .filter(|val| !val.is_empty())
        .map(PathBuf::from);
    discover_server_in_dirs(lang, &search_dirs, override_path.as_deref())
}

/// Pure discovery helper searching `search_dirs` (or validating `override_bin` first).
#[allow(dead_code)] // Staged for Task 9b/9c
pub(crate) fn discover_server_in_dirs(
    lang: Language,
    search_dirs: &[PathBuf],
    override_bin: Option<&Path>,
) -> Result<LspServerSpec> {
    let candidates = candidates_for(lang)
        .ok_or_else(|| SetuError::Lsp(format!("no LSP server configured for language {lang:?}")))?;

    if let Some(bin) = override_bin {
        if !is_executable_file(bin) {
            return Err(SetuError::Lsp(format!(
                "LSP override binary for {lang:?} not found or not executable: {}",
                bin.display()
            )));
        }
        let matched = match_override_candidate(candidates, bin);
        return Ok(LspServerSpec {
            kind: matched.kind,
            binary: bin.to_path_buf(),
            args: matched.args.iter().map(|s| (*s).to_string()).collect(),
            default_language_id: matched.default_language_id,
        });
    }

    for candidate in candidates {
        for dir in search_dirs {
            if let Some(path) = find_executable_in_dir(dir, candidate.binary_name) {
                return Ok(LspServerSpec {
                    kind: candidate.kind,
                    binary: path,
                    args: candidate.args.iter().map(|s| (*s).to_string()).collect(),
                    default_language_id: candidate.default_language_id,
                });
            }
        }
    }

    let checked: Vec<&str> = candidates.iter().map(|c| c.binary_name).collect();
    Err(SetuError::Lsp(format!(
        "no LSP server found for {lang:?}; checked: {}",
        checked.join(", ")
    )))
}

fn candidates_for(lang: Language) -> Option<&'static [ServerCandidate]> {
    match lang {
        Language::Rust => Some(RUST_CANDIDATES),
        Language::Python => Some(PYTHON_CANDIDATES),
        Language::TypeScript => Some(TS_CANDIDATES),
        Language::JavaScript => Some(JS_CANDIDATES),
        Language::Go => Some(GO_CANDIDATES),
        _ => None,
    }
}

fn override_env_var(lang: Language) -> Option<&'static str> {
    match lang {
        Language::Rust => Some("SETU_LSP_RUST"),
        Language::Python => Some("SETU_LSP_PYTHON"),
        Language::TypeScript | Language::JavaScript => Some("SETU_LSP_TS"),
        Language::Go => Some("SETU_LSP_GO"),
        _ => None,
    }
}

fn match_override_candidate<'a>(
    candidates: &'a [ServerCandidate],
    bin: &Path,
) -> &'a ServerCandidate {
    let name = bin.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    candidates
        .iter()
        .find(|c| name.starts_with(c.binary_name))
        .unwrap_or(&candidates[0])
}

fn has_extension_ci(path: &Path, expected: &str) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(expected))
}

#[cfg(unix)]
fn find_executable_in_dir(dir: &Path, name: &str) -> Option<PathBuf> {
    let path = dir.join(name);
    if is_executable_file(&path) {
        Some(path)
    } else {
        None
    }
}

#[cfg(windows)]
fn find_executable_in_dir(dir: &Path, name: &str) -> Option<PathBuf> {
    for suffix in ["", ".exe", ".cmd", ".bat"] {
        let path = dir.join(format!("{name}{suffix}"));
        if is_executable_file(&path) {
            return Some(path);
        }
    }
    None
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.is_file() && (meta.permissions().mode() & 0o111 != 0)
}

#[cfg(windows)]
fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{LspServerKind, discover_server_in_dirs, lsp_language_id};
    use crate::error::SetuError;
    use crate::types::Language;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "setu_lsp_cfg_test_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_bin(dir: &Path, name: &str, executable: bool) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if executable { 0o755 } else { 0o644 };
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        }
        let _ = executable;
        path
    }

    #[test]
    fn language_id_mapping() {
        assert_eq!(
            lsp_language_id(Language::Rust, Path::new("src/main.rs")),
            Some("rust")
        );
        assert_eq!(
            lsp_language_id(Language::Python, Path::new("app.py")),
            Some("python")
        );
        assert_eq!(
            lsp_language_id(Language::Go, Path::new("main.go")),
            Some("go")
        );
        assert_eq!(
            lsp_language_id(Language::TypeScript, Path::new("mod.ts")),
            Some("typescript")
        );
        assert_eq!(
            lsp_language_id(Language::TypeScript, Path::new("App.TSX")),
            Some("typescriptreact")
        );
        assert_eq!(
            lsp_language_id(Language::JavaScript, Path::new("index.js")),
            Some("javascript")
        );
        assert_eq!(
            lsp_language_id(Language::JavaScript, Path::new("Comp.jsx")),
            Some("javascriptreact")
        );
        assert_eq!(
            lsp_language_id(Language::Markdown, Path::new("README.md")),
            None
        );
        assert_eq!(lsp_language_id(Language::Json, Path::new("a.json")), None);
    }

    #[test]
    fn priority_order_python_and_ts() {
        let dir1 = temp_dir("prio1");
        let dir2 = temp_dir("prio2");

        // Fallback works when only secondary is present
        let pyright = write_bin(&dir1, "pyright-langserver", true);
        let spec =
            discover_server_in_dirs(Language::Python, std::slice::from_ref(&dir1), None).unwrap();
        assert_eq!(spec.kind, LspServerKind::Pyright);
        assert_eq!(spec.binary, pyright);
        assert_eq!(spec.args, vec!["--stdio"]);

        // Higher-priority binary in a later dir still wins
        let basedpyright = write_bin(&dir2, "basedpyright-langserver", true);
        let spec =
            discover_server_in_dirs(Language::Python, &[dir1.clone(), dir2.clone()], None).unwrap();
        assert_eq!(spec.kind, LspServerKind::BasedPyright);
        assert_eq!(spec.binary, basedpyright);

        // vtsls beats typescript-language-server
        let _tsls = write_bin(&dir1, "typescript-language-server", true);
        let vtsls = write_bin(&dir2, "vtsls", true);
        let spec =
            discover_server_in_dirs(Language::TypeScript, &[dir1.clone(), dir2.clone()], None)
                .unwrap();
        assert_eq!(spec.kind, LspServerKind::Vtsls);
        assert_eq!(spec.binary, vtsls);
        assert_eq!(spec.default_language_id, "typescript");

        let _ = fs::remove_dir_all(&dir1);
        let _ = fs::remove_dir_all(&dir2);
    }

    #[cfg(unix)]
    #[test]
    fn skips_non_executable_primary_and_falls_through() {
        let dir = temp_dir("nonexec");
        write_bin(&dir, "basedpyright-langserver", false);
        let pyright = write_bin(&dir, "pyright-langserver", true);

        let spec =
            discover_server_in_dirs(Language::Python, std::slice::from_ref(&dir), None).unwrap();
        assert_eq!(spec.kind, LspServerKind::Pyright);
        assert_eq!(spec.binary, pyright);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn override_bin_precedence_and_errors() {
        let dir = temp_dir("override");
        let _ra = write_bin(&dir, "rust-analyzer", true);
        let custom = write_bin(&dir, "my-rust-analyzer", true);

        let spec =
            discover_server_in_dirs(Language::Rust, std::slice::from_ref(&dir), Some(&custom))
                .unwrap();
        assert_eq!(spec.kind, LspServerKind::RustAnalyzer);
        assert_eq!(spec.binary, custom);

        let missing = dir.join("does-not-exist");
        let err =
            discover_server_in_dirs(Language::Rust, std::slice::from_ref(&dir), Some(&missing))
                .unwrap_err();
        assert!(matches!(err, SetuError::Lsp(_)));
        assert!(err.to_string().contains("does-not-exist"));

        #[cfg(unix)]
        {
            let non_exec = write_bin(&dir, "bad-ra", false);
            let err = discover_server_in_dirs(
                Language::Rust,
                std::slice::from_ref(&dir),
                Some(&non_exec),
            )
            .unwrap_err();
            assert!(matches!(err, SetuError::Lsp(_)));
            assert!(err.to_string().contains("bad-ra"));
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_and_unsupported_languages_error_clearly() {
        let empty = temp_dir("empty");
        let err = discover_server_in_dirs(Language::Python, std::slice::from_ref(&empty), None)
            .unwrap_err();
        let msg = err.to_string();
        assert!(matches!(err, SetuError::Lsp(_)));
        assert!(msg.contains("basedpyright-langserver"));
        assert!(msg.contains("pyright-langserver"));

        let err = discover_server_in_dirs(Language::Markdown, std::slice::from_ref(&empty), None)
            .unwrap_err();
        assert!(matches!(err, SetuError::Lsp(_)));

        let err = discover_server_in_dirs(Language::Json, std::slice::from_ref(&empty), None)
            .unwrap_err();
        assert!(matches!(err, SetuError::Lsp(_)));

        let _ = fs::remove_dir_all(&empty);
    }
}
