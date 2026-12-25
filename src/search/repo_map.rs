//! Centrality-ranked AST skeleton generator (`get_repo_map`).
//!
//! Renders a compact repository overview within a strict estimated token budget (4 bytes/token).
//! Files are ordered by centrality descending so hub modules appear first; each file is capped
//! at `MAX_SYMBOLS_PER_FILE` symbols so one large module cannot starve the map.

use std::collections::HashMap;

use crate::error::Result;
use crate::traits::StorageEngine;
use crate::types::{FileId, FileMeta, Symbol, SymbolKind};

use super::symbols::normalize_path_prefix;

const MIN_TOKENS: usize = 64;
const MAX_TOKENS: usize = 16_000;
const MAX_SYMBOLS_PER_FILE: usize = 24;
const MAX_SIG_CHARS: usize = 120;

/// Request parameters for `get_repo_map`.
#[derive(Clone, Debug)]
pub(crate) struct RepoMapRequest<'a> {
    pub(crate) path_prefix: Option<&'a str>,
    pub(crate) max_tokens: usize,
    pub(crate) include_tests: bool,
}

/// Compact skeleton output and budget accounting returned by `get_repo_map`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RepoMapResult {
    pub(crate) rendered: String,
    pub(crate) files_included: usize,
    pub(crate) total_files_matched: usize,
    pub(crate) estimated_tokens: usize,
    pub(crate) truncated: bool,
}

fn estimate_tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

pub(crate) fn is_test_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    if lower.starts_with("tests/") || lower.contains("/tests/") {
        return true;
    }
    let file_name = lower.rsplit('/').next().unwrap_or(&lower);
    file_name.starts_with("test_")
        || file_name.contains("_test.")
        || file_name.contains(".test.")
        || file_name.contains(".spec.")
}

fn kind_label(kind: SymbolKind) -> &'static str {
    match kind {
        SymbolKind::Function => "fn",
        SymbolKind::Method => "method",
        SymbolKind::Struct => "struct",
        SymbolKind::Class => "class",
        SymbolKind::Enum => "enum",
        SymbolKind::Trait => "trait",
        SymbolKind::Interface => "interface",
        SymbolKind::TypeAlias => "type",
        SymbolKind::Const => "const",
        SymbolKind::Static => "static",
        SymbolKind::Module => "mod",
        SymbolKind::Component => "component",
        SymbolKind::Macro => "macro",
    }
}

fn is_structural_kind(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Struct
            | SymbolKind::Class
            | SymbolKind::Enum
            | SymbolKind::Trait
            | SymbolKind::Interface
            | SymbolKind::Component
            | SymbolKind::Module
    )
}

fn collapse_signature(sig: &str, name: &str) -> String {
    let src = if sig.trim().is_empty() { name } else { sig };
    let mut collapsed = String::with_capacity(src.len().min(MAX_SIG_CHARS));
    for word in src.split_whitespace() {
        if !collapsed.is_empty() {
            collapsed.push(' ');
        }
        collapsed.push_str(word);
        if collapsed.chars().count() >= MAX_SIG_CHARS {
            break;
        }
    }
    if collapsed.chars().count() > MAX_SIG_CHARS {
        let mut out: String = collapsed.chars().take(MAX_SIG_CHARS - 1).collect();
        out.push('…');
        return out;
    }
    collapsed
}

fn format_symbol_line(sym: &Symbol) -> String {
    let sig = collapse_signature(&sym.signature, &sym.name);
    format!(
        "  L{}-{} [{}] {}\n",
        sym.start_line.saturating_add(1),
        sym.end_line.saturating_add(1),
        kind_label(sym.kind),
        sig
    )
}

