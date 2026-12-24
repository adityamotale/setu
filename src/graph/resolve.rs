//! Target symbol resolution, LSP identifier positioning, and AST boundary mapping.
//!
//! All coordinates are 0-based `u32` line numbers and UTF-8 byte offsets into raw source text.
//! Helpers are pure and panic-free so graph resolution stays deterministic and testable without
//! spawning external language servers.

use std::cmp::Reverse;
use std::path::Path;

use crate::error::{Result, SetuError};
use crate::lsp::coords::{LineIndex, LspPosition, file_uri_to_path};
use crate::traits::StorageEngine;
use crate::types::{FileMeta, Symbol, SymbolId};

/// Identifies a symbol to inspect by compact storage ID or by name (optionally file-scoped).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SymbolTarget<'a> {
    ById(SymbolId),
    ByName {
        name: &'a str,
        file_path: Option<&'a str>,
    },
}

/// Resolves `target` to its stored `Symbol` and owning `FileMeta`.
///
/// For `ByName` lookups, exact `qualified_name` matches beat exact `name` matches, with
/// case-sensitive matches preferred over case-insensitive matches. Repo-wide lookups further
/// prefer non-test, public symbols and break ties deterministically by `(file_path, start_line,
/// symbol_id)`.
pub(crate) fn resolve_target_symbol<S: StorageEngine>(
    store: &S,
    target: &SymbolTarget<'_>,
) -> Result<(Symbol, FileMeta)> {
    match *target {
        SymbolTarget::ById(id) => {
            let sym = store
                .get_symbol(id)?
                .ok_or_else(|| SetuError::InvalidInput(format!("symbol id {} not found", id.0)))?;
            let file = store
                .list_files()?
                .into_iter()
                .find(|f| f.id == sym.file_id)
                .ok_or_else(|| {
                    SetuError::InvalidInput(format!(
                        "file id {} for symbol {} not found",
                        sym.file_id.0, id.0
                    ))
                })?;
            Ok((sym, file))
        }
        SymbolTarget::ByName { name, file_path } => {
            let query = name.trim();
            if query.is_empty() {
                return Err(SetuError::InvalidInput(
                    "symbol name must not be empty".to_string(),
                ));
            }

            if let Some(raw_path) = file_path {
                let normalized = normalize_rel_path(raw_path);
                let file = store.get_file_by_path(&normalized)?.ok_or_else(|| {
                    SetuError::InvalidInput(format!("indexed file not found: '{normalized}'"))
                })?;
                let symbols = store.get_file_symbols(file.id)?;
                let mut best: Option<(MatchKey<'_>, Symbol)> = None;
                for sym in symbols {
                    if let Some(rank) = name_match_rank(&sym, query) {
                        let key = (
                            rank,
                            sym.is_test,
                            !sym.is_public,
                            "",
                            sym.start_line,
                            sym.id,
                        );
                        if best.as_ref().is_none_or(|(best_key, _)| key < *best_key) {
                            best = Some((key, sym));
                        }
                    }
                }
                return best.map(|(_, sym)| (sym, file)).ok_or_else(|| {
                    SetuError::InvalidInput(format!("symbol '{query}' not found in '{normalized}'"))
                });
            }

            let files = store.list_files()?;
            let mut best: Option<(MatchKey<'_>, Symbol, FileMeta)> = None;
            for file in files {
                let symbols = store.get_file_symbols(file.id)?;
                for sym in symbols {
                    if let Some(rank) = name_match_rank(&sym, query) {
                        // Store an owned rank comparison without borrowing from loop-local `file`.
                        let should_replace = match best.as_ref() {
                            None => true,
                            Some((best_key, _, best_file)) => {
                                (
                                    rank,
                                    sym.is_test,
                                    !sym.is_public,
                                    file.path.as_str(),
                                    sym.start_line,
                                    sym.id,
                                ) < (
                                    best_key.0,
                                    best_key.1,
                                    best_key.2,
                                    best_file.path.as_str(),
                                    best_key.4,
                                    best_key.5,
                                )
                            }
                        };
                        if should_replace {
                            let key = (
                                rank,
                                sym.is_test,
                                !sym.is_public,
                                "",
                                sym.start_line,
                                sym.id,
                            );
                            best = Some((key, sym, file.clone()));
                        }
                    }
                }
            }

            best.map(|(_, sym, file)| (sym, file)).ok_or_else(|| {
                SetuError::InvalidInput(format!("symbol '{query}' not found in index"))
            })
        }
    }
}

type MatchKey<'a> = (u8, bool, bool, &'a str, u32, SymbolId);

fn name_match_rank(sym: &Symbol, query: &str) -> Option<u8> {
    if sym.qualified_name == query {
        Some(0)
    } else if sym.name == query {
        Some(1)
    } else if sym.qualified_name.eq_ignore_ascii_case(query) {
        Some(2)
    } else if sym.name.eq_ignore_ascii_case(query) {
        Some(3)
    } else {
        None
    }
}

/// Normalizes path separators to `/` and strips any leading `./` prefix.
pub(crate) fn normalize_rel_path(raw: &str) -> String {
    let mut normalized = raw.replace('\\', "/");
    while let Some(stripped) = normalized.strip_prefix("./") {
        normalized = stripped.to_string();
    }
    normalized
}

/// Finds the LSP UTF-16 cursor position on `sym`'s identifier token inside `source`.
///
/// Searches lines `sym.start_line..=sym.end_line.min(sym.start_line.saturating_add(5))` for an
/// identifier-boundary occurrence of `sym.name`, falling back to a plain substring match and
/// finally to the first non-whitespace byte on `sym.start_line`.
pub(crate) fn find_symbol_lsp_position(source: &str, sym: &Symbol) -> Option<LspPosition> {
    let line_index = LineIndex::new(source);
    let line_count = line_index.line_count();
    if sym.start_line >= line_count {
        return None;
    }

    let search_end_line = sym
        .end_line
        .min(sym.start_line.saturating_add(5))
        .min(line_count.saturating_sub(1));
    let (range_start, range_end) = line_span_bytes(source, sym.start_line, search_end_line)?;
    let slice = source.get(range_start..range_end)?;

    if !sym.name.is_empty() {
        if let Some(rel) = find_identifier_match(slice, &sym.name) {
            return line_index.byte_offset_to_lsp(source, range_start + rel);
        }
        if let Some(rel) = slice.find(&sym.name) {
            return line_index.byte_offset_to_lsp(source, range_start + rel);
        }
    }

    let (line_start, line_end) = line_span_bytes(source, sym.start_line, sym.start_line)?;
    let line_slice = source.get(line_start..line_end)?;
    let first_non_ws = line_slice
        .char_indices()
        .find(|(_, ch)| !ch.is_whitespace())
        .map_or(0, |(idx, _)| idx);
    line_index.byte_offset_to_lsp(source, line_start + first_non_ws)
}

fn find_identifier_match(haystack: &str, needle: &str) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let needle_len = needle.len();
    let mut offset = 0;

    while let Some(found) = haystack.get(offset..)?.find(needle) {
        let abs = offset + found;
        let before_ok = abs == 0 || !is_ident_byte(bytes[abs - 1]);
        let after_idx = abs + needle_len;
        let after_ok = after_idx >= bytes.len() || !is_ident_byte(bytes[after_idx]);
        if before_ok && after_ok {
            return Some(abs);
        }
        offset = abs + 1;
        while offset < haystack.len() && !haystack.is_char_boundary(offset) {
            offset += 1;
        }
    }
    None
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn line_span_bytes(source: &str, start_line: u32, end_line: u32) -> Option<(usize, usize)> {
    if end_line < start_line {
        return None;
    }
    let mut current_line: u32 = 0;
    let mut span_start: Option<usize> = if start_line == 0 { Some(0) } else { None };
    let bytes = source.as_bytes();

    for (idx, &byte) in bytes.iter().enumerate() {
        if byte == b'\n' {
            if current_line == end_line {
                return span_start.map(|s| (s, idx));
            }
            current_line = current_line.saturating_add(1);
            if current_line == start_line {
                span_start = Some(idx + 1);
            }
        }
    }

    if current_line >= start_line && current_line <= end_line {
        span_start.map(|s| (s, source.len()))
    } else {
        None
    }
}

/// Converts an LSP `file://` URI into a normalized `/`-separated path relative to `repo_root`.
///
/// Returns `None` for malformed URIs or paths outside `repo_root` (such as stdlib or registry
/// dependencies).
pub(crate) fn uri_to_repo_rel_path(repo_root: &Path, uri: &str) -> Option<String> {
    let abs_path = file_uri_to_path(uri).ok()?;
    let rel = if let Ok(stripped) = abs_path.strip_prefix(repo_root) {
        stripped.to_string_lossy().into_owned()
    } else {
        let abs_canon = std::fs::canonicalize(&abs_path).ok();
        let root_canon = std::fs::canonicalize(repo_root).ok();
        if let (Some(a), Some(r)) = (abs_canon, root_canon)
            && let Ok(stripped) = a.strip_prefix(r)
        {
            stripped.to_string_lossy().into_owned()
        } else {
            let root_norm = repo_root.to_string_lossy().replace('\\', "/");
            let root_trimmed = root_norm.trim_end_matches('/');
            let abs_norm = abs_path.to_string_lossy().replace('\\', "/");
            let prefix = format!("{root_trimmed}/");
            abs_norm.strip_prefix(&prefix)?.to_string()
        }
    };

    let normalized = normalize_rel_path(&rel);
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

/// Returns the narrowest AST `Symbol` enclosing 0-based `line`.
///
/// Ties in span length break by `start_line` descending (innermost start) and then `id`
/// ascending for determinism.
pub(crate) fn find_enclosing_symbol(symbols: &[Symbol], line: u32) -> Option<&Symbol> {
    symbols
        .iter()
        .filter(|sym| sym.start_line <= line && line <= sym.end_line)
        .min_by_key(|sym| {
            (
                sym.end_line.saturating_sub(sym.start_line),
                Reverse(sym.start_line),
                sym.id,
            )
        })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{
        SymbolTarget, find_enclosing_symbol, find_symbol_lsp_position, resolve_target_symbol,
        uri_to_repo_rel_path,
    };
    use crate::error::SetuError;
    use crate::lsp::coords::LspPosition;
    use crate::store::TurboStore;
    use crate::traits::StorageEngine;
    use crate::types::{FileId, FileIndexBatch, FileMeta, Language, Symbol, SymbolId, SymbolKind};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_store(label: &str) -> (std::path::PathBuf, TurboStore) {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "setu_graph_resolve_test_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = TurboStore::open(&dir).unwrap();
        (dir, store)
    }

    #[allow(clippy::too_many_arguments)]
    fn make_symbol(
        id: u32,
        file_id: u32,
        name: &str,
        qualified_name: &str,
        start_line: u32,
        end_line: u32,
        is_test: bool,
        is_public: bool,
    ) -> Symbol {
        Symbol {
            id: SymbolId(id),
            file_id: FileId(file_id),
            name: name.to_string(),
            qualified_name: qualified_name.to_string(),
            kind: SymbolKind::Function,
            start_line,
            end_line,
            start_byte: 0,
            end_byte: 0,
            signature: String::new(),
            docstring: String::new(),
            is_test,
            is_public,
        }
    }

    fn make_file(id: u32, path: &str) -> FileMeta {
        FileMeta {
            id: FileId(id),
            path: path.to_string(),
            language: Language::Rust,
            content_hash: id as u64,
            modified_unix_secs: 0,
            size_bytes: 100,
        }
    }

    #[test]
    fn finds_identifier_position_with_utf16_and_boundary_checks() {
        let src = "pub async fn foo(x: usize) {}\n";
        let sym = make_symbol(1, 0, "foo", "m::foo", 0, 0, false, true);
        assert_eq!(
            find_symbol_lsp_position(src, &sym),
            Some(LspPosition {
                line: 0,
                character: 13
            })
        );

        // Skips partial word match `foo_bar` and finds standalone `foo`.
        let partial_src = "// foo_bar helper\npub fn foo() {}\n";
        let partial_sym = make_symbol(2, 0, "foo", "m::foo", 0, 1, false, true);
        assert_eq!(
            find_symbol_lsp_position(partial_src, &partial_sym),
            Some(LspPosition {
                line: 1,
                character: 7
            })
        );

        // Unicode prefix (🦀 occupies 2 UTF-16 code units, é occupies 1).
        let uni_src = "/* 🦀é */ fn target() {}\n";
        let uni_sym = make_symbol(3, 0, "target", "m::target", 0, 0, false, false);
        assert_eq!(
            find_symbol_lsp_position(uni_src, &uni_sym),
            Some(LspPosition {
                line: 0,
                character: 13
            })
        );

        // Fallback to first non-whitespace byte when name is absent from start_line..start_line+5.
        let fallback_src = "    pub fn renamed() {}\n";
        let fallback_sym = make_symbol(4, 0, "missing", "m::missing", 0, 0, false, true);
        assert_eq!(
            find_symbol_lsp_position(fallback_src, &fallback_sym),
            Some(LspPosition {
                line: 0,
                character: 4
            })
        );
    }

    #[test]
    fn finds_narrowest_enclosing_symbol() {
        let outer = make_symbol(1, 0, "Foo", "Foo", 10, 50, false, true);
        let inner = make_symbol(2, 0, "bar", "Foo::bar", 15, 25, false, true);
        let symbols = vec![outer, inner];

        assert_eq!(find_enclosing_symbol(&symbols, 20).unwrap().id, SymbolId(2));
        assert_eq!(find_enclosing_symbol(&symbols, 12).unwrap().id, SymbolId(1));
        assert!(find_enclosing_symbol(&symbols, 60).is_none());
    }

    #[test]
    fn converts_in_repo_uris_and_rejects_external_paths() {
        let repo = Path::new("/tmp/my repo");
        assert_eq!(
            uri_to_repo_rel_path(repo, "file:///tmp/my%20repo/src/graph/mod.rs"),
            Some("src/graph/mod.rs".to_string())
        );
        assert_eq!(
            uri_to_repo_rel_path(repo, "file:///usr/lib/stdlib.rs"),
            None
        );
        assert_eq!(uri_to_repo_rel_path(repo, "http://example.com/a.rs"), None);
    }

    #[test]
    fn resolves_target_by_id_and_by_name_with_priority_and_errors() {
        let (dir, mut store) = temp_store("targets");
        let f_test = make_file(0, "src/a_test.rs");
        let f_lib = make_file(1, "src/lib.rs");

        let s_test = make_symbol(1, 0, "run", "tests::run", 0, 5, true, false);
        let s_pub = make_symbol(2, 1, "run", "app::run", 10, 20, false, true);
        let s_other = make_symbol(3, 1, "helper", "app::helper", 22, 30, false, false);

        store
            .upsert_file_index(FileIndexBatch {
                file: f_test.clone(),
                symbols: vec![s_test.clone()],
                anchors: vec![],
                symbol_postings: vec![],
                trigram_postings: vec![],
                anchor_postings: vec![],
            })
            .unwrap();
        store
            .upsert_file_index(FileIndexBatch {
                file: f_lib.clone(),
                symbols: vec![s_pub.clone(), s_other],
                anchors: vec![],
                symbol_postings: vec![],
                trigram_postings: vec![],
                anchor_postings: vec![],
            })
            .unwrap();
        store.flush().unwrap();

        // ById
        let (sym, file) = resolve_target_symbol(&store, &SymbolTarget::ById(SymbolId(2))).unwrap();
        assert_eq!(sym.id, SymbolId(2));
        assert_eq!(file.path, "src/lib.rs");

        // ByName with file_path (including leading `./`)
        let (sym, file) = resolve_target_symbol(
            &store,
            &SymbolTarget::ByName {
                name: "run",
                file_path: Some("./src/a_test.rs"),
            },
        )
        .unwrap();
        assert_eq!(sym.id, SymbolId(1));
        assert_eq!(file.path, "src/a_test.rs");

        // ByName repo-wide prefers non-test public symbol
        let (sym, _) = resolve_target_symbol(
            &store,
            &SymbolTarget::ByName {
                name: "run",
                file_path: None,
            },
        )
        .unwrap();
        assert_eq!(sym.id, SymbolId(2));

        // Exact qualified name beats unqualified name even when test/private
        let (sym, _) = resolve_target_symbol(
            &store,
            &SymbolTarget::ByName {
                name: "tests::run",
                file_path: None,
            },
        )
        .unwrap();
        assert_eq!(sym.id, SymbolId(1));

        // Negative: missing symbol
        assert!(matches!(
            resolve_target_symbol(&store, &SymbolTarget::ById(SymbolId(999))),
            Err(SetuError::InvalidInput(_))
        ));
        assert!(matches!(
            resolve_target_symbol(
                &store,
                &SymbolTarget::ByName {
                    name: "does_not_exist",
                    file_path: None,
                },
            ),
            Err(SetuError::InvalidInput(_))
        ));

        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
