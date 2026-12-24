//! CLI entry point for Setu's extraction and query pipeline.
//!
//! Reads a repository root from `argv[1]`, opens a temporary `WorkspaceIndex`, runs `sync()`,
//! executes smoke queries (`get_repo_map`, `search_symbols`, `search_anchored`), and prints
//! summary timing to `stderr`. `stdout` is strictly reserved for the MCP JSON-RPC transport.

mod error;
mod extract;
mod index;
mod io;
mod mcp;
mod search;
mod store;
mod traits;
mod types;
mod workspace;

use crate::search::{AnchorSearchQuery, RepoMapRequest, SymbolSearchQuery};
use crate::workspace::WorkspaceIndex;

fn main() {
    let Some(root_arg) = std::env::args_os().nth(1) else {
        return;
    };
    let query_arg = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "TurboStore".to_string());

    let start = std::time::Instant::now();
    let root = std::path::PathBuf::from(root_arg);
    let mut store_dir = std::env::temp_dir();
    store_dir.push(format!("setu_smoke_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&store_dir);

    match WorkspaceIndex::open(&root, &store_dir) {
        Ok(mut ws) => match ws.sync() {
            Ok(stats) => {
                let map_t = std::time::Instant::now();
                let (repo_map_files, repo_map_tokens) = match ws.get_repo_map(&RepoMapRequest {
                    path_prefix: None,
                    max_tokens: 1_500,
                    include_tests: false,
                }) {
                    Ok(map) => (map.files_included, map.estimated_tokens),
                    Err(err) => {
                        eprintln!("repo_map error: {err}");
                        (0, 0)
                    }
                };
                let repo_map_us = map_t.elapsed().as_micros();

                let query_t = std::time::Instant::now();
                let search_hits = match ws.search_symbols(&SymbolSearchQuery {
                    query: &query_arg,
                    limit: 10,
                    kind: None,
                    language: None,
                    path_prefix: None,
                    include_tests: true,
                }) {
                    Ok(hits) => hits,
                    Err(err) => {
                        eprintln!("search_symbols error: {err}");
                        Vec::new()
                    }
                };
                let query_us = query_t.elapsed().as_micros();

                let anchor_t = std::time::Instant::now();
                let anchor_hits = match ws.search_anchored(&AnchorSearchQuery {
                    query: &query_arg,
                    limit: 10,
                    scope: None,
                    path_prefix: None,
                }) {
                    Ok(hits) => hits,
                    Err(err) => {
                        eprintln!("search_anchored error: {err}");
                        Vec::new()
                    }
                };
                let anchor_query_us = anchor_t.elapsed().as_micros();

                let elapsed_ms = start.elapsed().as_millis();
                eprintln!(
                    "sync: added={} updated={} removed={} unchanged={} sync_ms={} total_ms={elapsed_ms}",
                    stats.added, stats.updated, stats.removed, stats.unchanged, stats.elapsed_ms
                );
                eprintln!(
                    "repo_map: files_included={repo_map_files} estimated_tokens={repo_map_tokens} repo_map_us={repo_map_us}"
                );
                eprintln!(
                    "search({query_arg}): {} hits in {query_us}us | anchors({query_arg}): {} hits in {anchor_query_us}us",
                    search_hits.len(),
                    anchor_hits.len()
                );
                for (idx, hit) in search_hits.iter().take(5).enumerate() {
                    eprintln!(
                        "  #{}: {} ({:?}, {:.2}) {}:L{}-{}",
                        idx + 1,
                        hit.name,
                        hit.match_tier,
                        hit.score,
                        hit.file_path,
                        hit.start_line,
                        hit.end_line
                    );
                }
            }
            Err(err) => {
                eprintln!("workspace sync error: {err}");
                let _ = std::fs::remove_dir_all(&store_dir);
                std::process::exit(1);
            }
        },
        Err(err) => {
            eprintln!("workspace open error: {err}");
            let _ = std::fs::remove_dir_all(&store_dir);
            std::process::exit(1);
        }
    }

    let _ = std::fs::remove_dir_all(&store_dir);
}

#[cfg(test)]
mod tests {
    use crate::error::SetuError;
    use crate::types::{
        Anchor, AnchorId, AnchorOwner, AnchorPosting, AnchorScope, FileId, FileIndexBatch,
        FileMeta, Language, Posting, Symbol, SymbolId, SymbolKind,
    };

    #[test]
    fn compact_id_ordering_and_equality() {
        assert_eq!(FileId(1), FileId(1));
        assert!(FileId(1) < FileId(2));
        assert_eq!(SymbolId(10), SymbolId(10));
        assert!(SymbolId(10) < SymbolId(20));
        assert_eq!(AnchorId(3), AnchorId(3));
        assert!(AnchorId(3) < AnchorId(4));
    }

    #[test]
    fn setu_error_display_and_io_conversion() {
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "missing");
        let err = SetuError::from(io_err);
        assert!(err.to_string().contains("io error: missing"));

        let parse_err = SetuError::Parse {
            path: "src/main.rs".to_string(),
            message: "unexpected token".to_string(),
        };
        assert_eq!(
            parse_err.to_string(),
            "parse error in src/main.rs: unexpected token"
        );

        let storage_err = SetuError::Storage("corrupt page".to_string());
        assert_eq!(storage_err.to_string(), "storage error: corrupt page");

        let input_err = SetuError::InvalidInput("empty query".to_string());
        assert_eq!(input_err.to_string(), "invalid input: empty query");
    }

    #[test]
    fn file_index_batch_supports_symbol_and_structural_anchors() {
        let file = FileMeta {
            id: FileId(0),
            path: "src/app.rs".to_string(),
            language: Language::Rust,
            content_hash: 42,
            modified_unix_secs: 1_700_000_000,
            size_bytes: 128,
        };
        let sym = Symbol {
            id: SymbolId(0),
            file_id: file.id,
            name: "render".to_string(),
            qualified_name: "app::render".to_string(),
            kind: SymbolKind::Function,
            start_line: 0,
            end_line: 5,
            start_byte: 0,
            end_byte: 64,
            signature: "fn render()".to_string(),
            docstring: String::new(),
            is_test: false,
            is_public: true,
        };
        let sym_anchor = Anchor {
            id: AnchorId(0),
            file_id: file.id,
            owner: AnchorOwner::Symbol(sym.id),
            scope: AnchorScope::ErrorMsg,
            text: "failed to render".to_string(),
            line: 2,
        };
        let structural_anchor = Anchor {
            id: AnchorId(1),
            file_id: file.id,
            owner: AnchorOwner::Structural("header".to_string()),
            scope: AnchorScope::UiText,
            text: "Welcome".to_string(),
            line: 0,
        };
        let batch = FileIndexBatch {
            file,
            symbols: vec![sym],
            anchors: vec![sym_anchor, structural_anchor],
            symbol_postings: vec![(
                "render".to_string(),
                Posting {
                    symbol_id: SymbolId(0),
                    field_mask: 1,
                    term_freq: 1,
                },
            )],
            trigram_postings: vec![(*b"ren", SymbolId(0))],
            anchor_postings: vec![(
                "welcome".to_string(),
                AnchorPosting {
                    anchor_id: AnchorId(1),
                    term_freq: 1,
                },
            )],
        };

        assert_eq!(batch.anchors.len(), 2);
        assert_eq!(batch.anchors[0].owner, AnchorOwner::Symbol(SymbolId(0)));
        assert_eq!(
            batch.anchors[1].owner,
            AnchorOwner::Structural("header".to_string())
        );
    }
}