/// Renders a centrality-ranked AST skeleton of indexed files matching `req`.
///
/// Guarantees `result.estimated_tokens <= req.max_tokens.clamp(64, 16_000)`.
pub(crate) fn get_repo_map<S: StorageEngine>(
    store: &S,
    files: &HashMap<FileId, FileMeta>,
    file_centrality: &HashMap<FileId, f32>,
    req: &RepoMapRequest<'_>,
) -> Result<RepoMapResult> {
    let max_tokens = req.max_tokens.clamp(MIN_TOKENS, MAX_TOKENS);
    let norm_prefix = req.path_prefix.map(normalize_path_prefix);

    let mut matched_files = Vec::new();
    for file in files.values() {
        if let Some(ref prefix) = norm_prefix
            && !prefix.is_empty()
            && !file.path.starts_with(prefix.as_str())
        {
            continue;
        }
        if !req.include_tests && is_test_path(&file.path) {
            continue;
        }
        matched_files.push(file);
    }

    let total_files_matched = matched_files.len();
    matched_files.sort_unstable_by(|a, b| {
        let ca = file_centrality.get(&a.id).copied().unwrap_or(0.0);
        let cb = file_centrality.get(&b.id).copied().unwrap_or(0.0);
        cb.total_cmp(&ca).then_with(|| a.path.cmp(&b.path))
    });

    let mut rendered = String::new();
    let mut files_included = 0usize;
    let mut truncated = false;

    for file in matched_files {
        let raw_symbols = store.get_file_symbols(file.id)?;
        let had_symbols = !raw_symbols.is_empty();
        let mut syms: Vec<Symbol> = if req.include_tests {
            raw_symbols
        } else {
            raw_symbols.into_iter().filter(|s| !s.is_test).collect()
        };

        if !req.include_tests && had_symbols && syms.is_empty() {
            continue;
        }

        // Prioritize public and structural symbols when capping large files, then order by line.
        if syms.len() > MAX_SYMBOLS_PER_FILE {
            syms.sort_unstable_by(|a, b| {
                b.is_public
                    .cmp(&a.is_public)
                    .then_with(|| is_structural_kind(b.kind).cmp(&is_structural_kind(a.kind)))
                    .then(a.start_line.cmp(&b.start_line))
                    .then(a.id.cmp(&b.id))
            });
            syms.truncate(MAX_SYMBOLS_PER_FILE);
        }
        syms.sort_unstable_by(|a, b| a.start_line.cmp(&b.start_line).then(a.id.cmp(&b.id)));

        let header = format!("{}\n", file.path);
        let first_line = syms.first().map(format_symbol_line);

        let min_block_bytes =
            rendered.len() + header.len() + first_line.as_ref().map_or(0, String::len);
        if min_block_bytes.div_ceil(4) > max_tokens {
            truncated = true;
            break;
        }

        rendered.push_str(&header);
        files_included += 1;

        for sym in syms {
            let line = format_symbol_line(&sym);
            if (rendered.len() + line.len()).div_ceil(4) > max_tokens {
                truncated = true;
                break;
            }
            rendered.push_str(&line);
        }

        if truncated {
            break;
        }
    }

    let estimated_tokens = estimate_tokens(&rendered);
    Ok(RepoMapResult {
        rendered,
        files_included,
        total_files_matched,
        estimated_tokens,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::store::TurboStore;
    use crate::types::{FileIndexBatch, FileMeta, Language, SymbolId};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("setu_repomap_{label}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_sym(id: u32, fid: u32, name: &str, line: u32, is_test: bool, is_pub: bool) -> Symbol {
        Symbol {
            id: SymbolId(id),
            file_id: FileId(fid),
            name: name.to_string(),
            qualified_name: format!("m::{name}"),
            kind: SymbolKind::Function,
            start_line: line,
            end_line: line + 3,
            start_byte: 0,
            end_byte: 30,
            signature: format!("pub fn {name}()"),
            docstring: String::new(),
            is_test,
            is_public: is_pub,
        }
    }

    #[test]
    fn centrality_order_prefix_and_test_filtering() {
        let dir = unique_temp_dir("order");
        let mut store = TurboStore::open(&dir).unwrap();

        let files = vec![
            (
                FileId(0),
                "src/leaf.rs",
                vec![make_sym(1, 0, "leaf_fn", 0, false, true)],
            ),
            (
                FileId(1),
                "src/hub.rs",
                vec![
                    make_sym(2, 1, "hub_fn", 0, false, true),
                    make_sym(3, 1, "test_hub", 10, true, false),
                ],
            ),
            (
                FileId(2),
                "tests/integration.rs",
                vec![make_sym(4, 2, "it_works", 0, true, false)],
            ),
            (
                FileId(3),
                "web/app.ts",
                vec![make_sym(5, 3, "renderApp", 0, false, true)],
            ),
        ];

        for (fid, path, syms) in files {
            store
                .upsert_file_index(FileIndexBatch {
                    file: FileMeta {
                        id: fid,
                        path: path.to_string(),
                        language: Language::Rust,
                        content_hash: u64::from(fid.0),
                        modified_unix_secs: 0,
                        size_bytes: 50,
                    },
                    symbols: syms,
                    anchors: Vec::new(),
                    symbol_postings: Vec::new(),
                    trigram_postings: Vec::new(),
                    anchor_postings: Vec::new(),
                })
                .unwrap();
        }

        let mut centrality = HashMap::new();
        centrality.insert(FileId(1), 0.9_f32);
        centrality.insert(FileId(0), 0.1_f32);
        centrality.insert(FileId(3), 0.5_f32);

        let files: HashMap<FileId, FileMeta> = store
            .list_files()
            .unwrap()
            .into_iter()
            .map(|f| (f.id, f))
            .collect();

        let res = get_repo_map(
            &store,
            &files,
            &centrality,
            &RepoMapRequest {
                path_prefix: None,
                max_tokens: 2_000,
                include_tests: false,
            },
        )
        .unwrap();

        let hub_pos = res.rendered.find("src/hub.rs").unwrap();
        let web_pos = res.rendered.find("web/app.ts").unwrap();
        let leaf_pos = res.rendered.find("src/leaf.rs").unwrap();
        assert!(hub_pos < web_pos && web_pos < leaf_pos);
        assert!(!res.rendered.contains("tests/integration.rs"));
        assert!(!res.rendered.contains("test_hub"));
        assert!(res.estimated_tokens <= 2_000);

        let with_tests = get_repo_map(
            &store,
            &files,
            &centrality,
            &RepoMapRequest {
                path_prefix: None,
                max_tokens: 2_000,
                include_tests: true,
            },
        )
        .unwrap();
        assert!(with_tests.rendered.contains("tests/integration.rs"));
        assert!(with_tests.rendered.contains("test_hub"));

        let scoped = get_repo_map(
            &store,
            &files,
            &centrality,
            &RepoMapRequest {
                path_prefix: Some("./web/"),
                max_tokens: 2_000,
                include_tests: false,
            },
        )
        .unwrap();
        assert_eq!(scoped.total_files_matched, 1);
        assert_eq!(scoped.files_included, 1);
        assert!(scoped.rendered.contains("web/app.ts"));
        assert!(!scoped.rendered.contains("src/hub.rs"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn enforces_max_tokens_budget_and_handles_empty_cases() {
        let dir = unique_temp_dir("budget");
        let mut store = TurboStore::open(&dir).unwrap();

        // Empty store.
        let empty = get_repo_map(
            &store,
            &HashMap::new(),
            &HashMap::new(),
            &RepoMapRequest {
                path_prefix: None,
                max_tokens: 500,
                include_tests: false,
            },
        )
        .unwrap();
        assert_eq!(empty.files_included, 0);
        assert_eq!(empty.total_files_matched, 0);
        assert!(!empty.truncated);
        assert!(empty.rendered.is_empty());

        // Populate enough symbols to exceed a tight 64-token budget.
        let syms: Vec<Symbol> = (0..20u32)
            .map(|i| {
                make_sym(
                    i,
                    0,
                    &format!("very_long_symbol_name_{i}"),
                    i * 5,
                    false,
                    true,
                )
            })
            .collect();
        store
            .upsert_file_index(FileIndexBatch {
                file: FileMeta {
                    id: FileId(0),
                    path: "src/big_module.rs".to_string(),
                    language: Language::Rust,
                    content_hash: 1,
                    modified_unix_secs: 0,
                    size_bytes: 500,
                },
                symbols: syms,
                anchors: Vec::new(),
                symbol_postings: Vec::new(),
                trigram_postings: Vec::new(),
                anchor_postings: Vec::new(),
            })
            .unwrap();

        let files: HashMap<FileId, FileMeta> = store
            .list_files()
            .unwrap()
            .into_iter()
            .map(|f| (f.id, f))
            .collect();

        let tight = get_repo_map(
            &store,
            &files,
            &HashMap::new(),
            &RepoMapRequest {
                path_prefix: None,
                max_tokens: 64,
                include_tests: false,
            },
        )
        .unwrap();
        assert!(tight.truncated);
        assert!(tight.estimated_tokens <= 64);

        // Unmatched prefix.
        let miss = get_repo_map(
            &store,
            &files,
            &HashMap::new(),
            &RepoMapRequest {
                path_prefix: Some("does/not/exist"),
                max_tokens: 500,
                include_tests: false,
            },
        )
        .unwrap();
        assert_eq!(miss.total_files_matched, 0);
        assert_eq!(miss.files_included, 0);
        assert!(miss.rendered.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
